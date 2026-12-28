# OverloadCore — заметки для агентов

## Что это
Модульный серверный мод для Horizon Server 26.4.1 (Minecraft Java Edition 26.4.1), релиз `v1.0.0`.
Точка входа — нативный `.hmod`-пакет в `plugin/overload_core/`. В реестре 15 модулей (14 базовых +
`map` с веб-картой); публичный SDK — `overload_core::sdk` (`API_VERSION = "1.0"`).

## Правила работы
- Собирать только против **точного Horizon SDK 26.4.1**: commit `0342a42bd8279d6d5ba4b06ef6f3271b797f5667`,
  horizon-mixins `4b21053b491513f3991272cca1898e39889de06c`, toolchain Rust `1.99.1` (`x86_64-pc-windows-gnu`).
- Не выдумывать методы Horizon API. Сигнатуры хуков и типов проверять в SDK / `docs/modding`.
- Минимум зависимостей и тяжёлых вычислений в хуках. Криптография (Argon2) и SQLite — только в модуле `auth`
  и через `src/api`.
- После изменений в `plugin/overload_core/`: `cargo check` (или `cargo horizon-mod check`),
  `cargo test --lib` и `cargo horizon-mod build`; сборка `.hmod` должна быть чистой.
- Не коммитить `target/`, `.horizon/`, локальный серверный рантайм (`test-server/engine`, `test-server/horizon`,
  `test-server/resources`, `test-server/config`, `test-server/horizon-mod-data`, миры, кеши, логи), базы и логи.
  В `test-server/` отслеживаются только `server.toml`, `start.bat`, `start.sh`, `prepare-engine.ps1`, `eula.txt`.
- Конфиг мода — `config/overload_core/config.toml` (Horizon отдаёт моду только его папку `config/<mod id>/`;
  путь `config/config.toml` отклоняется с `ConfigFileError::NotOwned`). Данные — `horizon-mod-data/overload_core/`.
  `config.toml` генерируется компактно с явным `enabled` у каждого модуля; второстепенные файлы
  (например `config/overload_core/shop.toml`) создаются лениво только при включённом модуле и не
  перезаписываются, если уже существуют. Выключенные модули не запускают фоновые потоки (protect
  writer, ai_api HTTP, map web HTTP, shop catalog, chat-translate workers).
- Безопасные дефолты релиза: `ai_api.enabled = false`, `tokens = []`, `bind = "127.0.0.1:8787"`;
  `chat_translate.enabled = false`, `api_key = ""`; `economy.wealth_tax.enabled = false`;
  `map.web.bind = "127.0.0.1:8088"`, `public_url = ""`; `perms.bootstrap_admins = []`.
  Шаблоны — `docs/templates/config.toml` и `docs/templates/shop.toml`.
- Публичный контракт для аддонов — только `src/sdk.rs` (`overload_core::sdk`); внутренности
  `Database`/`StorageError`/`OverloadRuntime`/`EventBus`/`SessionRegistry` и `storage()`/`auction_*`
  остаются `pub(crate)`. Пароли/хэши, токены, `api_key` и IP-адреса (`PlayerSession::address`,
  адреса в `CoreEvent`) не должны попадать в публичные сообщения, оверлеи и логи.
- Перед коммитом: `git status` чистый (без `.db*`, `ops.json`, логов, `config/`, `engine/`,
  токенов и личных данных); после `prepare-engine.ps1` SHA-256 native DLL == engine DLL.
- При изменении API/конфига/команд обновлять `docs/API_SDK.md`, `docs/CONFIG_GUIDE.md`,
  `docs/COMMANDS_AND_PERMS.md`, `README.md`, `LLMS.md`, `ROADMAP.md`/`CHANGELOG.md` по смыслу.

