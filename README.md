# OverloadCore

Модульный серверный нативный мод (`.hmod`) для **Horizon Server 26.4.1** (Minecraft Java Edition 26.4.1).
Ядро с реестром модулей и девять модулей: `auth` (регистрация/вход), `perms` (группы и права),
`economy` (целые центы и атомарные переводы), `essentials` (спавн, дома, варпы, tpa, ЛС и префиксы),
`protect` (асинхронный блок-лог, поиск, откат и восстановление), `display` (Tab, sidebar и
интерактивный чат), `ai_api` (локальный Control Plane и MCP stdio-мост), `antibot` (лимиты
подключений) и `antigrief` (антиспам чата, команд, пакетов и кликов).

| Параметр | Значение |
| --- | --- |
| API Horizon | `0.2` |
| Horizon commit | `0342a42bd8279d6d5ba4b06ef6f3271b797f5667` |
| horizon-mixins | `4b21053b491513f3991272cca1898e39889de06c` |
| Игра | `26.4.1` |
| Сторона | `server` (dedicated) |
| Возможности | `capabilities = ["registries"]` |
| Rust | `1.99.1`, цель `x86_64-pc-windows-gnu` (`edition = "2024"`) |

## Возможности

### Ядро (`src/core/`, `src/api/`)
- Загрузка и сохранение `config/overload_core/config.toml` через `Host::config_files()`; при первом
  запуске файл создаётся со значениями по умолчанию, при ошибке разбора используются значения по
  умолчанию, а файл остаётся нетронутым.
- Реестр модулей (`OverloadModule`: `name`, `on_enable`, `on_disable`, `on_tick`), внутренняя шина
  событий (`EventBus`, `CoreEvent`) и SQLite-аудитор (`audit_log`) при `log_events = true`.
- `OverloadAPI` — фасад для модулей: сессии игроков и статус авторизации (`SessionRegistry`),
  проверки антибота/антиспама (`ProtectionChecks`), права (`has_permission`, `get_prefix`,
  `get_primary_group`),
  экономика (`get_balance`, `format_balance`, `deposit`, `withdraw`, `transfer`, `set_balance`,
  `top_balances`), логгер, SQLite-хранилище.
- Хранилище: `<инстанс>/horizon-mod-data/overload_core/overload_core.db` (SQLite, WAL; таблицы
  `auth_users`, `player_last_pos`, `perm_groups`, `perm_nodes`, `perm_user_groups`, `eco_accounts`,
  `eco_transactions`, `essentials_spawn`, `essentials_homes`, `essentials_warps`, `co_logs`, `audit_log`,
  `meta`). Пароли хранятся только как Argon2id-хеши.

### `auth` — авторизация
- Команды: `/register <пароль> <пароль>` (алиас `/reg`), `/login <пароль>` (алиас `/l`),
  `/changepass <старый> <новый>` (алиас `/cp`). Пароль 6–64 символа, без пробелов.
- До входа игроку блокируются движение, чат, все команды кроме auth-команд и любые взаимодействия
  (клики, ломание/установка блоков, сундуки, сущности, выброс предметов и т. д.).
- Таймаут входа 60 с: неавторизованный игрок отключается; напоминание отправляется каждые 5 с.
- Последняя позиция (`dimension`, `x`, `y`, `z`, `yaw`, `pitch`) сохраняется при выходе в
  `player_last_pos`; после успешного `/login` (или `/register`, если позиция уже была сохранена)
  игрок возвращается туда же с тем же углом обзора. Неавторизованные сессии (таймаут, кик, реконнект
  до входа) не перезаписывают сохранённую позицию координатами точки входа.
- Защита от перебора: после 5 неудачных попыток за 300 с — блокировка на 60 с. Неудачные попытки
  пишутся в `audit_log` как `auth_login_failed` (`attempts=N locked=false|true`), попытки во время
  блокировки — `auth_login_locked` (`retry_after=Ns`); после истечения `lockout_secs` вход снова доступен.
- Если модуль выключен (`auth.enabled = false`), игроки считаются авторизованными, сессии всё равно
  отслеживаются API.

### `perms` — права (аналог LuckPerms)
- Таблицы: `perm_groups` (`id`, `name`, `weight`, `prefix`, `suffix`, `inherit_from`),
  `perm_nodes` (`subject_type`: `group`|`user`, `subject_id`, `node`, `allowed`),
  `perm_user_groups` (`player_uuid`, `group_id`).
- Wildcard-ноды (`*`, `overload.*`, `overload.essentials.*`), отрицательные ноды (`-node` или
  `allowed=false`), наследование `inherit_from` (имена групп через запятую) и веса групп.
  Пользовательские ноды приоритетнее групповых; при равном приоритете запрет побеждает.
- Кэш в памяти (`PermissionService`) по `(uuid, node)` и префиксам; сбрасывается после каждой мутации.
- При старте создаются группы `default` (weight 0; базовые пользовательские ноды essentials:
  `spawn`, `sethome`, `home`, `delhome`, `homes`, `warp`, `warps`, `tpa`, `tpaccept`, `tpdeny`, `msg`)
  и `admin` (weight 1000, нода `*`). Административные ноды (`setspawn`, `warp.admin`,
  `homes.unlimited`, `cooldown.bypass`) в `default` не входят.
- Команды (требуют `overload.perm.admin`; консоль сервера разрешена всегда):
  - `/perm group create <name> [weight]`
  - `/perm group <name> setperm <node> [true|false]` — нода берётся как `text`, поэтому `*` и
    `overload.*` пишутся без кавычек;
  - `/perm group <name> setprefix <prefix>`
  - `/perm user <player> setgroup <group>`
  - `/perm user <player> setperm <node> [true|false]`
  - `/perm check <player> <node>`
- Первый админ: `[perms] bootstrap_admins = ["Ник"]` в конфиге (ник проходит все проверки) либо
  выполнение команд из консоли сервера.
