# OverloadCore — руководство по конфигурации и шаблонам (v1.0.0)

## Расположение и ленивая генерация

| Путь | Когда создаётся | Примечание |
| --- | --- | --- |
| `config/overload_core/config.toml` | при первом старте (Horizon даёт моду только его папку `config/<mod id>/`) | генерируется из дефолтов `src/core/config.rs`; при ошибке парсинга файл **не перезаписывается**, используются дефолты (в лог пишется ошибка) |
| `config/overload_core/shop.toml` | только при `shop.enabled = true` | встроенный каталог `src/modules/shop/default_shop.toml` (7 категорий, 315 товаров); существующий файл не перезаписывается |
| `horizon-mod-data/overload_core/overload_core.db` | при старте (SQLite WAL) | базовые таблицы создаются в `Database::open`; `map_tiles` и `map_hidden` — **лениво** только при `map.enabled = true` (`ensure_map_tables`) |
| снимки оверлеев карты | в памяти процесса | маркеры/регионы не персистентны; `spawn` и `warp:*` публикуются автоматически |

Правила ленивости и безопасности:

- У каждого модуля есть явный `enabled` (включая вложенные `map.web.enabled`, `economy.wealth_tax.enabled`,
  `antigrief.*.enabled`, `display.*_enabled`).
- Выключенный модуль не запускает фоновые потоки: `protect` writer, `ai_api` HTTP, `map.web` HTTP,
  `chat_translate` workers, `shop` catalog loader. При `map.enabled = false` веб-сервер карты не
  стартует, даже если `map.web.enabled = true`.
- `ai_api` и `map.web` независимы: `ai_api` — только loopback (`127.0.0.1`), с bearer-токенами и
  скоупами; `map.web` — read-only (`GET`/`HEAD`), по умолчанию loopback, без доступа к `/api/v1/*`.
- Секреты (`ai_api.tokens[*].token`, `chat_translate.api_key`) маскируются как `***` в ответах
  `ai_api`; реальные значения сохраняются при `PATCH /config`.
- `PATCH /api/v1/config` валидирует JSON, сохраняет `config.toml` (токены `ai_api` не меняются) и
  делает hot-reload модулей (выключение/включение `map.web`/`map` освобождает/занимает порт).

Release-шаблоны (снимки реально генерируемых дефолтов):

- [`docs/templates/config.toml`](templates/config.toml) — ровно то, что создаётся при первом запуске;
- [`docs/templates/shop.toml`](templates/shop.toml) — чистый каталог магазина.

Канонический источник дефолтов — код (`src/core/config.rs`, `src/modules/shop/default_shop.toml`);
шаблоны в `docs/templates/` обновляются при релизах.

## Дефолты всех модулей (15 секций)

### Корень

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `log_events` | `true` | писать события модулей в `audit_log` |

### `[auth]` — регистрация и вход

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | модуль авторизации |
| `login_timeout_secs` | `60` | отключение неавторизованного игрока |
| `min_password_len` / `max_password_len` | `6` / `64` | длина пароля |
| `max_login_attempts` | `5` | неудачных попыток в окне |
| `failure_window_secs` | `300` | окно подсчёта попыток |
| `lockout_secs` | `60` | блокировка после перебора |
| `messages.*` | русские строки | шаблоны сообщений (`{min}`, `{max}`, `{left}`, `{seconds}`) |

Пароли хранятся только как Argon2id-хэши в `auth_users`; в API/логах паролей и хэшей нет.

