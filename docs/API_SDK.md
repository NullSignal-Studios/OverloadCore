# OverloadCore SDK — публичный контракт `OverloadAPI`

Документ описывает **реальный** публичный слой `overload_core::sdk` для `OverloadCore v1.0.0`
(Horizon Server 26.4.1, Rust 1.99.1). Внутренности SQLite (`Database`, `StorageError`, строки
таблиц) и рантайма (`OverloadRuntime`, `ModuleRegistry`) в SDK не входят и помечены `pub(crate)`.

Обозначения статусов в матрице:

- **`[stable]`** — есть в `OverloadAPI`/`sdk`, покрыто контрактом и тестами; можно использовать.
- **`[read-only]`** — безопасное чтение без мутаций/доступа к секретам.
- **`[planned v1.x]`** — зафиксированный контракт на будущее; метода в v1.0.0 ещё нет, добавлять
  обход через SQLite/рантайм нельзя. Аддон должен работать без него либо запросить фичу в roadmap.

## Версия API и совместимость

```rust
pub const API_VERSION: &str = "1.0";              // overload_core::sdk::API_VERSION
impl OverloadAPI { pub fn api_version(&self) -> &'static str } // -> "1.0"
```

- `major` (`1.x`) — ломающие изменения: удаление/переименование типов или методов, смена сигнатур,
  изменение семантики денег/оверлеев/событий. Аддон должен проверять major при `on_enable`:
  `api.api_version().starts_with("1.")`.
- `minor` (`1.0 → 1.1`) — только обратимые/аддитивные изменения: новые методы, новые поля с
  дефолтами в сериализуемых типах, новые варианты событий (аддон обязан игнорировать неизвестные
  варианты через `_ =>`), новые необязательные эндпоинты/поля JSON.
- `patch` — исправления/документация, контракт не меняется.
- `GET /api/v1/schema` содержит блок `"sdk": {"api_version": "1.0", "entrypoint":
  "overload_core::sdk", ...}`; `OverloadAPI::api_version()` возвращает ту же строку.
- Пакет `overload_core` версии `1.0.0`; `horizon-mod.toml` синхронизирован с ней.

## Импорт

```rust
use overload_core::sdk::{
    API_VERSION, AuthStatus, BlockReason, BlockStats, CoreEvent, EconomyError, MOD_ID, MapMarker,
    MapRegion, OverloadAPI, OverloadConfig, OverloadModule, PlayerSession, colored, plain, rich,
};
```

В `sdk` намеренно **нет**: `Database`, `StorageError`, `EventBus`, `OverloadRuntime`,
`ModuleRegistry`, `PermissionService`, `SessionRegistry`, `ProtectionChecks`, `Logger`, сырых
SQL-методов, `init_storage`/`storage()`, внутренних `auction_*` и `configure_currency`.
`PlayerSession::address` — `pub(crate)`, наружу не отдаётся.

## Матрица по модулям

Фактически в реестре 15 модулей (14 базовых + `map`); в таблице перечислены все, включая `core`.