- API: `OverloadAPI::has_permission(player, node) -> bool`, `get_prefix(player) -> Option<String>`.

### `economy` — экономика (аналог Vault)
- Таблицы: `eco_accounts` (`player_uuid`, `balance_cents INTEGER`), `eco_transactions` (лог
  операций: `kind`, `from_uuid`, `to_uuid`, `amount_cents`, `reason`). Деньги хранятся только в
  целых центах, float не используется.
- `deposit`, `withdraw`, `transfer`, `set_balance` выполняются в SQLite-транзакциях
  `BEGIN IMMEDIATE`: защита от двойного списания, отрицательных балансов и переполнения.
- Команды:
  - `/bal [player]` (алиас `/balance`);
  - `/pay <player> <amount>` — только для авторизованного игрока;
  - `/eco give|take|set <player> <amount>` — только с правом `overload.economy.admin` (консоль
    разрешена);
  - `/baltop` — топ-10 балансов.
  Суммы вида `12.50` разбираются в целые центы без float; отрицательные суммы и суммы с более чем
  двумя знаками после запятой отклоняются.
- API: `get_balance(player) -> i64`, `format_balance(cents) -> String`,
  `deposit/withdraw(player, amount_cents, reason) -> Result<i64, EconomyError>`,
  `transfer(from, to, amount_cents, reason) -> Result<(), EconomyError>`, `set_balance`, `top_balances`.
- Валюта (`[economy]`): `currency_name = "монет"`, `currency_symbol = "$"`,
  `symbol_position = "prefix"` (`prefix` → `$100.50`, `suffix` → `100.50$`). Если символ пустой,
  вместо него после суммы выводится `currency_name` (`100.50 монет`). `OverloadAPI::format_balance`
  используется в `/bal`, `/baltop`, `/pay`, `/eco`, а также в `%balance%` и `[bal]` модуля `display`.

### `essentials` — спавн, дома, варпы, tpa, ЛС и префиксы
- **Спавн:** таблица `essentials_spawn` (`id`, `dimension`, `x`, `y`, `z`, `yaw`, `pitch`, `updated_at`).
  `/setspawn` сохраняет текущую позицию и обзор (право `overload.essentials.setspawn`, только игрок);
  `/spawn` телепортирует на сохранённый спавн (`overload.essentials.spawn`).
- **Дома:** таблица `essentials_homes` (`uuid`, `name`, `dimension`, `x`, `y`, `z`, `yaw`, `pitch`,
  `created_at`, уникальный ключ `(uuid, name)`). Команды `/sethome [name]`, `/home [name]`,
  `/delhome <name>`, `/homes` (имя по умолчанию `home`). Права: `overload.essentials.sethome`,
  `.home`, `.delhome`, `.homes`. Лимит `[essentials] max_homes = 3`; обход —
  `overload.essentials.homes.unlimited`.
- **Варпы:** таблица `essentials_warps` (`name`, `dimension`, `x`, `y`, `z`, `yaw`, `pitch`,
  `created_by`, `created_at`). Команды `/setwarp <name>`, `/delwarp <name>`, `/warp <name>`, `/warps`.
  Игрокам нужны `overload.essentials.warp` (телепорт) и `overload.essentials.warps` (список);
  создание/удаление — `overload.essentials.warp.admin` (консоль может удалять варпы).
- **Телепорт к игроку:** `/tpa <player>`, `/tpaccept`, `/tpdeny`; активные запросы хранятся в памяти
  с таймаутом `[essentials] tpa_timeout_secs = 60`. Оба игрока должны быть онлайн и авторизованы.
  Права: `overload.essentials.tpa`, `.tpaccept`, `.tpdeny`.
- **Личные сообщения и префиксы:** `/msg <player> <text>` (корни `/w`, `/tell` заменяют vanilla-команды
  через `replace_vanilla_commands`), право `overload.essentials.msg`. В публичном чате префикс из
  `OverloadAPI::get_prefix(player)` добавляется перед текстом сообщения (например,
  `<NoPerms> [VIP] hello`).
- **Кулдаун телепортов:** `[essentials] teleport_cooldown_secs = 5` для `/spawn`, `/home`, `/warp` и
  принятого `/tpaccept`; обход — `overload.essentials.cooldown.bypass`.

### `protect` — блок-лог, поиск, откат и восстановление (аналог CoreProtect)
- Таблица `co_logs` (`id`, `ts`, `actor_uuid`, `actor_name`, `action`, `dimension`, `x`, `y`, `z`,
  `old_data`, `new_data`, `rolled_back`) с индексами `(dimension, x, y, z, ts)` и `(actor_name, ts)`.
- События `block_changed_by` (`break`, `place`, `interact`, `explode`) и открытие/закрытие контейнеров
  (`container_add`, `container_take`) только складываются в неблокирующую очередь
  `std::sync::mpsc::channel`. Фоновый поток `overload-protect-writer` сбрасывает очередь одной
  транзакцией `BEGIN IMMEDIATE ... COMMIT`: раз в `batch_interval_ms` (500 мс) или при 100 записях;
  игровые хуки SQLite не трогают.
- `break`: `old_data` — разрушенный блок, `new_data` — воздух; `place` — наоборот; `interact` — изменение
  состояния блока игроком (двери, кнопки, плиты и т. п.); `explode` — блоки, уничтоженные взрывом
  (`actor_uuid = "#explosion"`, `actor_name` — тип взрывчатки или `#explosion`).
- Контейнеры: при открытии и закрытии меню игрока снимается официальный `container_listing` через
  capability `ITEMS`; разница слотов пишется как `container_add` / `container_take` с `old_data`/`new_data`
  вида `minecraft:stone x15`. В Horizon 26.4.1 нет post-write хука с игроком для вставки предмета в
  контейнер, поэтому логируется итог визита игрока (разница снимков открытия и закрытия).