## Структура
- `plugin/overload_core/src/lib.rs` — единственный `impl Hooks`; тонкая маршрутизация событий Horizon в ядро.
- `src/sdk.rs` — публичный SDK-фасад `overload_core::sdk` (`API_VERSION = "1.0"`, `OverloadAPI`,
  `MapMarker`, `MapRegion`, `CoreEvent`, `EconomyError`, `OverloadModule`, `OverloadConfig`, текст).
- `docs/examples/addon_template.rs` — шаблон аддона (проверка `api_version()`, команда с
  `has_permission`, подписка на `CoreEvent`, регистрация региона/маркера карты, экономика в центах);
  контракт `sdk` покрыт unit-тестами `sdk::tests`. `cargo horizon-mod build` не поддерживает
  Cargo-target `examples/`, поэтому шаблон лежит в `docs/examples/` и копируется в `src/modules/`.
- `src/core/` — конфиг `config/overload_core/config.toml`, реестр модулей (`OverloadModule`), внутренняя шина событий, рантайм.
- `src/api/` — внутренний фасад `OverloadAPI`: сессии игроков, статус авторизации, проверки антибота/антиспама,
  логгер, SQLite-хранилище (`storage`/`init_storage`/`events`/`sessions`/`checks`/`permissions`/`logger`
  и `auction_*` — `pub(crate)`, наружу только через `sdk`).
- `src/modules/auth/` — регистрация/вход/смена пароля, Argon2id, SQLite, блокировки до входа, таймаут 60 с.
- `src/modules/antibot/` — лимиты подключений и сессий с IP, временный блок/кик при флуде, белый список
  IP/CIDR (по умолчанию loopback и приватные сети LAN).
- `src/modules/antigrief/` — rate-limit чата/команд, защита от спама пакетами и кликами (один физический
  клик схлопывается дебаунсом 50 мс, отказы пишутся в аудит не чаще раза в секунду).
- `src/modules/perms/` — группы/ноды/wildcard/negative, кэш в `api/permissions.rs`; дефолтные группы
  `default` (базовые пользовательские ноды essentials) и `admin` (`*`); `bootstrap_admins` в конфиге.
- `src/modules/economy/` — целые центы, `BEGIN IMMEDIATE`-транзакции, команды `/bal /pay /eco /baltop`;
  секция `[economy]` (`currency_name`, `currency_symbol`, `symbol_position`) применяется в
  `OverloadAPI::format_balance`, которую используют команды, `display`, `shop` и `ai_api`.
  `[economy.wealth_tax]` (по умолчанию `enabled = false`): раз в `interval_minutes` выбирает
  старший превышенный порог `[[economy.wealth_tax.tiers]]`, списывает `percent` от баланса через
  `OverloadAPI::withdraw(reason="wealth_tax")` (все счета из `eco_account_balances`, кроме
  `exempt_permission`), пишет `audit_log` (`wealth_tax`) и лог.
- `src/modules/essentials/` — спавн, дома, варпы, `/tpa`/`/tpaccept`/`/tpdeny`, `/msg` (корни `msg`/`w`/`tell`
  заменяют vanilla через `replace_vanilla_commands`) и префиксы чата из `get_prefix`.
- `src/modules/protect/` — `co_logs`: хуки только кладут записи в `mpsc`-очередь, фоновый поток
  `overload-protect-writer` сбрасывает батчи (500 мс / 100 строк) одной `BEGIN IMMEDIATE`-транзакцией;
  команды `/co i|lookup|rollback|restore`, права `overload.protect.admin|inspect|lookup|rollback`.
  Контейнеры логируются разницей `container_listing` при open/close (в API нет actor-post-write хука вставки).
- `src/modules/display/` — Tab (`PlayerRef::tab_list` + `set_list_name`), sidebar (`set_sidebar`, `/sb`
  с алиасами, `/scoreboard` заменяет vanilla-корень), интерактивный чат (`Text`/`TextClick`/`TextHover`,
  broadcast + отмена `server_chat` ради точного формата), плейсхолдеры, посимвольные градиенты
  `<g:#RRGGBB:#RRGGBB>…</g>`, метки `[pos]`/`[bal]`/`[item]`, `/tab|display reload`,
  `player_commands_sent` (фильтр корней по правам/авторизации) и `tab_complete` (дома, варпы, игроки,
  группы, `u:`/`t:`/`r:`). Resync дерева команд после login/register и мутаций прав —
  `modules::resync_command_tree_for/all` (`player_resend_command_tree`).