| Модуль | `[stable]` / `[read-only]` в v1.0.0 | Пробелы `[planned v1.x]` |
| --- | --- | --- |
| **core** | `API_VERSION`, `api_version()`, `MOD_ID`, `subscribe()`, `publish()`, `CoreEvent`, `OverloadModule`, `OverloadConfig` (только для compiled-in модулей) | `module_enabled(name)` (сейчас статус виден в `OverloadConfig` и `GET /api/v1/status` с токеном); санитизированные lifecycle-события без сетевых полей |
| **auth** | `auth_status(uuid)`, `is_authenticated(uuid)`, `session(uuid)` → `PlayerSession` без паролей/хэшей/IP; `AuthStatus` | `is_registered(name)`, события входа уже есть в `CoreEvent` (`PlayerAuthenticated`, `LoginFailed`, `LoginLocked`, `LoginTimedOut`) |
| **antibot** | `stats() -> BlockStats`; события `ConnectionBlocked`, `SessionsKicked`; лимиты в `[antibot]` (`OverloadConfig`, read-only) | `is_ip_blocked(IpAddr)`, `connection_limits()`, per-player статус; сейчас наружу только счётчики и события |
| **antigrief** | `stats() -> BlockStats`; события `ChatBlocked`, `CommandBlocked`, `PacketBlocked`, `ClickBlocked`; лимиты в `[antigrief]` | `check_action(uuid, kind) -> CheckResult`, `player_limits(uuid)` |
| **perms** | `has_permission(uuid, node) -> bool`, `get_primary_group(uuid) -> Option<String>`, `get_prefix(uuid) -> Option<String>` (wildcard, negative, weights, inheritance, bootstrap) | `groups() -> Vec<GroupInfo>`, `group_weight(name)`, `effective_nodes(uuid)`; в v1.0.0 чтение групп — через `/perm` и `GET /api/v1/players/<name>` |
| **economy** | `get_balance(uuid) -> i64`, `deposit(uuid, cents, reason)`, `withdraw(uuid, cents, reason)`, `transfer(from, to, cents, reason)`, `set_balance(uuid, cents, reason)`, `format_balance(cents) -> String`, `top_balances(limit)`, `EconomyError` — всё в **целых центах `i64`** | `ledger(uuid, since, limit)` (read-only история `eco_transactions`), `account_exists(uuid)`; `account_balances` — `pub(crate)` |
| **essentials** | Команды `/spawn`, `/home*`, `/warp*`, `/tpa*`, `/msg`; авто-маркеры `spawn` (`system`) и `warp:<name>` (`warps`) читаются через `map_markers()` и `GET /map/overlays` (`[read-only]`) | `spawn()`, `warps()`, `homes(uuid)`, `teleport(uuid, target)` — в v1.0.0 методов `OverloadAPI` нет; телепорт только через `mod_api::ServerHost` и команды |
| **protect** | Запросы только через `ai_api` (`GET /api/v1/logs/protect`, `/api/v1/investigate`, `investigate` scope) и команды `/co`; `audit(kind, player, detail)` пишет запись в `audit_log` | `last_actor(dim, x, y, z) -> Option<BlockActor>`, `block_history(filter) -> Vec<BlockRecord>` — read-only, без права перезаписывать/удалять `co_logs` и `audit_log`; в v1.0.0 `co_logs` доступен только через `ai_api`/`/co` |
| **display** | `plain()`, `colored()`, `rich()` (градиенты `<g:#RRGGBB:#RRGGBB>…</g>`, legacy-коды, метки), `get_prefix(uuid)`; `OverloadConfig.display` (read-only) | `send_message(uuid, Text)`, `broadcast(Text)`, `render_glyphs()`; Unicode-глифы `\uE000+` и negative spaces — только задел в ROADMAP, в v1.0.0 не реализованы |
| **chat_filter** | Байпас-нода `overload.chat.filter_bypass`; настройки `[chat_filter]` доступны в `OverloadConfig` compiled-in модулям | `normalize_message(&str)`, `check_message(&str) -> FilterVerdict` (`allow/mask/block/log_only`); модуль внутренний, публичных функций в `sdk` пока нет |
| **chat_translate** | Команда `/lang`, нода `overload.chat.lang`; чтение языка — через таблицу `chat_lang` только внутри ядра; конфиг `[chat_translate]` (read-only) | `translate(text, target_lang) -> Result<String, TranslateError>` с защитой меток `[pos]`/`[coords]`/`[bal]`/`[item]`, `language_for(uuid) -> Option<String>`; в v1.0.0 внешний вызов только через игровой чат/`/lang` |
| **menus** | Команда `/menu` (`/hub`), нода `overload.menus.use`; `OverloadConfig.menus` (read-only) | `register_menu_item(menu, item)`, `open_menu(host, uuid, menu)`, `on_menu_action` в публичном контракте; сейчас GUI-движок внутренний |
| **shop** | Каталог `shop.toml` (read-only файл, 7 категорий/315 товаров), цены в целых центах; команда `/shop`; `[shop]` в `OverloadConfig` | `catalog() -> ShopCatalog` (типы `ShopCategory`, `ShopItem` с `buy_cents`/`sell_cents`), `price_of(item_id)`; прямой доступ к SQLite/каталогу из аддонов запрещён |
| **auction** | Read-only лоты через `ai_api`: `GET /api/v1/auction/listings` (scope `read`), команды `/ah*`; `[auction]` в `OverloadConfig` | Типизированные `auction_list_active`, `auction_listing`, `auction_create`, `auction_buy`, `auction_release` (сейчас `pub(crate)`), read-only `auction_stats()`; мутации балансов — только через `BEGIN IMMEDIATE` |
| **map** | `register_map_marker(MapMarker)`, `remove_map_marker(id)`, `map_markers()`, `register_map_region(MapRegion)`, `remove_map_region(id)`, `map_regions()`, `MapMarker`, `MapRegion`; `[map]`/`[map.web]` в `OverloadConfig` | `is_player_hidden(uuid)`, `overlay_events()` (подписка на изменения), персистентность оверлеев; видимость игроков задаётся `/map hide` и читается через `GET /api/map/overlays`/`ai_api` |
| **ai_api** | HTTP Control Plane `/api/v1/*` (loopback-only, bearer scopes `read`, `investigate`, `config`, `actions`), MCP stdio-мост `tools/overload-mcp/overload_mcp.py`; в `/schema` отражены `sdk.api_version`, `web_map`, `config` | `register_tool(name, schema, handler)` для аддонов, типизированный SDK-клиент; в v1.0.0 сторонние действия ограничены встроенными tools |

