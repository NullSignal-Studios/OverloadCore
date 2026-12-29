# OverloadCore v1.3.0

> Русская версия: [README.ru.md](README.ru.md)

Модульное нативное ядро для **Horizon Server 26.4.1** (Minecraft Java Edition 26.4.1): авторизация,
права, экономика, базовая игровая механика, защита от гриферства и читов, интерфейс, магазин,
аукцион, 2D-карта с веб-интерфейсом, фильтр/перевод чата, локальный Control Plane для ИИ-агентов и
антибот/антиспам. Один `.hmod`-пакет, один процесс, общая SQLite-база.

## Стек

- **Horizon Server 26.4.1** — pinned SDK commit `0342a42bd8279d6d5ba4b06ef6f3271b797f5667`,
  `horizon-mixins 4b21053b491513f3991272cca1898e39889de06c`.
- **Rust 1.99.1** (`x86_64-pc-windows-gnu`, GNU-тулчейн + `gcc` из w64devkit), `cargo-horizon-mod`.
- **SQLite** (bundled `rusqlite`) — пользователи, права, экономика, дома/варпы, блок-лог, аукцион,
  `chat_lang`, тайлы карты; транзакции `BEGIN IMMEDIATE`.
- **Argon2id** (`argon2`) — хеширование паролей.
- **std-only HTTP** — `ai_api` (loopback Control Plane) и встроенная read-only веб-карта; без
  веб-фреймворков и внешних JS/CSS/CDN.
- **Python 3 stdlib** — опциональный MCP stdio-мост `tools/overload-mcp/overload_mcp.py`.

## Модули (20)

Ядро содержит 15 модулей: 14 базовых модулей и `map` со встроенной веб-картой. У каждого модуля
явный флаг `enabled` в `config.toml`; выключенный модуль не запускает фоновые потоки и не создаёт
свои ленивые файлы/таблицы.

| Модуль | Назначение | Ключевые команды |
| --- | --- | --- |
| `auth` | Регистрация/вход/смена пароля, Argon2id, таймаут входа, блокировка перебора | `/register`, `/login`, `/changepass` |
| `admin` | Роли (owner/admin/mod), явный break-glass (только owner), audit-лог с маскированием секретов | `/admin ...` |
| `resourcepack` | Конфигурируемые метаданные ресурс-пака (URL, версия, SHA-1, required), безопасная валидация/расчёт SHA-1, fallback | `/rp status`, `/rp reload` |
| `perms` | Группы, веса, наследование, wildcard/negative-ноды, префиксы, кэш проверок | `/perm ...` |
| `economy` | Целые центы, атомарные переводы, форматирование валюты, опциональный progressive wealth tax | `/bal`, `/pay`, `/eco`, `/baltop` |
| `essentials` | Спавн, дома, варпы, `/tpa`, личные сообщения, авто-маркеры карты | `/spawn`, `/home`, `/warp`, `/tpa`, `/msg` |
| `protect` | Асинхронный блок-лог (`co_logs`), поиск, инспектор, откат/восстановление | `/co i`, `/co lookup`, `/co rollback`, `/co restore` |
| `display` | Tab, sidebar, интерактивный чат, градиенты, метки, фильтр дерева команд и tab-complete | `/sb`, `/tab reload`, `/display reload` |
| `menus` | Нативные сундучные GUI-меню и хаб `/menu` | `/menu`, `/hub` |
| `shop` | Серверный магазин `/shop` с категориями, GUI сделки и craft-guard | `/shop`, `/shop reload` |
| `auction` | Аукцион игроков `/ah`: лоты, комиссия, истечение, возврат предметов | `/ah`, `/ah sell`, `/ah cancel` |
| `map` | 2D-тайлы 16×16 только из загруженных чанков, грязная очередь, API оверлеев, `/map` | `/map`, `/map layers`, `/map hide/show`, `/map render` |
| `chat_filter` | Нормализация и маскировка/блокировка/аудит нецензурной лексики | — |
| `chat_translate` | Опциональный переводчик (`none`/`mock`/`libretranslate`/`http`) и `/lang` | `/lang [code]` |
| `ai_api` | Локальный loopback HTTP Control Plane (`/api/v1/*`, bearer scopes) | — (HTTP) |
| `antibot` | Лимиты подключений/сессий с IP, временная блокировка флуда, whitelist | — |
| `antigrief` | Rate-limit чата, команд, пакетов и кликов | — |