- При старте удаляются записи старше `retention_days` (14 дней).
- Команды (консоль разрешена; игроку нужно `overload.protect.admin` или точечное право):
  - `/co i` (алиас `/co inspect`) — переключает режим инспектора (`overload.protect.inspect`): клик по
    блоку/сундуку выводит в чат последние 10 записей по этим координатам;
  - `/co lookup [u:<player>] [t:<time>] [r:<radius>]` (`overload.protect.lookup`) — поиск событий;
    `t:` — `30s`, `10m`, `1h`, `2d`, `1w` (по умолчанию `1h`), `r:` ограничивается `max_radius` и
    центрируется на игроке (по умолчанию `default_radius = 10`);
  - `/co rollback [u:<player>] [t:<time>] [r:<radius>]` (`overload.protect.rollback`) — откатывает
    найденные `break`/`place`/`interact`/`explode` в обратном порядке (`break` возвращает `old_data`,
    `place` возвращает `old_data`/воздух) и помечает записи `rolled_back = 1`;
  - `/co restore [u:<player>] [t:<time>] [r:<radius>]` (право `overload.protect.rollback`) — возвращает
    откаченные записи в прямом порядке (`new_data`) и снимает `rolled_back`.
- Перед `lookup`/`rollback`/`restore` очередь принудительно сбрасывается, чтобы только что сделанные
  изменения были видны; записи от самого отката приходят с причиной `Mod` и в лог не попадают.

### `display` — Tab-лист, sidebar и интерактивный чат
- **Tab:** `PlayerRef::tab_list(header, footer)` (заголовок и подвал из `tab_header`/`tab_footer`,
  многострочные, с `&`-кодами, hex `&#RRGGBB` и посимвольными градиентами
  `<g:#RRGGBB:#RRGGBB>текст</g>`, включая `&l` внутри). Дефолтный пресет: пустые строки-«воздух»
  сверху/снизу, градиентный заголовок `<g:#FFB300:#FF6D00>&lOVERLOAD</g>`, тонкий разделитель и
  спокойные метрики `Онлайн`/`TPS`/`Баланс`/`Пинг`. Имя игрока задаётся `PlayerRef::set_list_name`:
  при заданном `OverloadAPI::get_prefix` показывается `tab_player_format` (`%prefix% %player%`), без
  префикса остаётся обычный ник.
- **Sidebar:** `PlayerRef::set_sidebar(Some(Sidebar))` — градиентный заголовок и 7 компактных строк
  без жирного шрифта: серые подписи `#6B7280`, светлые значения `#E5E7EB`, акценты `#FFB300`/`#FBBF24`.
  `/sb` (алиасы `/sidebar`, `/scoreboard`; корень vanilla `/scoreboard` заменяется через
  `replace_vanilla_commands`) включает/выключает панель игрока (состояние в памяти).
- **Интерактивный чат:** при `chat_enabled` публичное сообщение форматируется по `chat_format`
  (`%prefix% &#E5E7EB%player% &#6B7280› &#F3F4F6%message%`; при пустом префиксе лишний пробел не
  выводится). Ник кликабелен: `click = SuggestCommand("/msg <ник> ")`, hover показывает группу,
  баланс и «Написать в ЛС». Метки в сообщении:
  `[pos]`/`[coords]` → `[⌖ x, y, z]` (акцент `#38BDF8`, click — копировать координаты, hover — мир и
  «Кликните, чтобы скопировать»), `[bal]` → `[$баланс]` (`#FBBF24`),
  `[item]` → `[Предмет xN]` (`#E5E7EB`/`#9CA3AF`, hover `TextHover::Item`). Поддерживаются `&0`–`&f`,
  `&k`–`&o`, `&r`, `&#RRGGBB` и `<g:…>…</g>`. Ванильная обёртка `<ник> ` отменяется: строка уходит
  через `host.messages().broadcast` всем игрокам и в лог, а `server_chat` отменяется.
- **Команды и подсказки:** подкоманды (`/co lookup|rollback|restore`, `/eco give|take|set`,
  `/tab reload`, `/display reload`, `/perm group|user|check`) зарегистрированы явными литералами;
  онлайн-цели `/pay`, `/tpa`, `/msg`, `/w`, `/tell` используют typed-аргумент `player` (подсказки
  ников от клиента). `/home`, `/delhome`, `/warp`, `/delwarp`, `/bal`, `/eco`, `/perm` и
  `/co lookup|rollback|restore` получают серверные подсказки через `tab_complete` (дома, варпы,
  игроки, группы, `u:`/`t:`/`r:`-токены с tooltip). `/co` оставляет colon-синтаксис
  `u:<player> t:<time> r:<radius>` одним greedy `text`-аргументом, потому что typed-`word` в
  Horizon 26.4.1 отклоняет `:` внутри токена. `player_commands_sent` скрывает админ-корни без
  соответствующих прав и оставляет неавторизованным только auth-команды; после `/login`/`/register`
  и после мутаций `/perm` (а также `perm_set_group`/`perm_set_node` через `ai_api`) дерево команд
  пересылается (`player_resend_command_tree`). У Horizon API нет поля `description` у команды —
  только `usage`-строка; описания доступны в tooltip серверных подсказок.
- **Плейсхолдеры:** общий резолвер для Tab, sidebar и чата: `%player%`, `%prefix%`, `%group%`,
  `%balance%`, `%online%`, `%tps%`, `%ping%`, `%world%`, `%x%`, `%y%`, `%z%` (TPS — из
  `host.tick_stats()`, пинг — `PlayerRef::latency`, группа — `get_primary_group`).
- **Производительность:** Tab и sidebar обновляются раз в `update_interval_ms` (по умолчанию
  1000 мс; новый игрок получает их сразу), а не каждый тик; плейсхолдеры берут кэши `OverloadAPI`,
  SQLite на каждый тик не опрашивается. Неизменившееся имя в Tab не пересылается.