## Контракты по слоям

### Core, модули и события

- `OverloadModule` (для compiled-in модулей): `name()`, `on_enable(&OverloadAPI,
  &OverloadConfig) -> Result<(), String>`, `on_disable(&OverloadAPI)`, `on_tick(&mut dyn
  ServerHost, &OverloadAPI, &OverloadConfig)` по умолчанию пустой. Модули — `Send + Sync`, состояние
  через `Mutex`/`Atomic*`; `on_enable` вызывается на старте и при hot-reload (`PATCH /api/v1/config`),
  `on_disable` — при остановке сервера и выключении.
- `CoreEvent` (`sdk::CoreEvent`, `api.subscribe(name, handler)`; имя подписчика уникально, повторное
  игнорируется; обработчик синхронный, на серверном потоке — **короткий и неблокирующий**):

| Событие | Поля | Когда |
| --- | --- | --- |
| `ServerStarted { dedicated }` | bool | после `enable_all` |
| `ServerStopping` | — | при остановке |
| `PlayerJoined { uuid, name, address }` | uuid/name/`Option<String>` | вход игрока (адрес — чувствительные данные) |
| `PlayerLeft { uuid, name }` | uuid/name | выход |
| `PlayerRegistered { uuid, name }` / `PlayerAuthenticated { uuid, name }` | uuid/name | регистрация / успешный `/login` |
| `LoginFailed { uuid, name, attempts, locked }`, `LoginLocked { uuid, name, retry_after }`, `LoginTimedOut { uuid, name }`, `PasswordChanged { uuid, name }` | uuid/name/… | события `auth` |
| `ChatBlocked`, `CommandBlocked`, `PacketBlocked`, `ClickBlocked` | uuid, name, retry_after | срабатывания `antigrief` |
| `ConnectionBlocked { address, reason }`, `SessionsKicked { address, count }` | address, `BlockReason::{Flood, TooManySessions}` | срабатывания `antibot` |

  События с `address` предназначены для ядра (аудит/безопасность); аддон **не должен** писать IP в
  публичные сообщения, оверлеи карты, конфиг или внешние логи.
- `api.publish(event)` — для тестов и ядра; аддонам обычно не нужен.
- Статус включённости модуля в v1.0.0: `OverloadConfig` передаётся в `on_enable` (все секции с
  явными `enabled`), а снаружи — `GET /api/v1/status` (нужен токен `read`) и `[config]`;
  `module_enabled(name)` — `[planned v1.x]`.

