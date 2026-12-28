# Changelog

Все заметные изменения OverloadCore. Формат основан на Keep a Changelog; версии — SemVer.
Публичный контракт SDK описан в [docs/API_SDK.md](docs/API_SDK.md).

## [1.0.1] — 2026-12-28

Patch release: двуязычная локализация, проверка обновлений и безопасное обновление одной командой.

### Added

- **Локализация EN/RU**: `locale = "en"` в `OverloadConfig`, персональный `/locale` (alias `/language`)
  с сохранением в `player_locale`, каталоги `locales/en.toml` и `locales/ru.toml`, fallback-цепочка
  `player_lang -> config.locale -> "en" -> key`, плейсхолдеры `{...}` и градиенты сохраняются.
  `OverloadAPI::player_locale/set_player_locale/effective_locale/available_locales`.
- **Update checker** (`[updates]`): асинхронная проверка GitHub Releases (`/releases/latest`), таймаут и кэш,
  уведомление в консоль при старте/проверке, уведомление админов с `overload.admin.update` при входе,
  поле `update_available` в `/api/v1/status` и `/api/v1/schema`.
- **`/overload update`**: `check` (принудительная проверка + сводка changelog), `apply` (скачивание
  артефакта, проверка SHA-256 по файлу хэша релиза, бэкап в `backups/pre-update-<ver>/`, staging
  `.pending`, helper `update.sh`/`update.ps1`, защита от даунгрейда и от применения без хэша).
- `README.ru.md` + ссылка в `README.md`.

### Changed

- Версия пакета: `1.0.0` → `1.0.1` (`Cargo.toml`, `Cargo.lock`, `horizon-mod.toml`).

## [1.0.0] — 2026-12-28

Первый стабильный релиз для **Horizon Server 26.4.1** (Minecraft Java 26.4.1), Rust 1.99.1, SQLite.

### Added

- **Публичный SDK-слой `overload_core::sdk`**: `API_VERSION = "1.0"`, `OverloadAPI::api_version()`,
  экспорт `MapMarker`, `MapRegion`, `CoreEvent`, `EconomyError`, `AuthStatus`, `PlayerSession`,
  `OverloadModule`, `OverloadConfig`, хелперов текста; `subscribe()` для событий; `sdk.api_version`
  в `GET /api/v1/schema`. Шаблон аддона `docs/examples/addon_template.rs`; контракт покрыт
  unit-тестами `sdk::tests` (`cargo test --lib`).
- **Документация**: `docs/API_SDK.md` (матрица всех модулей со статусами `[stable]`/`[read-only]`/
  `[planned v1.x]`, контракты и инварианты), `docs/CONFIG_GUIDE.md`, `docs/COMMANDS_AND_PERMS.md`,
  `ROADMAP.md`, `CHANGELOG.md`, `LLMS.md`, чистые шаблоны `docs/templates/config.toml` и
  `docs/templates/shop.toml`.
- **Карта**: 2D-тайлы 16×16 из загруженных чанков, SQLite `map_tiles`/`map_hidden`, грязная очередь
  (`block_changed_by` + переходы игроков по чанкам), `OverloadAPI::register/remove_map_marker/region`,
  автопубликация `spawn`/варпов, `/map` (`layers`, `hide`/`show`, `render`), read-эндпоинты
  `ai_api` (`/api/v1/map/meta|overlays|tile`).
- **Встроенная read-only веб-карта `map.web`**: отдельный поток `overload-map-web` на
  `std::net::TcpListener`, офлайн canvas-UI (тёмная янтарь-графит тема, мышь/touch, зум, слои,
  регионы, маркеры, игроки, координаты, автообновление с кэшем по `version`), эндпоинты `/`,
  `/api/meta`, `/api/overlays`, `/api/tiles`; изоляция от `ai_api`; настраиваемые `bind` (по
  умолчанию `127.0.0.1:8088`), `public_url`, `refresh_seconds`.
- **`ai_api`**: loopback Control Plane (`127.0.0.1:8787`), bearer-токены и скоупы
  `read`/`investigate`/`config`/`actions`, маскировка секретов, hot-reload `PATCH /config`,
  read-only лоты аукциона, MCP stdio-мост `tools/overload-mcp/overload_mcp.py`.