- **Команды:** `/tab reload` и `/display reload` (право `overload.display.admin`, консоль разрешена)
  перечитывают `config/overload_core/config.toml` и сразу применяют новые шаблоны, интервал и
  выключатели без рестарта; при ошибке разбора прежние шаблоны сохраняются.
- **Ограничения API 26.4.1:** локализованное серверное имя предмета не отдаётся отдельным
  методом — берётся `display_name_plain`, затем `host.translate("block.<ns>.<path>")` /
  `"item.<ns>.<path>"`, иначе аккуратное имя из id; `TextHover::Item` показывает предмет и
  количество без полного component patch (`components = None`). Hover/click и hex-цвета
  поддерживаются `TextStyle`/`TextClick`/`TextHover` нативно.

### `ai_api` — локальный Control Plane для ИИ-агентов
- **Транспорт:** лёгкий HTTP/1.1 сервер на `std::net::TcpListener` в фоновом потоке
  `overload-ai-api` (без веб-фреймворков, только `std` + `serde_json`). Слушает **только loopback**
  (`127.0.0.1:8787` по умолчанию; не-loopback `bind` отклоняется при старте). Включён по умолчанию
  выключенным: `[ai_api] enabled = false`.
- **Авторизация:** каждый `/api/v1/*` требует `Authorization: Bearer <token>` из
  `[[ai_api.tokens]]`; нет/неверный токен → `401 Unauthorized`, не хватает скоупа →
  `403 Forbidden`. Скоупы: `read`, `investigate`, `config`, `actions`.
- **Эндпоинты:**
  - `read`: `GET /api/v1/schema` (машиночитаемое описание эндпоинтов, инструментов и всех секций/ключей
    `config.toml`), `GET /api/v1/status` (версия, аптайм, включённые модули, TPS, онлайн-игроки с
    `name`/`uuid`/`dimension`), `GET /api/v1/players/<name>` (UUID, группа, префикс, `balance_cents`,
    `balance` через `OverloadAPI::format_balance`, последняя позиция, дома, последнее время входа),
    `GET /api/v1/config` (все секции; `ai_api.tokens[*].token` маскируются как `***`);
  - `investigate`: `GET /api/v1/logs/protect?u=&since=&r=&x=&y=&z=&dim=&limit=`,
    `GET /api/v1/logs/economy?u=&since=&limit=`,
    `GET /api/v1/investigate?u=&since=&limit=` (профиль + `co_logs` + `eco_transactions` + общая
    хронологическая лента `timeline` с `ts`/`source`/`summary`/`details`); `since` — `30s`, `10m`,
    `1h`, `2d`, `1w`, `limit` ограничивается `max_limit` (200);
  - `config`: `PATCH /api/v1/config` с JSON-объектом вида `{"essentials":{"max_homes":5}}` —
    валидирует ключи и типы, сохраняет `config.toml`, **не меняя `ai_api` и его токены**, обновляет
    runtime-конфиг и делает горячий reload модулей (display применяет шаблоны сразу);
  - `actions`: `POST /api/v1/tools/<tool>` — `perm_set_group`, `perm_set_node`, `eco_give`, `eco_take`,
    `eco_set`, `protect_rollback`, `protect_restore`, `player_message`, `display_reload`.
- **Потокобезопасность:** HTTP-поток не трогает `ServerHost`; запросы, которым нужен серверный поток
  (status, PATCH конфига, инструменты), ставятся в очередь и исполняются в `on_tick` с таймаутом
  ответа 3 с. Все действия и PATCH пишутся в `audit_log` (`ai_api_tool`, `ai_api_config_patch`).
- **MCP stdio-мост:** `tools/overload-mcp/overload_mcp.py` — standalone Python-скрипт без внешних
  зависимостей (JSON-RPC 2.0 `initialize`, `tools/list`, `tools/call`), берёт `OVERLOAD_API_URL` и
  `OVERLOAD_API_TOKEN` из env и отдаёт инструменты `status`, `player_info`, `get_config`,
  `update_config`, `lookup_protect`, `lookup_economy`, `investigate_player`, `call_tool`. Примеры для
  OpenCode/Cursor и подключения через SSH — в `tools/overload-mcp/README.md`.

### `antibot` — защита от ботов и флуда подключениями
- Лимит принятых подключений с IP: 20 за 60 с; превышение — временная блокировка IP на 600 с.
- Лимит одновременных сессий с одного IP: 3 (отказ на `player_login_start` с причиной).
- При флуде подключениями IP блокируется, а уже онлайн-сессии с этого IP автоматически
  отключаются (`flood_kick`); события `connection_blocked` и `sessions_kicked` пишутся в аудит.