### Auth

- `api.auth_status(uuid) -> AuthStatus` (`Offline`, `Unauthenticated { registered }`,
  `Authenticated { registered }`, метод `is_authenticated()`) — `[stable] [read-only]`.
- `api.is_authenticated(uuid) -> bool` — `[stable] [read-only]`; `false` для оффлайн/неавторизованных.
- `api.session(uuid) -> Option<PlayerSession>` — `[stable] [read-only]`: `uuid`, `name`,
  `joined_at`, `authenticated`, `registered`, `failed_attempts`, `last_attempt_at`; `address`
  скрыт (`pub(crate)`). Пароли, соли и Argon2-хэши в API отсутствуют полностью.
- Регистрация/вход/смена пароля — только командами `/register`, `/login`, `/changepass`.

### Anti-bot и anti-grief

- `api.stats() -> BlockStats` — `[stable] [read-only]` счётчики заблокированных действий
  (`total()`).
- События срабатываний: `ConnectionBlocked`, `SessionsKicked`, `ChatBlocked`, `CommandBlocked`,
  `PacketBlocked`, `ClickBlocked` — `[stable]` (см. таблицу событий).
- Лимиты и whitelist — только в `OverloadConfig` (`[antibot]`, `[antigrief]`), read-only для
  аддона; менять их можно только через `config.toml`/`PATCH /api/v1/config` (scope `config`).
- Per-player/IP статус-методы (`is_ip_blocked`, `check_action`, `connection_limits`) —
  `[planned v1.x]`; в v1.0.0 наружу отдаются только события и агрегированные счётчики.

### Perms

- `api.has_permission(uuid, node) -> bool` — `[stable] [read-only]`: учитывает bootstrap-admins,
  прямое членство в группах, наследование, веса, wildcard (`*`, `overload.*`, `prefix.*`),
  negative-ноды (`-node`) и кэш (инвалидируется модулем `perms` при мутациях).
- `api.get_primary_group(uuid) -> Option<String>` — `[stable] [read-only]`: группа с максимальным
  весом (например `default`, `admin`).
- `api.get_prefix(uuid) -> Option<String>` — `[stable] [read-only]`: префикс старшей группы.
- Группы по умолчанию: `default` (weight 0) и `admin` (weight 1000, нода `*`). Список нод `default`
  — в [COMMANDS_AND_PERMS.md](COMMANDS_AND_PERMS.md).
- `groups()`, `group_weight()`, `effective_nodes()` — `[planned v1.x]`; в v1.0.0 публичного списка
  групп через `OverloadAPI` нет (доступно через `/perm`, `/api/v1/players/<name>`).

### Economy

- Единица — **целые центы `i64`** (`100` = `1.00`). Дробные/отрицательные значения запрещены:
  `EconomyError::{InvalidAmount, SameAccount, InsufficientFunds, Overflow, Storage(String)}`.
- `get_balance(uuid) -> i64` — `[stable] [read-only]` (0 для неоткрытого счёта).
- `deposit(uuid, amount, reason) -> Result<i64, EconomyError>` — `[stable]`; атомарно добавляет
  центы, возвращает новый баланс (`BEGIN IMMEDIATE`, запись в `eco_transactions`).
- `withdraw(uuid, amount, reason) -> Result<i64, EconomyError>` — `[stable]`; атомарно списывает
  (`InsufficientFunds` при нехватке).
- `transfer(from, to, amount, reason) -> Result<(), EconomyError>` — `[stable]`; атомарно
  переводит между игроками (`SameAccount` при совпадении).
- `set_balance(uuid, amount, reason) -> Result<i64, EconomyError>` — `[stable]`; административная
  установка абсолютного баланса.
- `format_balance(cents) -> String` — `[stable] [read-only]`; использует `[economy]`
  (`currency_symbol`, `symbol_position`, `currency_name`).