- `src/modules/menus/` — нативные сундучные GUI (`host.open_menu`, `menu_set_items`,
  `menu_clicked`/`menu_closed`); движок не двигает предметы по клику, поэтому декоративные иконки
  защищены; `/menu` (алиас `/hub`), реестр `(uuid, window) -> MenuOwner`, хелперы иконок
  (`set_display`), rich-текста (`api::text::rich`) и планирования 36 слотов инвентаря.
- `src/modules/shop/` — `mod.rs` (корень категорий, категории с пагинацией 45/стр., окно сделки
  `TradeView`: центр-предмет с custom_name/lore, кнопки ±1/±16/±64, `Покупка ↔ Продажа`, `Продать всё`/
  `Купить максимум`, `Назад`, `Подтвердить`; обновление через `menu_set_items`; `tax_percent`,
  `api.withdraw/deposit` + `set_inventory_slot` в `host.transaction`; `eco_transactions`),
  `catalog.rs` (каталог в `config/overload_core/shop.toml`, `include_str!("default_shop.toml")` —
  7 категорий/315 товаров, миграция старых `[shop.categories]`), `craft_guard.rs` (анти-арбитраж
  по нативным `Host::recipes_of_type` + fallback-таблица, авто-снижение `sell_cents` при
  `auto_fix_arbitrage`), `/shop reload`.
- `src/modules/auction/` — `auction_listings` (целые центы, `item_data` JSON), `/ah` с пагинацией
  (45/стр.) и «Мои лоты», `/ah sell <price>`, `/ah cancel <id>`; атомарная покупка
  `Database::auction_buy` (`BEGIN IMMEDIATE`: status active, не свой лот, списание/начисление с
  налогом, `sold`, две `eco_transactions`), выдача предмета в `host.transaction`; истечение раз в
  5 с, возврат через `returned`, оффлайн-уведомление продавца (`seller_notified`).
- `src/modules/map/` — лёгкая 2D-карта: `map_tiles` (`dim,cx,cz,version,updated_at,colors,heights`)
  и `map_hidden` создаются лениво (`Database::ensure_map_tables`) только при `map.enabled=true`;
  рендер только загруженных чанков (`chunk.loaded`, `chunk.heightmap(WorldSurface)`, `block_state`,
  `BlockStates::{is_air,is_solid_render,map_color,map_color_rgba}`), грязная очередь из
  `block_changed_by` и новых чанков игроков, приоритет ненатуральным изменениям; `on_tick` раз в
  `render_interval_ms` до `max_chunks_per_tick`; `OverloadAPI::{register,remove}_map_marker/region` +
  `map_markers()/map_regions()`, автопубликация `spawn`/варпов (`sync_essential_overlays` вызывается
  из `essentials` после `/setspawn`/`/setwarp`/`/delwarp`), команды `/map [layers|hide|show|render]`
  (`overload.map.use|privacy|admin`), read-эндпоинты `/api/v1/map/{meta,overlays,tile}`.
  `src/modules/map/web.rs` — отдельный read-only HTTP-сервер веб-карты в потоке `overload-map-web`
  (`std::net::TcpListener`, соединения — короткими потоками с лимитом 32; `GET`/`HEAD` only, `405`
  на остальные методы, `/api/v1/*` → `404`, без токенов и доступа к `ai_api`/конфигу/экономике/логам).
  Стартует только при `map.enabled && map.web.enabled` (`[map.web]`: `enabled=true`,
  `bind="127.0.0.1:8088"`, `public_url=""`, `refresh_seconds=3`; LAN — только явным `0.0.0.0:8088`),
  останавливается в `map::on_disable`
  (server stop) и в начале `map::on_enable` (hot reload PATCH `config`). Эндпоинты: `GET /` —
  `include_str!("web_index.html")` (офлайн canvas-UI dark cyber/янтарь, мышь + touch pinch/pan, зум,
  центр на спавне, слои, регионы, маркеры, игроки, координаты, автообновление с кэшем по `version`),
  `GET /api/meta` (`dimensions`, `layers`, `tiles`, `refresh_seconds`, `revision`), `GET /api/overlays`
  (тот же `api_overlays_json`, что у `ai_api`, с учётом `show_players`/`hide_unauthenticated`/
  `/map hide`), `GET /api/tiles` (пакетно до 64×64 чанков через `Database::map_tiles_in_window`).
  `[map.web]` отражён в `/api/v1/schema` (`config.map.web`, `web_map`) и `/api/v1/config`; `/map`
  выводит кликабельный `public_url` или подсказку `http://<ip>:<port>`.