- Белый список по умолчанию — loopback и приватные сети LAN; записи задаются как IP или CIDR:
  `127.0.0.0/8`, `::1`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`,
  `fc00::/7`, `fe80::/10`. Эти адреса обходят все проверки (удобно для ручных тестов из LAN; для
  продакшена уберите LAN-диапазоны, если antibot должен действовать и на локальную сеть).

### `antigrief` — антиспам
- Чат: 4 сообщения за 5 с; Команды: 8 за 5 с (лишние отклоняются с сообщением и записью в аудит).
- Пакеты: 400 play-пакетов от клиента в секунду на игрока (лишние отбрасываются в `serverbound_packet`);
  клики/взаимодействия: 12 в секунду (ломание/установка, ПКМ, контейнеры, сущности).
- Один физический клик вызывает несколько хуков (обе руки, фазы блока/предмета), поэтому решение по
  клику переиспользуется 50 мс и считается один раз; спам быстрыми кликами всё равно упирается в лимит.
- Отказы пишутся в аудит: `chat_rate_limited`, `command_rate_limited`, `click_rate_limited`,
  `packet_rate_limited` (для пакетов и кликов — не чаще одной записи в секунду на игрока).
- У каждой проверки свой выключатель `enabled` и пороги в `[antigrief]`.

## Структура

```
OverloadCore/
├── AGENTS.md                    заметки для агентов
├── README.md
├── .gitignore
├── plugin/overload_core/
│   ├── Cargo.toml               зависимости (argon2, rusqlite bundled, serde, toml, getrandom)
│   ├── Cargo.lock
│   ├── horizon-mod.toml         манифест .hmod (id, api, side, capabilities, [native])
│   └── src/
│       ├── lib.rs               единственный impl Hooks и маршрутизация в ядро
│       ├── core/
│       │   ├── config.rs        OverloadConfig, config/overload_core/config.toml
│       │   ├── event_bus.rs     EventBus и CoreEvent
│       │   ├── module.rs        OverloadModule и ModuleRegistry
│       │   └── runtime.rs       OverloadRuntime (старт, тик, остановка)
│       ├── api/
│       │   ├── mod.rs           OverloadAPI
│       │   ├── sessions.rs      PlayerSession, AuthStatus, SessionRegistry
│       │   ├── checks.rs        ProtectionChecks (подключения, трафик, статистика)
│       │   ├── permissions.rs   PermissionService (кэш, wildcard/negative evaluation)
│       │   ├── storage.rs       SQLite-хранилище (auth, perms, eco, essentials, protect, audit)
│       │   ├── logger.rs        логгер в консоль Horizon
│       │   └── text.rs          Text-хелперы (colored, plain)
│       └── modules/
│           ├── auth/            mod.rs, password.rs (Argon2id)
│           ├── perms/mod.rs     группы, права, команды /perm
│           ├── economy/mod.rs   счета, атомарные операции, команды /bal /pay /eco /baltop
│           ├── essentials/mod.rs спавн, дома, варпы, tpa, /msg и префиксы чата
│           ├── protect/mod.rs    асинхронный блок-лог, /co i|lookup|rollback|restore
│           ├── display/mod.rs    Tab, sidebar, интерактивный чат, /sb и /display reload
│           ├── ai_api/mod.rs     локальный HTTP Control Plane /api/v1 и очередь серверных задач
│           ├── antibot/mod.rs
│           └── antigrief/mod.rs
├── tools/
│   └── overload-mcp/             MCP stdio-мост (overload_mcp.py) и README с примерами
└── test-server/
    ├── server.toml              конфиг Horizon Server 26.4.1
    ├── eula.txt
    ├── prepare-engine.ps1       сборка test-server/engine из native-сборки мода
    ├── start.bat                запуск на Windows
    └── start.sh                 запуск на Linux/macOS (если engine подготовлен там)
```

## Конфигурация

Файл: `config/overload_core/config.toml` в папке инстанса сервера (рядом с `server.toml`).
Horizon отдаёт моду только его собственные пути в `config/` (`config/<mod id>/...`), поэтому
`config/config.toml` отклоняется движком. Файл создаётся при первом запуске, изменения применяются
после перезапуска сервера.

```toml
log_events = true                # писать события в таблицу audit_log

[auth]
enabled = true
login_timeout_secs = 60
min_password_len = 6
max_password_len = 64
max_login_attempts = 5
failure_window_secs = 300
lockout_secs = 60
[auth.messages]                  # все тексты сообщений (регистрация, вход, ошибки, таймаут)

[antibot]
enabled = true
max_connections_per_minute = 20
max_sessions_per_ip = 3
window_secs = 60
block_duration_secs = 600
whitelist = [                      # IP или CIDR; по умолчанию loopback + приватные сети LAN
  "127.0.0.0/8", "::1", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16",
  "169.254.0.0/16", "fc00::/7", "fe80::/10",
]
[antibot.messages]               # ip_blocked, too_many_sessions, flood_kick

[antigrief]
enabled = true
[antigrief.chat]     enabled = true; max_messages = 4;  window_secs = 5; message = "..."
[antigrief.commands] enabled = true; max_commands = 8;  window_secs = 5; message = "..."
[antigrief.packets]  enabled = true; max_packets_per_second = 400
[antigrief.clicks]   enabled = true; max_clicks_per_second = 12

[perms]
bootstrap_admins = []            # ники, проходящие все проверки (первый админ)

[essentials]
max_homes = 3                    # лимит домов (обход: overload.essentials.homes.unlimited)
tpa_timeout_secs = 60            # время жизни запроса /tpa
teleport_cooldown_secs = 5       # кулдаун телепортов (обход: overload.essentials.cooldown.bypass)

[protect]
enabled = true                   # писать block/container/explosion события в co_logs
retention_days = 14              # чистка старых записей при старте
batch_interval_ms = 500          # интервал сброса батча (также при 100 записях)
default_radius = 10              # радиус /co lookup|rollback|restore по умолчанию
max_radius = 50                  # максимальный радиус

[display]
enabled = true
update_interval_ms = 1000        # обновление Tab и sidebar (не каждый тик)
tab_enabled = true
tab_header = [
  "",
  "<g:#FFB300:#FF6D00>&lOVERLOAD</g>",
  "&#6B7280────────────────",
  "&#6B7280Онлайн: &#E5E7EB%online%  &#6B7280•  &#6B7280TPS: &#E5E7EB%tps%",
  "",
]
tab_footer = [
  "",
  "&#6B7280Баланс: &#FFB300%balance%  &#6B7280•  &#6B7280Пинг: &#E5E7EB%ping%ms",
  "",
]
tab_player_format = "%prefix% %player%"   # при пустом префиксе остаётся обычный ник
sidebar_enabled = true
sidebar_title = "<g:#FFB300:#FF6D00>&lOVERLOAD</g>"
sidebar_lines = [
  "&#6B7280Игрок  &#E5E7EB%player%",
  "&#6B7280Группа  %prefix% &#FFB300%group%",
  "&#6B7280Баланс  &#FBBF24%balance%",
  "&#6B7280Онлайн  &#E5E7EB%online%",
  "&#6B7280Мир  &#E5E7EB%world%",
  "&#6B7280Координаты  &#E5E7EB%x%, %y%, %z%",
  "&#6B7280overload.server",
]
chat_enabled = true
chat_format = "%prefix% &#E5E7EB%player% &#6B7280› &#F3F4F6%message%"