- `top_balances(limit) -> Vec<(u128, String, i64)>` — `[stable] [read-only]`.
- Инварианты: любая мутация баланса — только через эти методы; внутри — `BEGIN IMMEDIATE` и
  `eco_transactions`; `reason` должен быть непустым стабильным идентификатором (`"clan:reward"`).
  Вызовы синхронные и короткие; не удерживайте внешние блокировки во время вызова.
- `ledger(...)` — `[planned v1.x]`; сырой `eco_transactions` наружу не отдаётся (для ИИ есть
  `GET /api/v1/logs/economy`, scope `investigate`).

### Essentials

- В v1.0.0 `OverloadAPI` не имеет прямых методов `spawn()/warps()/homes()/teleport()`
  (`[planned v1.x]`): они изменяются командами `/setspawn`, `/setwarp`, `/delwarp`, `/sethome`,
  `/delhome`, `/tpa*`.
- Read-only интеграция: `map` автоматически публикует `spawn` (слой `system`) и `warp:<name>`
  (слой `warps`) через `api.map_markers()` и `GET /map/overlays` / `GET /api/v1/map/overlays`.
- Если аддону нужен телепорт — используйте `mod_api::ServerHost` и `player.teleport(...)` в
  серверном тике/hook-е, не блокируя поток; изменения домов/варпов — только после появления
  `[planned v1.x]` API.

### Protect

- В v1.0.0 нет публичного метода чтения `co_logs`: последний актор/история блока доступны через
  `ai_api` (`GET /api/v1/logs/protect?u=&since=&r=&x=&y=&z=&dim=&limit=`, `GET
  /api/v1/investigate`, scope `investigate`) и команды `/co i`, `/co lookup` (`[stable]` HTTP).
- `api.audit(kind, player, detail)` — `[stable]` запись в `audit_log` (без возврата ошибок); не
  используйте для подмены блок-лога.
- `[planned v1.x]`: `last_actor(dim, x, y, z) -> Option<BlockActor>`, `block_history(filter) ->
  Vec<BlockRecord>` — строго read-only; аддон **не имеет права** изменять/удалять `co_logs` и
  `audit_log` и обходить `rolled_back`/`restore`.
- Прямой доступ к таблицам `co_logs`/`audit_log` из аддонов запрещён.

### Display

- `plain(text) -> Text`, `colored(text, color) -> Text`, `rich(markup) -> Text` — `[stable]`;
  `rich` поддерживает legacy-коды (`&a`, `&l`), hex-цвета, градиенты
  `<g:#RRGGBB:#RRGGBB>…</g>`, плейсхолдеры и метки. `get_prefix(uuid)` — `[stable]`.
- `send_message`, `broadcast`, `render_glyphs` — `[planned v1.x]`; в v1.0.0 аддон может вернуть
  `Text` из команды обратно через `mod_api`/`host.commands().feedback(...)`.
- Unicode-глифы `\uE000+` и negative spaces (`\u200B`/negative-space классы) — **не реализованы** в
  v1.0.0; задел и требования к ресурспаку — в [ROADMAP.md](../ROADMAP.md). Текущий `rich` работает
  только со стандартными символами и шрифтом Minecraft.

### Chat filter

- Публичных функций в `sdk` нет (`[planned v1.x]`: `normalize_message`, `check_message ->
  FilterVerdict`). Нормализация (регистр, `ё→е`, leet, схлопывание повторов, префиксные основы)
  и режимы `mask`/`block`/`log_only` работают внутри модуля на хуке чата.
- Нода обхода `overload.chat.filter_bypass` (`[stable]`), настройки — `OverloadConfig.chat_filter`
  для compiled-in модулей (`[read-only]`). Аддон не должен самостоятельно фильтровать/дублировать
  чат в обход `display::on_chat`.

### Chat translate

- В v1.0.0 публичного метода перевода нет (`[planned v1.x]`: `translate(text, target_lang)`,
  `language_for(uuid)`). Работают команда `/lang [code]` (`overload.chat.lang`) и провайдеры
  `none`/`mock`/`libretranslate`/`http`; `api_key` маскируется в `ai_api`.
