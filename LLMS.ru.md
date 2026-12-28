# LLMS.md — краткая карта знаний OverloadCore

Этот файл — компактный контекст для LLM/ИИ-агентов и новых контрибьюторов. Полные контракты —
в `docs/`, правила агентов — в `AGENTS.md`.

## Что такое OverloadCore

Модульное нативное ядро (`.hmod` + Rust `rlib`/`cdylib`) для **Horizon Server 26.4.1**
(Minecraft Java 26.4.1). Версия `1.0.0`, публичный SDK `overload_core::sdk`, `API_VERSION = "1.0"`.
Стек: Rust 1.99.1 (`x86_64-pc-windows-gnu`), pinned SDK Horizon, SQLite (`rusqlite` bundled),
Argon2id, std-only HTTP (`ai_api`, `map.web`), Python stdlib MCP-мост.

## Факты, которые нельзя путать

- В реестре **18 модулей**: `auth`, `perms`, `economy`, `essentials`, `locale`, `protect`, `display`, `menus`,
  `shop`, `auction`, `map`, `chat_filter`, `chat_translate`, `ai_api`, `antibot`, `antigrief`, `updates`, `pregen`
  (16 базовых + `map` + `locale` + `updates` + `pregen`). Не добавляйте выдуманные модули; `core` — не модуль, а ядро/SDK.
- Один `impl Hooks` — в `plugin/overload_core/src/lib.rs`; он маршрутизирует хуки Horizon в
  `src/core/` и `src/modules/`.
- Публичный контракт для аддонов — **только** `overload_core::sdk` (`src/sdk.rs`). Внутренности
  `src/api/` (`Database`, `StorageError`, `EventBus`, `OverloadRuntime`, `ModuleRegistry`,
  `SessionRegistry`, `ProtectionChecks`, `storage()`, `auction_*`, `configure_currency`) имеют
  видимость `pub(crate)` и не входят в SDK.
- `PlayerSession::address` скрыт; `CoreEvent`-адреса — чувствительные данные ядра, их нельзя
  логировать/публиковать. Пароли/хэши, `ai_api.tokens`, `chat_translate.api_key` не утекают в
  ответы/логи (в `ai_api` маскируются `***`).
- Деньги — только **целые центы `i64`**; мутации — через `OverloadAPI::{deposit,withdraw,transfer,
  set_balance}` (внутри SQLite `BEGIN IMMEDIATE` + `eco_transactions`). Дробные суммы запрещены.
- `ai_api` — только loopback (`127.0.0.1:8787`), по умолчанию выключен (`enabled = false`,
  `tokens = []`). Не-loopback `bind` отклоняется. Скоупы: `read`, `investigate`, `config`, `actions`.
- `map.web` — отдельный read-only HTTP-сервер (`GET`/`HEAD`; `/api/v1/*` → `404`, мутации → `405`),
  по умолчанию `map.web.bind = "127.0.0.1:8088"`, не стартует при `map.enabled = false`. LAN —
  только явным `bind = "0.0.0.0:8088"`.
- `chat_translate.enabled = false`, `api_key = ""`; `economy.wealth_tax.enabled = false`;
  `perms.bootstrap_admins = []`; `ops.json` не требуется. `default`/`admin` — единственные
  сидируемые группы (`admin` = `*`).
- Ленивость: `config.toml` создаётся при первом старте; `shop.toml` — только при `shop.enabled`;
  `map_tiles`/`map_hidden` — только при `map.enabled`; выключенные модули не запускают потоки.

## Сборка и проверки

```bash
cd plugin/overload_core
cargo check
cargo test --lib
cargo horizon-mod build
cargo build --release
```

- Windows env: `PATH` содержит `cargo-horizon-mod`, w64devkit `bin` и `.cargo/bin`;
  `RUSTUP_TOOLCHAIN=1.99.1-x86_64-pc-windows-gnu`.
- `test-server/prepare-engine.ps1` копирует native DLL и SDK-слайсы в `test-server/engine/`;
  SHA-256 `target/horizon-mod/native/<commit>/overload_core.dll` должен совпадать с
  `test-server/engine/overload_core.dll`.
- Перед `prepare-engine.ps1` остановить `horizon-server`/`horizon-engine` (DLL занят).

## Структура

| Путь | Содержимое |
| --- | --- |
| `plugin/overload_core/src/lib.rs` | единственный `impl Hooks`, регистрация модулей/команд/хуков |
| `src/sdk.rs` | публичный SDK-фасад (`overload_core::sdk`) |
| `src/api/` | `OverloadAPI` и внутренние сервисы (`sessions`, `permissions`, `checks`, `storage`, `text`, `map`) |
| `src/core/` | `config.rs`, `module.rs` (`OverloadModule`), `runtime.rs`, `event_bus.rs` |
| `src/modules/<name>/` | 15 модулей; `map/web.rs` + `map/web_index.html` — веб-карта |
| `docs/examples/addon_template.rs` | шаблон аддона (команда + хук + оверлей карты), копируется в `src/modules/` |
| `docs/` | `API_SDK.md`, `CONFIG_GUIDE.md`, `COMMANDS_AND_PERMS.md`, `templates/` |
| `tools/overload-mcp/` | Python MCP stdio-мост к `ai_api` |
| `test-server/` | локальный раннер Horizon 26.4.1; рантайм (конфиг, БД, логи, engine) не коммитится |

## Документы

- `docs/API_SDK.md` — матрица модулей (`[stable]`/`[read-only]`/`[planned v1.x]`), контракты
  событий/оверлеев/экономики/прав, инварианты, `ai_api` и MCP, гайд по аддонам.
- `docs/CONFIG_GUIDE.md` — ленивая генерация, дефолты всех секций, прод/тест-настройки.
- `docs/COMMANDS_AND_PERMS.md` — полная матрица команд/прав и HTTP-скоупов.
- `README.md` — стек, модули, быстрый старт, сетевая модель, Known Limitations.
- `ROADMAP.md` — карта (допрогрев, hillshading, мобильный UI), `admin`, Unicode-глифы
  (`\uE000+`, negative spaces, HUD), кланы/страны.
- `CHANGELOG.md` — сводка спринтов 1–9 и `v1.0.0`.
- `AGENTS.md` — рабочие правила для агентов; `tools/overload-mcp/README.md` — настройка MCP.

## Гигиена и безопасность

- Никогда не коммитить: `test-server/config/`, `test-server/horizon-mod-data/`, `test-server/engine/`,
  `test-server/horizon/`, `test-server/resources/`, миры, `*.db*`, `*.log`, `ops.json`, `target/`,
  `.horizon/`, временные токены, реальные IP/пути/личные данные.
- Временные тестовые токены/конфиги/`ops.json` удалять перед коммитом; проверять `git grep` по
  секретам и `git status`.
- Не добавлять тяжёлые зависимости и фоновые потоки в выключенных модулях; веб-карта и `ai_api`
  не должны пересекаться по маршрутам и доступу.
- `map` рендерит только загруженные чанки (`chunk.loaded`), без форсированной загрузки; бюджет —
  `max_chunks_per_tick` за проход в `on_tick`.