- **Экономика**: целые центы `i64`, атомарные `deposit`/`withdraw`/`transfer`/`set_balance`
  (`BEGIN IMMEDIATE`), форматирование валюты, `/bal`, `/pay`, `/eco`, `/baltop`, опциональный
  progressive wealth tax (`enabled = false` по умолчанию).
- **Прочее**: 15 модулей (`auth`, `perms`, `economy`, `essentials`, `protect`, `display`, `menus`,
  `shop`, `auction`, `map`, `chat_filter`, `chat_translate`, `ai_api`, `antibot`, `antigrief`),
  ленивые конфиги (`shop.toml`, `map.web`, таблицы карты), `ops.json` не требуется.

### Changed

- Версия пакета и `horizon-mod.toml`: `0.1.0` → `1.0.0`; MCP-мост `1.0.0`.
- Дефолт `map.web.bind`: `0.0.0.0:8088` → `127.0.0.1:8088` (LAN открывается только явно).
- Публичная часть `OverloadAPI` очищена: `storage`/`init_storage`/`events`/`sessions`/`checks`/
  `permissions`/`logger`, `configure_currency`, `account_balances` и `auction_*` стали `pub(crate)`;
  `PlayerSession::address` скрыт из публичного контракта.

### Security

- `ai_api` слушает только loopback; не-loopback `bind` отклоняется; без токена — `401`, без
  скоупа — `403`; токены и `chat_translate.api_key` маскируются как `***`.
- Веб-карта строго read-only (`GET`/`HEAD`; остальные методы — `405`), `/api/v1/*` на её порту —
  `404`, доступа к конфигу/экономике/логам нет; HTML отдаётся с CSP, `no-store`, `nosniff`.
- Пароли — только Argon2id-хэши; в публичных типах SDK и логах нет паролей/хэшей, IP-адреса
  сессии скрыты, адреса в событиях помечены как чувствительные.
- `chat_filter` (нормализация, `mask`/`block`/`log_only`, обход по праву); защита от утечек
  секретов в `ai_api` и `chat_translate`.
- `.gitignore` исключает конфиги, БД, логи, `ops.json`, `target/`, `.horizon/` и локальный рантайм
  `test-server/`.

### Sprint summary (1–9)

- **Sprint 1.** Каркас нативного мода, конфиг `config.toml`, SQLite-хранилище, `auth` (регистрация/
  вход/Argon2id), `antibot` (лимиты подключений и сессий), `antigrief` (rate-limit чата/команд/
  пакетов/кликов), базовые события и аудит.
- **Sprint 2.** `perms` (группы, веса, наследование, wildcard/negative, bootstrap-админы, кэш),
  `economy` (целые центы, атомарные операции, `eco_accounts`/`eco_transactions`).
- **Sprint 3.** `essentials`: спавн, дома, варпы, `/tpa`, личные сообщения, префиксы.
- **Sprint 4.** `protect`: асинхронный writer `co_logs`, `/co lookup`, инспектор, откат/восстановление.
- **Sprint 5.** `display`: Tab, sidebar, интерактивный чат, плейсхолдеры, `/tab`/`/display reload`.
- **Sprint 6.** Градиенты `<g:#...>`, метки `[pos]`/`[bal]`/`[item]`, синхронизация дерева команд и
  `tab_complete`, настраиваемое форматирование валюты.
- **Sprint 7 (и 7.5).** `menus` (GUI-хаб), `shop` (каталог `shop.toml`, GUI сделки, craft-guard,
  налог), `auction` (`/ah`, комиссия, истечение/возврат), `ai_api` (loopback, токены/скоупы,
  tools, аудит), `wealth_tax` (по умолчанию выключен).
- **Sprint 8.** Ленивые конфиги и `shop.toml`, `chat_filter`, `chat_translate` + `/lang` + кэш,
  маскировка секретов, аудит безопасности, 14 базовых модулей.
- **Sprint 9.** `map`: 2D-тайлы из загруженных чанков, грязная очередь, API оверлеев, автопубликация
  `spawn`/варпов, `/map`, read-эндпоинты `ai_api`; встроенная read-only веб-карта `map.web` с
  canvas-UI; release-подготовка v1.0.0 (SDK, шаблоны, документация).

## [Unreleased]

- См. [ROADMAP.md](ROADMAP.md): допрогрев чанков, hillshading, мобильный UI, модуль `admin`,
  Unicode-глифы `\uE000+`/negative spaces/HUD, кланы и страны.