Подробности по правам и командам — в [docs/COMMANDS_AND_PERMS.md](docs/COMMANDS_AND_PERMS.md).

## Быстрый старт

### 1. Сборка

```bash
cd plugin/overload_core
cargo check
cargo test --lib
cargo horizon-mod build      # .hmod + native DLL в target/horizon-mod/
cargo build --release
```

Для Windows-сборки используется GNU-тулчейн Rust 1.99.1 и `gcc` из w64devkit; `cargo-horizon-mod`
сам скачивает pinned SDK 26.4.1 в `.horizon/sdk/`. SHA-256 `target/horizon-mod/native/<commit>/overload_core.dll`
должен совпадать с `test-server/engine/overload_core.dll` после `prepare-engine.ps1`.

### 2. Локальный сервер

```powershell
# один раз: положить horizon-server.exe в test-server/horizon/ и подготовить ресурсы
horizon-prepare --prepare --server-jar <path-to-server.jar> --output test-server/resources
# сборка мода и запуск
cd plugin/overload_core; cargo horizon-mod build
cd ../../test-server; .\start.bat
```

`test-server/prepare-engine.ps1` собирает `test-server/engine/` из native-DLL и SDK-слайсов;
`start.bat`/`start.sh` запускают Horizon Server 26.4.1 на порту `25565`.

### 3. Первый запуск и администратор

При первом старте лениво создаются:

- `config/overload_core/config.toml` — основной конфиг (все модули с явными `enabled`);
- `config/overload_core/shop.toml` — каталог магазина (только при `shop.enabled = true`);
- `horizon-mod-data/overload_core/overload_core.db` — SQLite (базовые таблицы создаются при
  открытии; `map_tiles`/`map_hidden` — лениво только при `map.enabled = true`).

1. Подключитесь клиентом, выполните `/register <пароль> <пароль>`, затем `/login <пароль>`.
2. Пропишите свой ник в `[perms] bootstrap_admins = ["YourNick"]` и перезапустите сервер (или
   используйте консоль сервера, где проверки прав считаются разрешёнными).
3. Выдайте группу `admin` через `/perm user YourNick setgroup admin` и уберите себя из
   `bootstrap_admins`.
4. Настройте `map.web.bind`, порты и остальные параметры по [docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md).

## Сетевая модель

| Порт / адрес | Назначение | Доступ по умолчанию | Аутентификация |
| --- | --- | --- | --- |
| `25565` (bind в `server.toml`) | Minecraft Java/Bedrock-совместимый вход | `bind = ""` (loopback + LAN) в `test-server/server.toml` | `/login` OverloadCore; `online_mode` по настройке сервера |
| `127.0.0.1:8787` | `ai_api` Control Plane (`/api/v1/*`) | `ai_api.enabled = false`, `tokens = []` | Bearer-токены, scopes `read`, `investigate`, `config`, `actions` |
| `127.0.0.1:8088` | Встроенная read-only веб-карта (`map.web`) | `map.web.enabled = true`, `bind = "127.0.0.1:8088"` | Нет (только чтение, `GET`/`HEAD`) |

- `ai_api` отказывается стартовать на не-loopback адресе; без токена — `401`, без scope — `403`,
  значения токенов и `chat_translate.api_key` маскируются как `***` в `/config` и `/schema`.
- Веб-карта полностью независима от `ai_api`: на её порту нет `/api/v1/*` (`404`), конфига,
  экономики и логов; `POST/PATCH/PUT/DELETE` возвращают `405`. Чтобы открыть карту в LAN, явно
  задайте `map.web.bind = "0.0.0.0:8088"` (и при необходимости `public_url` / правило файрвола).
- Секреты, токены и `ops.json` не коммитятся; `.gitignore` исключает `config/`, БД, логи,
  `test-server/engine`, миры и `target/`.

## Конфигурация и шаблоны

Полное руководство — [docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md). Чистые release-шаблоны:

- [docs/templates/config.toml](docs/templates/config.toml) — дефолт всех 15 секций, `ai_api.enabled = false`,
  `tokens = []`, `chat_translate.enabled = false`, `api_key = ""`, `wealth_tax.enabled = false`,
  `map.web.bind = "127.0.0.1:8088"`, `public_url = ""`;
- [docs/templates/shop.toml](docs/templates/shop.toml) — встроенный каталог магазина (7 категорий,
  315 товаров, цены в целых центах, без персональных данных).