- `src/modules/chat_filter/` — настраиваемый фильтр чата (`[chat_filter]`: `mask`/`block`/`log_only`,
  `bypass_permission`, `blocked_words`, `mask_char`); нормализация (регистр, `ё→е`, leet-замены,
  схлопывание повторов, префиксное совпадение); `audit_log` `chat_filter` + лог; вызывается из
  `display::on_chat` до отправки и до перевода.
- `src/modules/chat_translate/` — опциональный переводчик (`[chat_translate]`, по умолчанию
  `enabled=false`, `provider="none"`); trait `Translator` (`NoneTranslator`, `MockTranslator`,
  plain-HTTP `HttpTranslator`), `/lang [code]` (`overload.chat.lang`, SQLite `chat_lang` + кэш
  `uuid -> lang`), fallback по `client_information_updated` (`ClientInfo.language`), защита меток
  `[pos]/[coords]/[bal]/[item]` через `{0}`, группировка по уникальным целевым языкам, кэш
  `(hash, target)` с TTL, фоновые потоки `overload-chat-translate`, доставка через `display::on_tick`;
  `api_key` маскируется в `ai_api`.
- `src/modules/ai_api/` — локальный loopback-only HTTP/1.1 Control Plane (`/api/v1/*`, bearer-токены
  и скоупы `read|investigate|config|actions`) в потоке `overload-ai-api`; запросы к `ServerHost`
  (status, PATCH конфига, tools) идут через очередь и исполняются в `on_tick`. `PATCH /config`
  валидирует JSON, сохраняет `config.toml` без изменения `ai_api.tokens` и делает reload модулей.
- `tools/overload-mcp/overload_mcp.py` — standalone Python MCP stdio-мост к `ai_api` (env
  `OVERLOAD_API_URL`, `OVERLOAD_API_TOKEN`), без внешних зависимостей.
- `test-server/` — локальный раннер Horizon Server 26.4.1 (`bind = ""`, порт 25565 для loopback и LAN).
- `docs/API_SDK.md`, `docs/CONFIG_GUIDE.md`, `docs/COMMANDS_AND_PERMS.md`, `docs/templates/`,
  `README.md`, `LLMS.md`, `ROADMAP.md`, `CHANGELOG.md` — релизная документация v1.0.0.
- Horizon сам добавляет `[mod_id] ` к `console_log`; `Logger` не должен добавлять префикс повторно.

## Сборка на Windows
Используется GNU-тулчейн Rust 1.99.1 и `gcc` из w64devkit; `cargo-horizon-mod` собирает `.hmod` в
`plugin/overload_core/target/horizon-mod/overload_core.hmod` (требуется engine-слайс SDK, он скачивается
инструментом автоматически). Быстрый старт, сетевая модель и Known Limitations — в `README.md`,
контракты SDK — в `docs/API_SDK.md`, краткая карта знаний для LLM — в `LLMS.md`.