[economy]
currency_name = "монет"         # валюта словами, если currency_symbol пустой
currency_symbol = "$"           # символ валюты
symbol_position = "prefix"      # "prefix" ($100.50) или "suffix" (100.50$)

[ai_api]
enabled = false                 # локальный Control Plane по умолчанию выключен
bind = "127.0.0.1:8787"         # только loopback
max_limit = 200                 # максимум limit для логов/расследований
tokens = []                     # или [[ai_api.tokens]]:
# [[ai_api.tokens]]
# name = "readonly-investigator"
# token = "change-me"
# scopes = ["read", "investigate"]
```

## Сборка

Нужны (Windows x64):
- Rustup-тулчейн `1.99.1-x86_64-pc-windows-gnu` (компилятор `rustc 1.99.1`, цель `x86_64-pc-windows-gnu`);
- `gcc` из w64devkit (или другой MinGW-w64) в `PATH` — им собирается встроенный SQLite (`rusqlite` с
  `bundled`) и линкуется GNU-цель;
- `cargo-horizon-mod`, собранный из `crates/cargo-horizon-mod` Horizon commit `0342a42`
  (или готовый бинарник от того же коммита) в `PATH`.

```powershell
rustup toolchain install 1.99.1-x86_64-pc-windows-gnu
cd <repo-root>\plugin\overload_core

$env:RUSTUP_TOOLCHAIN = "1.99.1-x86_64-pc-windows-gnu"
$env:PATH = "<путь_к_w64devkit>\bin;<путь_к_cargo-horizon-mod>;$env:USERPROFILE\.cargo\bin;$env:PATH"

cargo check                      # быстрая проверка типов
cargo build --release            # обычная release-сборка (GNU cdylib), проверка компиляции
cargo horizon-mod build          # .hmod + native DLL для dedicated-сервера
```

`cargo build --release` собирает `target/release/overload_core.dll` как обычный GNU cdylib; для запуска
на Horizon используется именно DLL из `target/horizon-mod/native/...`, которую кладёт `cargo horizon-mod build`.

Результаты:
- `target/horizon-mod/overload_core.hmod` — пакет мода;
- `target/horizon-mod/native/0342a42bd827/overload_core.dll` — нативная библиотека;
- `target/horizon-mod/native/0342a42bd827/sdk-whole/` — SDK и engine-слайс 26.4.1 (скачиваются
  автоматически при первой сборке; нужны для `prepare-engine.ps1`).

Примечание: `cargo horizon-mod check` дополнительно собирает wasm32-цель, для встроенного SQLite там
нужен `clang`; для проверки используйте `cargo check` и `cargo horizon-mod build`.

## Локальный тестовый сервер (Horizon Server 26.4.1)

`test-server/` — раннер для `0.0.0.0:25565` (`server.toml`: `bind = ""`, движок слушает IPv6+IPv4 на всех
интерфейсах; `accept_older_clients = true` — принимаются клиенты 1.20.5–26.4 с трансляцией пакетов),
offline-mode, без вайтлиста, мир `OverloadTest`, seed `12345`. В git попадают только
`server.toml`, `eula.txt`, `start.bat`, `start.sh`, `prepare-engine.ps1`; ресурсы, движок, конфиг мода,
база, мир, кеши и логи игнорируются.

### Подготовка (один раз)

1. Положите `horizon-server.exe` и `horizon-ctl.exe` из релиза `horizon-windows-x64` (26.4.1) в
   `test-server\horizon\`.
2. Подготовьте ресурсы 26.4.1 в `test-server\resources` (папка релиза содержит `horizon-prepare.exe`,
   `research-lock.json` и `exporters\`):

   ```powershell
   # официальный лаунчер с установленной 26.4.1
   .\horizon-prepare.exe --prepare --root . --minecraft-dir "$env:APPDATA\.minecraft" `
       --output <repo-root>\test-server\resources

   # или с явными файлами 26.4.1
   .\horizon-prepare.exe --prepare --root . --server-jar server.jar --client-jar client.jar `
       --version-json 26.4.1.json --libraries-dir <libraries> --assets-dir <assets> `
       --output <repo-root>\test-server\resources

   # проверка полноты
   .\horizon-prepare.exe --check --root . --output <repo-root>\test-server\resources
   ```

3. Соберите мод (см. «Сборка»): должен существовать
   `plugin\overload_core\target\horizon-mod\native\0342a42bd827\overload_core.dll`.

### Запуск

```powershell
<repo-root>\test-server\start.bat
```