- Контракт будущего API: сохранять метки `[pos]`, `[coords]`, `[bal]`, `[item]` (через
  плейсхолдеры `{0}`), возвращать оригинал при ошибке/таймауте, не отправлять в перевод
  сообщения длиннее `max_length` и уже переведённые/системные строки.

### Menus

- Публичного API регистрации пунктов/действий в v1.0.0 нет (`[planned v1.x]`:
  `register_menu_item`, `open_menu`, событие действия). Работают `/menu` (`/hub`) и
  `overload.menus.use`; `OverloadConfig.menus.enabled` доступен compiled-in модулям.
- Аддонам не следует напрямую вызывать `host.open_menu`/`menu_set_items` в обход реестра
  `MenuOwner` — это может рассинхронизировать состояние GUI.

### Shop и auction

- **Shop**: каталог — `config/overload_core/shop.toml` (read-only для аддонов; цены в целых
  центах, `sell_cents < buy_cents`), команда `/shop`, ноды `overload.shop.use`/`overload.shop.admin`.
  `[planned v1.x]`: `catalog() -> ShopCatalog`, `price_of(item_id)`. В v1.0.0 типизированного
  доступа через `OverloadAPI` нет; прямой парсинг/запись `shop.toml` или SQLite из аддона не
  поддерживается.
- **Auction**: read-only лоты доступны по HTTP `GET /api/v1/auction/listings?status=active|sold|
  cancelled|expired|all&u=&limit=` (scope `read`). Внутренние `auction_*` методы `OverloadAPI`
  (`create/buy/release/...`) помечены `pub(crate)` и в `sdk` не входят; `[planned v1.x]` —
  публичные типизированные обёртки. Любые будущие мутации балансов обязаны идти через
  `BEGIN IMMEDIATE` и `EconomyError`, без прямого доступа к `auction_listings`.

### Map и оверлеи

- `api.register_map_marker(MapMarker)`, `api.remove_map_marker(id) -> bool`,
  `api.map_markers() -> Vec<MapMarker>` — `[stable]`. Замена по `id`.
- `api.register_map_region(MapRegion)`, `api.remove_map_region(id) -> bool`,
  `api.map_regions() -> Vec<MapRegion>` — `[stable]`. Замена по `id`.
- `MapMarker`: `id: String`, `layer: String`, `dim: String`, `x/y/z: f64`, `label: String`,
  `color: String` (`#RRGGBB`), `icon: String` (`spawn`/`warp`/`dot`/…).
- `MapRegion`: `id`, `layer`, `dim`, `name`, `chunks: Vec<[i32; 2]>` (`[cx, cz]`),
  `polygon: Vec<[i32; 2]>` (`[x, z]`), `fill_color`, `border_color`, `meta: serde_json::Value`.
- Слои: `system` (спавн), `warps` (варпы), `clans`, `nations`, произвольные имена; UI показывает
  слои чекбоксами. Идентификаторы `spawn` и `warp:*` принадлежат `map`/`essentials` — не
  перезаписывайте их.
- Реестр хранится **в памяти**: регистрируйте оверлеи в `on_enable`, удаляйте в `on_disable`.
  Оба потребителя — `ai_api` (`GET /api/v1/map/overlays`) и веб-карта (`GET /api/overlays`) —
  читают один и тот же реестр. Видимость игроков (`show_players`, `hide_unauthenticated`,
  `/map hide`) применяется к `players`, но не к маркерам/регионам.
- `is_player_hidden(uuid)` и события изменения оверлеев — `[planned v1.x]`; видимость игрока
  задаётся `/map hide`/`/map show` (`overload.map.privacy`, SQLite `map_hidden`).

### ai_api и MCP-мост

- HTTP Control Plane слушает только loopback (`127.0.0.1:8787`), по умолчанию выключен
  (`ai_api.enabled = false`, `tokens = []`). Не-loopback `bind` отклоняется при старте.