### `[antibot]` — лимиты подключений

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | антибот |
| `max_connections_per_minute` | `20` | подключений с IP в окне |
| `max_sessions_per_ip` | `3` | одновременных сессий с IP |
| `window_secs` | `60` | окно подсчёта |
| `block_duration_secs` | `600` | временная блокировка IP |
| `whitelist` | loopback + приватные LAN CIDR (`127.0.0.0/8`, `::1`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7`, `fe80::/10`) | IP/CIDR без проверок |
| `messages.*` | русские строки | сообщения блокировок |

### `[antigrief]` — антиспам

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | мастер-переключатель |
| `chat.enabled` / `max_messages` / `window_secs` | `true` / `4` / `5` | лимит чата |
| `commands.enabled` / `max_commands` / `window_secs` | `true` / `8` / `5` | лимит команд |
| `packets.enabled` / `max_packets_per_second` | `true` / `400` | лимит пакетов |
| `clicks.enabled` / `max_clicks_per_second` | `true` / `12` | лимит кликов |

### `[perms]` — права и группы

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | модуль прав и seed групп |
| `bootstrap_admins` | `[]` | ники с полным доступом (для первого админа); в продакшене очистите после выдачи группы `admin` |

### `[essentials]` — спавн, дома, варпы, tpa, ЛС

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | модуль |
| `max_homes` | `3` | домов на игрока (без `overload.essentials.homes.unlimited`) |
| `tpa_timeout_secs` | `60` | время жизни запроса `/tpa` |
| `teleport_cooldown_secs` | `5` | кулдаун телепортов (обход: `overload.essentials.cooldown.bypass`) |

Стартовых спавна/варпов/домов нет — они создаются только командами.

### `[protect]` — блок-лог и откат

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | блок-лог |
| `retention_days` | `14` | очистка `co_logs` старше N дней при старте |
| `batch_interval_ms` | `500` | сброс очереди writer-потока (или 100 строк) |
| `default_radius` | `10` | радиус `/co` по умолчанию |
| `max_radius` | `50` | максимальный радиус запроса |

### `[display]` — Tab, sidebar, чат

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | мастер-переключатель |
| `update_interval_ms` | `1000` | обновление Tab/sidebar |
| `tab_enabled` | `true` | Tab header/footer |
| `sidebar_enabled` | `true` | sidebar |
| `chat_enabled` | `true` | форматирование чата |
| `tab_header` / `tab_footer` / `tab_player_format` | шаблон с градиентом `<g:#FFB300:#FF6D00>&lOVERLOAD</g>` | плейсхолдеры `%online%`, `%tps%`, `%balance%`, `%ping%`, `%prefix%`, `%player%` |
| `sidebar_title` / `sidebar_lines` | шаблон с `%player%`, `%group%`, `%balance%`, `%online%`, `%world%`, `%x%`, `%y%`, `%z%` | строки sidebar |
| `chat_format` | `%prefix% &#E5E7EB%player% &#6B7280› &#F3F4F6%message%` | формат чата |

### `[economy]` — валюта и налог на богатство

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | экономика |
| `currency_name` | `монет` | слово, если символ пуст |
| `currency_symbol` | `$` | символ валюты |
| `symbol_position` | `prefix` | `prefix` (`$100.50`) или `suffix` (`100.50$`) |
| `[economy.wealth_tax] enabled` | `false` | прогрессивный налог строго выключен по умолчанию |
| `interval_minutes` | `60` | период проверки |
| `exempt_permission` | `overload.economy.tax_exempt` | нода исключения |
| `tiers` | `1000 → 1%`, `10000 → 2.5%`, `50000 → 5%` | порог (`min_balance` в единицах) и процент от всего баланса |

Все расчёты и хранение — в целых центах `i64`; списание идёт через `withdraw(reason="wealth_tax")`.

### `[menus]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | `/menu` (`/hub`) и обработка кликов GUI |

### `[shop]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | магазин `/shop`; при `true` создаётся `shop.toml` |
| `buy_quantity` / `sell_quantity` | `1` / `1` | стартовое количество в окне сделки |
| `auto_fix_arbitrage` | `true` | авто-снижение/отключение продажи при арбитраже рецептов |
| `tax_percent` | `0.0` | налог магазина, % (добавляется к покупке, удерживается с продажи) |

Каталог `shop.toml`: `[[categories]]` с `id`, `title`, `icon`, `items = [{ id, buy_cents, sell_cents }]`;
цены — целые центы, инвариант `sell_cents < buy_cents` проверяется craft-guard.

### `[auction]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | аукцион `/ah` |
| `max_listings_per_player` | `5` | активных лотов на игрока (`0` — без лимита) |
| `listing_duration_hours` | `48` | срок жизни лота |
| `tax_percent` | `5.0` | комиссия с продавца |
| `min_price` / `max_price` | `1.0` / `1000000.0` | границы цены лота (в единицах валюты) |

### `[map]` и `[map.web]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `[map] enabled` | `true` | 2D-карта; при `false` нет таблиц `map_tiles`/`map_hidden`, рендера и веб-сервера |
| `render_interval_ms` | `2000` | не чаще одного прохода рендера |
| `max_chunks_per_tick` | `2` | грязных чанков за проход |
| `show_players` | `true` | показывать игроков в `/map/overlays` и веб-карте |
| `hide_unauthenticated` | `true` | скрывать неавторизованных |
| `default_zoom` | `1` | стартовый зум веб-карты (1 = 16×16 блоков на тайл) |
| `tile_storage` | `sqlite` | поддерживается только `sqlite` |
| `[map.web] enabled` | `true` | встроенная read-only веб-карта (не стартует при `map.enabled = false`) |
| `map.web.bind` | `127.0.0.1:8088` | loopback по умолчанию; для LAN задайте `0.0.0.0:8088` явно |
| `map.web.public_url` | `""` | опциональная кликабельная ссылка в `/map` |
| `map.web.refresh_seconds` | `3` | период автообновления UI/`/api/meta` (1..300) |

### `[chat_filter]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `true` | фильтр чата |
| `mode` | `mask` | `mask` / `block` / `log_only` |
| `bypass_permission` | `overload.chat.filter_bypass` | обход фильтра |
| `blocked_words` | компактный стартовый список основ | нормализуются: регистр, `ё→е`, leet, повторы |
| `mask_char` | `*` | символ маскировки |

### `[chat_translate]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `false` | переводчик строго выключен по умолчанию |
| `provider` | `none` | `none` / `mock` / `libretranslate` / `http` |
| `endpoint` | `""` | URL провайдера (только plain `http://`) |
| `api_key` | `""` | ключ провайдера; маскируется в `ai_api` как `***` |
| `timeout_ms` | `800` | таймаут запроса |
| `cache_ttl_seconds` | `86400` | TTL кэша переводов |
| `max_length` | `200` | максимальная длина переводимого сообщения |
| `default_lang` | `en` | язык по умолчанию |

### `[ai_api]`

| Ключ | Дефолт | Описание |
| --- | --- | --- |
| `enabled` | `false` | локальный Control Plane выключен по умолчанию |
| `bind` | `127.0.0.1:8787` | только loopback; иной адрес отклоняется |
| `max_limit` | `200` | верхняя граница `limit` в запросах |
| `tokens` | `[]` | `[[ai_api.tokens]]` с `name`, `token`, `scopes` (`read`, `investigate`, `config`, `actions`) |

## Дефолтные права и стартовые данные

При включённом `[perms]` создаются только две группы (идемпотентно, `INSERT OR IGNORE`):

| Группа | Вес | Ноды |
| --- | --- | --- |
| `default` | `0` | `overload.essentials.spawn`, `.home`, `.sethome`, `.delhome`, `.homes`, `.warp`, `.warps`, `.tpa`, `.tpaccept`, `.tpdeny`, `.msg`; `overload.menus.use`; `overload.shop.use`; `overload.auction.use`, `.sell`; `overload.chat.lang`; `overload.map.use`, `.privacy` |
| `admin` | `1000` | `*` |

Дополнительных пользователей, варпов, домов, спавна, маркеров карты, логов и записей аудита при
старте **нет**. `bootstrap_admins` пуст. Чистый старт также подразумевает `ops.json = []` в
Vanilla/Horizon.

## Безопасные настройки для продакшена

```toml
[perms]
bootstrap_admins = []                 # выдайте группу admin и очистите список

[ai_api]
enabled = false                       # включайте только при работе с ИИ-агентом
bind = "127.0.0.1:8787"
tokens = []

[chat_translate]
enabled = false
provider = "none"
endpoint = ""
api_key = ""

[economy.wealth_tax]
enabled = false                       # включайте осознанно, проверив tiers

[map.web]
enabled = true
bind = "127.0.0.1:8088"               # LAN только явно: "0.0.0.0:8088" + файрвол/прокси
public_url = ""

[antibot]
# Для прода удалите приватные LAN-диапазоны из whitelist (оставьте 127.0.0.0/8 и ::1,
# если не доверяете локальной сети).
```

- Проверьте `server.toml`: `online_mode = true` и `whitelist = true` для публичного сервера;
  `test-server/server.toml` с `online_mode = false` и `bind = ""` предназначен только для локальных
  тестов.
- Не открывайте `8787` наружу; для удалённого доступа к `ai_api` используйте SSH-туннель и токены
  с минимальными скоупами. `map.web` при публикации в LAN не имеет аутентификации — только чтение.
- Храните `config.toml` и `overload_core.db` вне git (`.gitignore` уже исключает `config/`,
  `*.db`, `*.db-wal`, `*.db-shm`, `*.log`, `ops.json`, `test-server/*`, `target/`).

## Безопасные настройки для тестов

- Отдельный `test-server/`: `online_mode = false`, `bind = ""`, `ai_api.bind = "127.0.0.1:8787"`.
- Временные токены `ai_api` — только в локальном конфиге, после тестов вернуть `enabled = false` и
  `tokens = []`.
- Для проверки карты без LAN используйте дефолтный `map.web.bind = "127.0.0.1:8088"`; после
  тестов удалите `config/overload_core/config.toml`, `shop.toml` и при необходимости
  `horizon-mod-data/overload_core/` (БД/миры) — сервер пересоздаст чистые шаблоны.
- Перед коммитом: `git grep` по токенам/IP/тестовым никам и `git status` должны быть чистыми.

## Локализация и обновления (v1.0.1)

- locale = "en" - язык консоли/логов/системных сообщений и дефолт для новых игроков (en/u).
  Персональный /locale <code> сохраняется в player_locale и имеет приоритет над дефолтом.
- [updates]: check_enabled, epo, channel (stable/prerelease), check_interval_hours,
  
otify_admins_on_join. Проверка GitHub Releases асинхронная; при наличии новой версии
  консоль получает одно уведомление, админы с overload.admin.update - при входе,
  /api/v1/status отдаёт update_available.