`start.bat` вызывает `prepare-engine.ps1`, который собирает `test-server\engine\`:
- копирует `horizon-client.exe` из SDK-слайса как `horizon-engine.exe`, runtime-DLL (`horizon_core.dll`,
  `horizon_mod_host.dll`, `horizon_mod_runtime.dll`, `horizon_mod_wasm.dll`, `horizon_simd.dll`,
  `mod_api.dll`, `mod_points.dll`, `mod_vocab.dll`), `std-*.dll` тулчейна, `libgcc_s_seh-1.dll`,
  `libwinpthread-1.dll` и `overload_core.dll`;
- пишет `engine\native-mods.json` с SHA-256 и строкой сборки
  `0342a42bd8279d6d5ba4b06ef6f3271b797f5667 overload_core 0.1.0 1.99.1`;
- копирует манифест и исходники мода в `engine\horizon-native-mods\overload_core\`.

Затем запускается `horizon-server.exe --dir . run`. В консоли сервера должны появиться строки:

```
[overload_core] config/overload_core/config.toml was not found; default config created
[overload_core] SQLite storage: ...\test-server\horizon-mod-data\overload_core\overload_core.db
```

Horizon сам добавляет к строке консоли префикс `[mod_id] `, поэтому мод больше не дублирует его.
При следующих запусках — `config/overload_core/config.toml loaded`. Остановка — `Ctrl+C` в консоли
(или `test-server\horizon\horizon-server.exe --dir test-server stop` для фонового режима).

### Доступ из локальной сети (LAN)

С `bind = ""` движок пишет в лог `[lan] listening on IPv6 and IPv4, port 25565` и принимает подключения
на всех интерфейсах (dual-stack `[::]:25565`, IPv4-подключения тоже обслуживаются). С другого устройства
в той же сети подключайтесь по IPv4 этого компьютера: **`127.0.0.1:25565`** (адрес может смениться
после перезагрузки роутера — проверьте `ipconfig` / `Get-NetIPAddress -AddressFamily IPv4`).

Windows Firewall по умолчанию порт `25565` не открывает (правила для него нет). Один раз выполните в
PowerShell **от имени администратора** — правило открывает только TCP, только для частного профиля и
только для локальной подсети:

```powershell
New-NetFirewallRule -DisplayName "OverloadCore Horizon Server (TCP 25565)" `
    -Direction Inbound -Action Allow -Protocol TCP -LocalPort 25565 `
    -Profile Private -RemoteAddress LocalSubnet
```

UDP для Java-клиента не нужен (сервер общается по TCP), открывать его не требуется. Удалить правило:

```powershell
Remove-NetFirewallRule -DisplayName "OverloadCore Horizon Server (TCP 25565)"
```

`antibot` по умолчанию не блокирует loopback и приватные LAN-диапазоны (`127.0.0.0/8`, `10.0.0.0/8`,
`172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `::1`, `fc00::/7`, `fe80::/10`), поэтому ручные
тесты и подключения из LAN не приводят к случайной блокировке IP. Чтобы проверки действовали и на LAN,
уберите соответствующий диапазон из `antibot.whitelist`.

### Подключение клиентом 26.4.1

- Обычный клиент Minecraft Java Edition 26.4.1 (или Horizon-клиент из того же релиза): «Сетевая игра» →
  прямое подключение → `127.0.0.1` (с другого устройства) или `127.0.0.1` (с этого же компьютера),
  порт `25565`.