- Аутентификация: `Authorization: Bearer <token>`; без/неверный токен — `401`, нехватка scope —
  `403`. Скоупы: `read`, `investigate`, `config`, `actions`. Токены маскируются как `***` в
  `GET /api/v1/config`/`/schema` и сохраняются при `PATCH /config`.
- `read`: `GET /api/v1/schema`, `/status`, `/players/<name>`, `/config`,
  `/auction/listings`, `/map/meta`, `/map/overlays`, `/map/tile`.
- `investigate`: `GET /api/v1/logs/protect`, `/logs/economy`, `/investigate`.
- `config`: `PATCH /api/v1/config` (JSON-секции; валидация, сохранение, hot-reload модулей).
- `actions`: `POST /api/v1/tools/<tool>` (`perm_set_group`, `perm_set_node`, `eco_give`,
  `eco_take`, `eco_set`, `protect_rollback`, `protect_restore`, `player_message`, `display_reload`).
- Встроенная веб-карта (`map.web`) — отдельный сервер на `127.0.0.1:8088` по умолчанию, **не часть
  `ai_api`**: только `GET`/`HEAD`, без токенов, `/api/v1/*` там `404`, `405` на мутации.
- MCP stdio-мост `tools/overload-mcp/overload_mcp.py` (Python stdlib, без зависимостей): env
  `OVERLOAD_API_URL` (по умолчанию `http://127.0.0.1:8787`) и `OVERLOAD_API_TOKEN`. Инструменты:
  `status`, `player_info`, `get_config`, `update_config`, `lookup_protect`, `lookup_economy`,
  `investigate_player`, `call_tool` — прямое соответствие HTTP-эндпоинтам и скоупам выше.
- Регистрация собственных tools/типизированный SDK-клиент — `[planned v1.x]`; внешние интеграции
  работают только через перечисленные эндпоинты/MCP.

## Правила безопасности и инварианты

1. **Никаких секретов и IP в публичных данных.** Пароли/хэши/соли не покидают `auth`; токены
   `ai_api` и `chat_translate.api_key` маскируются (`***`); `PlayerSession::address` скрыт;
   `address` в `CoreEvent` — чувствительные данные только для ядра, их нельзя логировать/отдавать
   игрокам, на карту или во внешние сервисы. В логах аудита IP не выводится в публичный чат.
2. **Деньги — только целые центы `i64`.** Мутации баланса — исключительно `deposit`/`withdraw`/
   `transfer`/`set_balance`; внутри SQLite `BEGIN IMMEDIATE`, запись в `eco_transactions`;
   частичные/дробные суммы и обход транзакций запрещены.
3. **Неблокирующие вызовы.** Обработчики команд/событий/тиков не делают сетевых/дисковых
   блокировок дольше миллисекунд; HTTP-серверы (`ai_api`, `map.web`) работают в отдельных потоках,
   а рендер карты — в тике с бюджетом `max_chunks_per_tick`.
4. **Ленивость.** Выключенный модуль не запускает фоновые потоки и не создаёт ленивые файлы/таблицы;
   `map_tiles`/`map_hidden` создаются только при `map.enabled = true`, `shop.toml` — при
   `shop.enabled = true`, `map.web` не стартует при `map.enabled = false`.
5. **Read-only границы.** `ai_api` read-scope не мутирует состояние; веб-карта read-only и не имеет
   доступа к `/api/v1/*`; аддоны не пишут в `co_logs`/`audit_log`/`map_tiles`/`eco_*` напрямую.
6. **Совместимость.** Аддон проверяет major `api_version()` и игнорирует неизвестные варианты
   `CoreEvent`/поля JSON; breaking changes — только при смене major.

## Как написать аддон