Стартовые данные чисты: создаются только группы `default` (weight 0, явные игровые ноды) и `admin`
(weight 1000, `*`), без аккаунтов, варпов, домов, маркеров и тестовых записей.

## SDK и дополнения

Публичный контракт для дополнений — `overload_core::sdk` (API version `1.0`, константа
`API_VERSION` и `OverloadAPI::api_version()`):

- оверлеи карты: `register_map_marker`/`remove_map_marker`, `register_map_region`/`remove_map_region`;
- экономика в целых центах: `get_balance`, `deposit`, `withdraw`, `transfer`, `set_balance`,
  `format_balance`, ошибки `EconomyError`;
- права: `has_permission`, `get_primary_group`, `get_prefix`;
- события: `subscribe`, `publish`, `CoreEvent`;
- сессии/статус: `auth_status`, `is_authenticated`, `session`.

Гайд и контракты — [docs/API_SDK.md](docs/API_SDK.md); минимальный шаблон аддона —
[docs/examples/addon_template.rs](docs/examples/addon_template.rs) (контракт `sdk` покрыт
unit-тестами `cargo test --lib`).

## Документация

- [docs/API_SDK.md](docs/API_SDK.md) — SDK, контракты, инварианты, `ai_api` и MCP;
- [docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md) — конфиг, ленивость, шаблоны, прод/тест;
- [docs/COMMANDS_AND_PERMS.md](docs/COMMANDS_AND_PERMS.md) — матрица команд и прав;
- [ROADMAP.md](ROADMAP.md) — развитие карты, `admin`, Unicode-глифов, кланов/стран;
- [CHANGELOG.md](CHANGELOG.md) — сводка изменений к `v1.3.0`;
- [AGENTS.md](AGENTS.md) и [LLMS.md](LLMS.md) — правила для агентов/контрибьюторов;
- [tools/overload-mcp/README.md](tools/overload-mcp/README.md) — MCP stdio-мост.

## Known Limitations

- **Карта — только загруженные чанки.** В Horizon 26.4.1 нет безопасного чтения незагруженных
  чанков без форсирования; рендерятся только чанки вокруг игроков и изменённые блоки. Выгруженные
  грязные чанки пропускаются до следующей загрузки; спиральный «допрогрев» — в ROADMAP.
- **Рендер в серверном тике.** Проход не чаще `render_interval_ms` и не более `max_chunks_per_tick`
  чанков за проход (без отдельного потока), чтобы не ронять TPS. Поддерживается только
  `tile_storage = "sqlite"`.
- **Оверлеи в памяти.** Маркеры/регионы (`MapMarker`, `MapRegion`) не персистентны: модуль-владелец
  должен регистрировать их при `on_enable` и удалять при `on_disable`. Автомаркеры `spawn`/варпов
  принадлежат `map`/`essentials`.
- **Веб-карта без аутентификации.** Read-only, но по умолчанию слушает `127.0.0.1:8088`; при
  публикации в LAN (`0.0.0.0:8088`) ограничивайте доступ файрволом/обратным прокси. Внешних
  библиотек и CDN нет — UI работает офлайн.
- **`ai_api` только loopback.** Не-loopback `bind` отклоняется; MCP-мост требует токен и запущенный
  `ai_api`. Для удалённого доступа используйте SSH-туннель, а не открытие порта.
- **Экономика/блок-лог в одной SQLite.** Атомарность в пределах одного процесса сервера
  (`BEGIN IMMEDIATE`); нет распределённых транзакций и синхронизации между серверами.
- **Защита и антибот — эвристические лимиты.** Нет полноценного античита/проверки движения;
  whitelist антибота по умолчанию включает приватные LAN-диапазоны (уберите их для прода, если
  LAN недоверенная).
- **Локализация.** Пользовательские сообщения по умолчанию на русском; шаблоны сообщений меняются
  в `config.toml`, но не все внутриигровые подсказки вынесены в конфиг.
- **Переводчик чата** требует внешнего HTTP-провайдера (`libretranslate`/`http`) и по умолчанию
  выключен; без провайдера сообщения доставляются как есть.
- **Совместимость.** Контракт собран против точного SDK Horizon 26.4.1; обновление Horizon требует
  пересборки против нового pinned SDK. Публичный SDK OverloadCore следует semver-правилам из
  `docs/API_SDK.md`.

## Лицензия

MIT — см. [LICENSE](LICENSE). Сообщения об уязвимостях — через приватные GitHub Security Advisories,
см. [SECURITY.md](SECURITY.md).