- Horizon-клиент из командной строки:

  ```powershell
  .\horizon-client.exe --resources <repo-root>\test-server\resources `
      --server 127.0.0.1:25565 --name Player --width 1280 --height 720
  ```

  Для управления из скриптов добавьте `--control` (и при необходимости `--control-socket <путь>`), затем
  `horizon-ctl.exe --socket <путь> status | chat "/register ..." | chat-log 5 | state`.

Первый вход: `/register <пароль> <пароль>` (6–64 символа). При повторном входе — `/login <пароль>`.
До входа игрок не может двигаться, писать в чат, вводить обычные команды и взаимодействовать с миром;
через 60 с его отключит таймаут. Смена пароля — `/changepass <старый> <новый>`.

### Что проверено вживую

Клиент Horizon 26.4.1 подключался к локальному серверу через мод (включая подключение по LAN-адресу
`127.0.0.1:25565`):

- регистрация (несовпадение паролей, короткий пароль, успешная регистрация), смена пароля,
  повторный вход с новым паролем после переподключения;
- блокировка движения/чата/команд до входа (позиция не меняется, чат и `/help` отклоняются);
- таймаут входа (одно отключение через ~61 с, одна строка лога и одна запись `auth_timeout` в аудите);
- перебор пароля: 5 неверных `/login` → `auth_login_failed` с `attempts=1..5` и `locked=true` на пятой,
  попытки во время блокировки → `auth_login_locked`; после истечения `lockout_secs` верный пароль
  снова пускает (`auth_login`);
- лимиты чата (4 сообщения / 5 с) и команд (8 / 5 с) с сообщениями игроку и записями в аудите;
- клики: одиночный `interact` при лимите 3/с проходит без отказа (один клик = один токен); 24 правых
  клика за ~1 с, 18 левых кликов за 0.7 с и 15 кликов по слотам инвентаря за 0.57 с дают
  `click_rate_limited`; блок при этом не ломается, экран остаётся `playing`;
- пакеты: при `max_packets_per_second = 15` idle-клиент получает `packet_rate_limited` (не чаще раза в
  секунду); при дефолтных 400 отказа пакетов в обычной игре нет;
- `antibot`: отказ `too_many_sessions` при втором одновременном входе с IP, затем блокировка IP за флуд
  подключениями с автокиком всех сессий и событиями `connection_blocked`/`sessions_kicked` в аудите;
  с белым списком по умолчанию 32 TCP-подключения с `127.0.0.1` не привели к блокировке;
- сервер слушает все интерфейсы (`bind = ""`, в логе `[lan] listening on IPv6 and IPv4, port 25565`);
- `cargo check`, `cargo horizon-mod build` и `cargo build --release` завершаются успешно; в логах
  консоли ровно один префикс `[overload_core]`;
- таблицы `auth_users` (Argon2id-хеш, 97 символов) и `audit_log` в SQLite;
- `perms`: bootstrap-админ `PosTester` из `[perms] bootstrap_admins`; группы `admin` и `vip` (weight 50,
  префикс `[VIP]`), wildcard `overload.vip.*`, отрицательная `-overload.essentials.home`, пользовательская
  `overload.vip.special=false`; `/perm check` для wildcard `*` и `overload.*` работает без кавычек;
- `economy`: `/eco give 100.50`, `/pay 10.25`, `/eco set 100`, отказы при уходе в минус и
  отрицательной сумме, `/baltop`; в `eco_accounts` целые центы (`11075`, `10000`), в `eco_transactions`
  записаны `deposit`/`transfer`/`set`;
- защита команд: обычный игрок `NoPerms` получил отказ на `/perm` и `/eco` (`overload.perm.admin`,
  `overload.economy.admin`), но смог посмотреть `/bal`;
- `essentials`: `/setspawn` → уход на 7.7 блока → `/spawn` вернул ровно в `(88.0, 138.0, -44.0)` с тем
  же обзором; `/sethome base` → `/home base` → `/homes`; `/setwarp market` → `/warp market` → `/warps`;
  `/tpa NoPerms` → `/tpaccept` телепортировал `PosTester` к `NoPerms`; `/msg` доставил ЛС в обе стороны;
  `NoPerms` (группа `vip`, префикс `[VIP]`) в чате отображается как `<NoPerms> [VIP] hello vip`;
  `/setwarp hacked` от `NoPerms` отклонён (`overload.essentials.warp.admin`), 4-й дом упёрся в
  `max_homes = 3`, повторный `/spawn` без права обхода получил кулдаун, а админ с `*` телепортировался
  повторно без задержки;
- `protect`: два игрока поставили и сломали блоки на площадке — `PosTester` поставил камень в
  `(127, 151, -31)`, `NoPerms` — дубовые доски в `(132, 151, -30)`, `NoPerms` сломал камень в
  `(130, 150, -31)`, `PosTester` — в `(128, 150, -30)`; все 4 события записались в `co_logs`
  (`old_data`/`new_data` с точными состояниями блоков); `/co lookup u:PosTester t:10m r:10` и
  `u:NoPerms` показали эти записи; `/co i` + клик по блоку вывел последние записи в чат;
  `/co rollback u:PosTester t:10m r:10` вернул 5 блоков (поставленные блоки стали воздухом,
  сломанный камень вернулся, `rolled_back = 1`), `/co rollback u:NoPerms ...` — ещё 4 блока
  (доски стали воздухом, два сломанных блока вернулись);
  `/co restore` для обоих игроков вернул мир к состоянию до отката и сбросил `rolled_back = 0`;
  `NoPerms` получил отказ на `/co i` и `/co rollback` (`overload.protect.inspect` / `.rollback`);
  перемещение стакана камня в сундук и обратно записалось как `container_add` и `container_take`;
- `display`: в клиенте видны Tab-плашка (`OVERLOAD`, `Онлайн: 2 | TPS: 20.0`,
  `Баланс: 100.00 | Пинг: 0ms`) и имена `[VIP] NoPerms` / `PosTester`; sidebar показывает игрока,
  группу с префиксом `[VIP]`, баланс, онлайн, мир и координаты; `/sb` выключает и включает панель,
  алиасы `/sidebar` и `/scoreboard` работают; чат от `NoPerms` отображается как
  `[VIP] NoPerms: click (92, 143, -41, overworld) 0.00 Diamond x3 RED BOLD` (с цветами и
  bold-кодами); `/tab reload` без рестарта применил новые заголовки `RELOADED TAB`,
  `RELOADED` и строки sidebar, а `NoPerms` на `/display reload` получил отказ
  (`overload.display.admin`);
- `display` (полировка 6.5): в клиенте проверены посимвольные градиенты
  `<g:#FFB300:#FF6D00>&lOVERLOAD</g>` в заголовке Tab и sidebar (тёплый янтарь слева направо),
  «воздух» пустыми строками, разделитель и спокойные метрики; 7 компактных строк sidebar без
  жирного; новые метки чата от `NoPerms` с алмазом в руке:
  `[VIP] NoPerms › click [⌖ 92, 143, -41] [$20.14] [Diamond x3] RED`; `/tab reload` без рестарта
  применил градиентный заголовок `RELOAD` (`#00C853 → #00B0FF`); после `/login` дерево команд
  пересылается, `/pay`, `/msg`, `/tpa`, `/co lookup u:PosTester t:2d r:200` работают с новыми
  usage-строками, а `player_commands_sent`/`tab_complete` фильтруют и дополняют команды по правам;
- `economy` (валюта): при дефолтных `[economy]` (`currency_symbol = "$"`, `symbol_position = "prefix"`)
  `/bal` показал `$100.00`, `/eco give NoPerms 12.34` — `$12.34`, `/pay NoPerms 1.25` —
  `$1.25`/`$98.75`, `/baltop` — `$110.75`, `$98.75`, `$13.59`; sidebar и `%balance%` показывают
  `$98.75`, а `[bal]` в чате — `$13.59`;
- `ai_api` (временно включённый на `127.0.0.1:8787` с двумя тестовыми токенами): без токена — `401`;
  токен `read+investigate` получил `200` на `/schema`, `/status`, `/players/PosTester`, `/config`
  (оба токена в ответе замаскированы как `***`), `/logs/protect`, `/logs/economy`, `/investigate`
  (профиль + 5 `co_logs` + 4 `eco_transactions` + `timeline`), но `403` на `PATCH /config` и
  `POST /tools/eco_give`; полный токен `PATCH /config {"essentials":{"max_homes":5}}` получил `200`,
  `max_homes = 5` появился в `GET /config` и `config.toml`, токены сохранились; `POST /tools/eco_give`
  (`NoPerms`, `7.77`) вернул `balance_cents = 2136` / `$21.36` и изменил `eco_accounts` в SQLite;
  также проверены `player_message`, `perm_set_node`, `protect_rollback`/`protect_restore` (7 записей);
  MCP-мост по `stdio` прошёл `initialize`, `tools/list` (8 инструментов) и `tools/call` для `status`,
  `player_info`, `get_config`, `lookup_economy`, `investigate_player`, `call_tool(eco_take/display_reload)`.

## Git и GitHub

Ветка `main` уже содержит историю коммитов по этапам. Чтобы опубликовать репозиторий:

```powershell
cd <repo-root>
git status                                  # рабочее дерево должно быть чистым
git remote add origin https://github.com/<USER>/<REPO>.git
git push -u origin main
```

Если remote уже настроен — замените URL: `git remote set-url origin <URL>`. Для SSH используйте
`git@github.com:<USER>/<REPO>.git`.