1. **Compiled-in модуль (поддерживаемый путь для v1.0.0).** Создайте файл в
   `plugin/overload_core/src/modules/<name>/mod.rs`, используйте только `crate::sdk::*` и
   `mod_api::*`. Реализуйте `OverloadModule` (обычно zero-sized `static`), зарегистрируйте его в
   `init_runtime()` в `src/lib.rs`, добавьте `register_commands(event)` в `Hooks::register_commands`
   и маршрутизацию в `Hooks::run_mod_command`; при необходимости добавьте хук в `impl Hooks`.
   Для доступа к `OverloadAPI` в хуках используйте `runtime().map(|rt| rt.api())`.
2. **Шаблон аддона.** Полный скелет:
   [`docs/examples/addon_template.rs`](examples/addon_template.rs) — модуль с проверкой
   `api_version()`, регистрацией региона/маркера и подпиской на `CoreEvent`, команда `/clan` с
   `has_permission` и экономические вызовы в целых центах. Cargo-target `examples/` не используется,
   потому что `cargo horizon-mod build` его отклоняет; скопируйте файл в `src/modules/clan_addon/mod.rs`
   и подключите в `src/lib.rs`. Публичный контракт `sdk` покрыт unit-тестами `cargo test --lib`.
3. **Минимальный сниппет:**

```rust
use overload_core::sdk::{
    colored, CoreEvent, EconomyError, MapMarker, OverloadAPI, OverloadConfig, OverloadModule,
};

struct ClanAddon;

impl OverloadModule for ClanAddon {
    fn name(&self) -> &'static str { "clan_addon" }

    fn on_enable(&self, api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
        if !api.api_version().starts_with("1.") {
            return Err(format!("unsupported SDK {}", api.api_version()));
        }
        api.register_map_marker(MapMarker {
            id: "clan:home".into(),
            layer: "clans".into(),
            dim: "minecraft:overworld".into(),
            x: 0.0, y: 64.0, z: 0.0,
            label: "Clan home".into(),
            color: "#FFB300".into(),
            icon: "dot".into(),
        });
        api.subscribe("clan_addon", |event| {
            if let CoreEvent::PlayerJoined { .. } = event { /* update cache */ }
        });
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        api.remove_map_marker("clan:home");
    }
}

fn reward(api: &OverloadAPI, player: u128) -> Result<Option<i64>, EconomyError> {
    if !api.has_permission(player, "overload.clan.use") {
        return Ok(None);
    }
    let _label = colored(format!("Баланс: {}", api.format_balance(api.get_balance(player))), "green");
    api.deposit(player, 100, "clan_addon:reward").map(Some) // 100 центов = 1.00
}
```

4. **Сторонний отдельный Horizon-мод.** В одном `.hmod` может быть только один `impl Hooks`
   (он принадлежит `OverloadCore`), а `OverloadRuntime`/`OverloadAPI` живут внутри процесса
   OverloadCore. Поэтому «аддон» в v1.0.0 — это модуль/форк, собираемый в этом же крейте (или
   интеграция по HTTP `ai_api`). Автозагрузки внешних `.hmod`-аддонов и стабильного ABI между
   процессами пока нет — см. [ROADMAP.md](../ROADMAP.md).

## Чек-лист перед публикацией аддона

- [ ] `cargo check`, `cargo test --lib` и `cargo horizon-mod build` проходят.
- [ ] Используются только `crate::sdk::*`/`overload_core::sdk::*`, без `Database`, `OverloadRuntime`,
      прямого SQL и приватных таблиц.
- [ ] Проверяется major `api_version()`; неизвестные `CoreEvent`/поля JSON игнорируются.
- [ ] Деньги — в целых центах `i64`, мутации — через `deposit/withdraw/transfer/set_balance`.
- [ ] Нет логирования/публикации IP-адресов, паролей/хэшей, токенов и `api_key`.
- [ ] Оверлеи карты регистрируются в `on_enable` и удаляются в `on_disable`; id не конфликтуют с
      `spawn`/`warp:*`.
- [ ] Обработчики событий/команд короткие и неблокирующие; фоновые потоки останавливаются в
      `on_disable`.
- [ ] Секреты и локальные конфиги не попадают в git (`.gitignore`).
