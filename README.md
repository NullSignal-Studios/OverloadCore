# OverloadCore

Модульный серверный нативный мод (`.hmod`) для **Horizon Server 26.4.1** (Minecraft Java Edition 26.4.1).
Ядро с реестром модулей и три модуля: `auth` (регистрация/вход), `antibot` (лимиты подключений) и
`antigrief` (антиспам чата, команд, пакетов и кликов).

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
  проверки антибота/антиспама (`ProtectionChecks`), логгер, SQLite-хранилище.
- Хранилище: `<инстанс>/horizon-mod-data/overload_core/overload_core.db` (SQLite, WAL; таблицы
  `auth_users`, `audit_log`, `meta`). Пароли хранятся только как Argon2id-хеши.

### `auth` — авторизация
- Команды: `/register <пароль> <пароль>` (алиас `/reg`), `/login <пароль>` (алиас `/l`),
  `/changepass <старый> <новый>` (алиас `/cp`). Пароль 6–64 символа, без пробелов.
- До входа игроку блокируются движение, чат, все команды кроме auth-команд и любые взаимодействия
  (клики, ломание/установка блоков, сундуки, сущности, выброс предметов и т. д.).
- Таймаут входа 60 с: неавторизованный игрок отключается; напоминание отправляется каждые 5 с.
- Защита от перебора: после 5 неудачных попыток за 300 с — блокировка на 60 с.
- Если модуль выключен (`auth.enabled = false`), игроки считаются авторизованными, сессии всё равно
  отслеживаются API.

### `antibot` — защита от ботов и флуда подключениями
- Лимит принятых подключений с IP: 20 за 60 с; превышение — временная блокировка IP на 600 с.
- Лимит одновременных сессий с одного IP: 3 (отказ на `player_login_start` с причиной).
- При флуде подключениями IP блокируется, а уже онлайн-сессии с этого IP автоматически
  отключаются (`flood_kick`); события `connection_blocked` и `sessions_kicked` пишутся в аудит.
- Белый список по умолчанию: `127.0.0.1`, `::1` (обходит все проверки).

### `antigrief` — антиспам
- Чат: 4 сообщения за 5 с; Команды: 8 за 5 с (лишние отклоняются с сообщением и записью в аудит).
- Пакеты: 400 серверных пакетов в секунду на игрока; Клики/взаимодействия: 12 в секунду.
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
│       │   ├── storage.rs       SQLite-хранилище
│       │   ├── logger.rs        логгер в консоль Horizon
│       │   └── text.rs          Text-хелперы (colored, plain)
│       └── modules/
│           ├── auth/            mod.rs, password.rs (Argon2id)
│           ├── antibot/mod.rs
│           └── antigrief/mod.rs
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
whitelist = ["127.0.0.1", "::1"]
[antibot.messages]               # ip_blocked, too_many_sessions, flood_kick

[antigrief]
enabled = true
[antigrief.chat]     enabled = true; max_messages = 4;  window_secs = 5; message = "..."
[antigrief.commands] enabled = true; max_commands = 8;  window_secs = 5; message = "..."
[antigrief.packets]  enabled = true; max_packets_per_second = 400
[antigrief.clicks]   enabled = true; max_clicks_per_second = 12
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
cargo horizon-mod build          # .hmod + native DLL для dedicated-сервера
```

Результаты:
- `target/horizon-mod/overload_core.hmod` — пакет мода;
- `target/horizon-mod/native/0342a42bd827/overload_core.dll` — нативная библиотека;
- `target/horizon-mod/native/0342a42bd827/sdk-whole/` — SDK и engine-слайс 26.4.1 (скачиваются
  автоматически при первой сборке; нужны для `prepare-engine.ps1`).

Примечание: `cargo horizon-mod check` дополнительно собирает wasm32-цель, для встроенного SQLite там
нужен `clang`; для проверки используйте `cargo check` и `cargo horizon-mod build`.

## Локальный тестовый сервер (Horizon Server 26.4.1)

`test-server/` — готовый раннер для `127.0.0.1:25565` (offline-mode, без вайтлиста, мир `OverloadTest`,
seed `12345`). В git попадают только `server.toml`, `eula.txt`, `start.bat`, `start.sh`,
`prepare-engine.ps1`; ресурсы, движок, конфиг мода, база, мир, кеши и логи игнорируются.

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
[overload_core] [overload_core] config/overload_core/config.toml was not found; default config created
[overload_core] [overload_core] SQLite storage: ...\test-server\horizon-mod-data\overload_core\overload_core.db
```

При следующих запусках — `config/overload_core/config.toml loaded`. Остановка — `Ctrl+C` в консоли
(или `test-server\horizon\horizon-server.exe --dir test-server stop` для фонового режима).

### Подключение клиентом 26.4.1

- Обычный клиент Minecraft Java Edition 26.4.1 (или Horizon-клиент из того же релиза): «Сетевая игра» →
  прямое подключение → `127.0.0.1` (порт `25565`).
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

Клиент Horizon 26.4.1 подключался к локальному серверу через мод:

- регистрация (несовпадение паролей, короткий пароль, успешная регистрация), смена пароля,
  повторный вход с новым паролем после переподключения;
- блокировка движения/чата/команд до входа (позиция не меняется, чат и `/help` отклоняются);
- таймаут входа (одно отключение и одна запись `auth_timeout` в аудите);
- лимиты чата (4 сообщения / 5 с) и команд (8 / 5 с) с сообщениями игроку и записями в аудите;
- `antibot`: отказ `too_many_sessions` при втором одновременном входе с IP, затем блокировка IP за флуд
  подключениями с автокиком всех сессий и событиями `connection_blocked`/`sessions_kicked` в аудите;
- таблицы `auth_users` (Argon2id-хеш, 97 символов) и `audit_log` в SQLite.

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
