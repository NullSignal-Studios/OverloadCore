# OverloadCore

Модульный серверный нативный мод (`.hmod`) для **Horizon Server 26.4.1** (Minecraft Java Edition 26.4.1).
Ядро с реестром модулей и пятнадцать модулей: `auth` (регистрация/вход), `perms` (группы и права),
`economy` (целые центы и атомарные переводы), `essentials` (спавн, дома, варпы, tpa, ЛС и префиксы),
`protect` (асинхронный блок-лог, поиск, откат и восстановление), `display` (Tab, sidebar и
интерактивный чат), `menus` (виртуальные GUI-меню и `/menu`), `shop` (серверный магазин `/shop`),
`auction` (аукцион игроков `/ah`), `map` (2D-карта мира, API оверлеев и встроенная веб-карта), `chat_filter`
(настраиваемый фильтр чата), `chat_translate` (опциональный переводчик сообщений и `/lang`),
`ai_api` (локальный Control Plane и MCP stdio-мост), `antibot` (лимиты подключений) и `antigrief`
(антиспам чата, команд, пакетов и кликов).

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
  используется в `/bal`, `/baltop`, `/pay`, `/eco`, магазине, аукционе, а также в `%balance%` и `[bal]`
  модуля `display`.
- **Опциональный налог на богатство (`[economy.wealth_tax]`):** по умолчанию **строго выключен**
  (`enabled = false`, `interval_minutes = 60`, `exempt_permission = "overload.economy.tax_exempt"`).
  Пороги задаются `[[economy.wealth_tax.tiers]]` (`min_balance` в десятичных единицах валюты,
  `percent` 0..100): при каждом интервале для каждого счёта из `eco_accounts` выбирается **старший**
  порог, который баланс строго превышает (`balance_cents > min_balance`), и списывается `percent`
  от всего баланса (округление до цента) через `OverloadAPI::withdraw` (`BEGIN IMMEDIATE`, запись
  `eco_transactions` с `kind = 'withdraw'`, `reason = 'wealth_tax'`). Игроки с правом
  `exempt_permission` (включая группу `admin` с `*`) не облагаются; работает и для оффлайн-счетов.
  Итог каждого прогона пишется в `audit_log` (`kind = 'wealth_tax'`, `accounts=N total_cents=...`) и
  в лог сервера; при пустом сервере тики Horizon могут стоять, поэтому налог сработает после
  возобновления тиков. Валидация конфига: `percent` ∈ `[0, 100]`, `min_balance >= 0`; ошибка
  отключает модуль с записью в лог.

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

### `menus` — виртуальные GUI-меню и `/menu`
- **API 26.4.1:** `host.open_menu(uuid, rows, title, items, MenuReplace::CloseFirst)` открывает обычное
  сундучное меню 9x1..9x6 без блока; `host.menu_set_items(uuid, window, items)` перерисовывает его без
  переоткрытия; `host.close_menu(uuid)` закрывает; хуки `menu_clicked(uuid, window, slot, button, mode)` и
  `menu_closed(uuid, window)` приходят на сервер. Движок для таких меню **не перемещает предметы ни при
  каком клике** (включая shift-клик, `mode == 1`): декоративные иконки нельзя забрать, выбросить или
  перетащить, клики по инвентарю ниже меню (`slot >= rows * 9`) игнорируются.
- **Внутренний слой:** реестр `(uuid, window) -> владелец меню` (`Hub`, `Shop`, `Auction`) и маршрутизация
  кликов в `menus::on_menu_clicked`; общие хелперы иконок (`ItemStack::set_display` с
  `minecraft:custom_name`/`minecraft:lore`, отключённый курсив), rich-текста (`api::text::rich`:
  `&`-коды, `&#RRGGBB`, `<g:…>…</g>`) и планирования инвентаря (36 основных слотов).
- **`/menu` (алиас `/hub`)** — право `overload.menus.use` (выдано группе `default`). Меню 9x5 с
  градиентным заголовком `OVERLOAD` в палитре `[display]`: **Магазин** (открывает `/shop`), **Аукцион**
  (открывает `/ah`), **Дома** (`/homes`), **Варпы** (`/warps`), **Спавн** (`/spawn`) — команда
  выполняется от имени игрока через `EntityRef::run_command`, а **Баланс** показывает
  `OverloadAPI::format_balance` в lore и по нажатию в чате.
- **Клики:** `mode = 0` + `button = 0` — ЛКМ, `button = 1` — ПКМ, `mode = 1` (shift-клик) трактуется как
  ЛКМ; прочие режимы (swap/throw/drag) игнорируются. Все операции с инвентарём идут внутри
  `host.transaction`, поэтому при отказе БД/баланса изменения слотов откатываются.

### `shop` — серверный магазин `/shop`
- **Каталог в `config/overload_core/shop.toml`** (чтобы не раздувать `config.toml`): при первом запуске
  создаётся из встроенного `default_shop.toml`; при наличии старого `[shop.categories]` в `config.toml`
  он мигрируется в `shop.toml`. Формат: `[[categories]]` (`id`, `title`, `icon`) и вложенный массив
  `items = [ { id, buy_cents, sell_cents, name? }, ... ]`; цены — **целые центы** (`100` = `$1.00`).
  Дефолтный каталог: **315 ванильных предметов** в 7 категориях — *Блоки* (56), *Дерево* (67),
  *Руды и металлы* (31), *Еда и ферма* (52), *Дроп мобов* (32), *Редстоун и механизмы* (34),
  *Декор и утилиты* (43). Все предметы проверяются через `item_from_json`; неизвестные/дубликаты
  пропускаются с предупреждением в лог. Жёсткое правило: **`sell_cents < buy_cents`** везде,
  дефолтный спред — продажа 30% от покупки.
- **Настройки `[shop]` в `config.toml`:** `enabled`, `buy_quantity`/`sell_quantity` (начальное
  количество в окне сделки, по умолчанию 1), `auto_fix_arbitrage = true`, `tax_percent = 0.0`
  (опциональный налог магазина: добавляется к покупке и удерживается из продажи; в окне сделки
  показываются налог и итоговая сумма; `0.0` — выключен).
- **GUI:** `/shop` (право `overload.shop.use`, группа `default`) — корневое меню с 7 категориями;
  категория — 6 строк, **45 товаров на страницу** с кнопками «Назад»/«Вперёд» и «Категории»
  (переоткрытие только при смене страницы/категории). В lore товара: покупка, продажа, баланс и
  подсказки. **ЛКМ** по товару открывает окно сделки в режиме «Покупка», **ПКМ** — в режиме «Продажа».
- **Окно выбора количества и подтверждения** (отдельное меню 9x5, заголовок `МАГАЗИН`): в центре сам
  предмет с обновлённым `custom_name` (`<имя> ×qty`) и lore (режим, `qty`, цена за 1 шт., налог если
  включён, `Итого` через `format_balance`, баланс/наличие/предупреждения о нехватке денег, места или
  предметов); кнопки `−64`, `−16`, `−1`, `+1`, `+16`, `+64`; кнопка `Покупка ↔ Продажа`; быстрая
  кнопка `Продать всё` в режиме продажи (считает все подходящие предметы в инвентаре, включая
  несколько стаков; в покупке — `Купить максимум`); зелёная `Подтвердить` и серая `Назад` (возврат
  в категорию на ту же страницу). Количество ограничивается `1..=max_stack` и доступным местом /
  балансом (покупка) либо фактическим наличием предметов (продажа). Любое изменение количества,
  режима или подтверждение обновляет окно через `host.menu_set_items` **без переоткрытия**.
- **Сделка:** проверки достаточного места (симуляция стакинга 36 слотов), средств (`api.withdraw`),
  наличия предметов (`remove_updates`); выдача/изъятие — `player.set_inventory_slot` внутри
  `host.transaction`, поэтому при отказе баланса слоты откатываются. Записи `eco_transactions`:
  `withdraw`/`deposit` с причиной `shop buy|sell <item> xN` (и `(tax N)` при налоге). Вывод — через
  `OverloadAPI::format_balance`.
- **Анти-арбитраж крафта (`craft_guard.rs`):** Horizon 26.4.1 отдаёт рецепты нативно
  (`Host::recipes_of_type`: `minecraft:crafting`, `smelting`, `blasting`, `smoking`,
  `campfire_cooking`, `stonecutting`; `Recipe { ingredients, results, rule }`). Валидатор при старте
  (первый тик) и `/shop reload` строит нормализованные рецепты (shaped/shapeless/готовка/резка),
  вычисляет минимальную стоимость получения каждого предмета (покупка в магазине или крафт/переплавка
  из более дешёвых покупных ресурсов, итеративно до сходимости в микроцентах) и проверяет
  `sell_cents <= стоимость_сырья` для каждого продаваемого товара и `sell_cents < buy_cents`.
  Нарушители логируются предупреждением с точным id, названием предмета, старой/новой ценой,
  стоимостью сырья и id рецепта-источника; при `auto_fix_arbitrage = true` `sell_cents` автоматически
  снижается (или продажа отключается, если безопасная цена < 1 цента); при `false` — только
  предупреждение. Если нативный список рецептов пуст, используется компактная встроенная таблица
  ключевых цепочек (`craft_guard::fallback_recipes`) с предупреждением в лог. В дефолтном каталоге
  все 315 товаров проходят проверку по 1721 нативному рецепту без исправлений.
- **Команды:** `/shop`, `/shop reload` (право `overload.shop.admin`, консоль разрешена) — перечитывает
  `config.toml` (`[shop]`) и `shop.toml` без рестарта, пишет в чат счётчики категорий/товаров/рецептов
  и число исправлений анти-арбитража, предупреждения — в лог сервера; при ошибке парсинга прежние
  настройки и каталог сохраняются.

### `auction` — аукцион игроков `/ah`
- **Таблица `auction_listings`:** `id AUTOINCREMENT`, `seller_uuid`, `seller_name`, `item_id`,
  `item_count`, `item_data` (JSON `ItemStack.OPTIONAL_CODEC` через `item_to_json`/`item_from_json`,
  включая components), `price_cents`, `created_at`, `expires_at`, `status`
  (`active|sold|cancelled|expired`) плюс служебные `buyer_uuid`, `buyer_name`, `returned`,
  `seller_notified`, `tax_cents`, `net_cents` для защиты от повторной выдачи и оффлайн-уведомлений.
- **Конфиг `[auction]`:** `enabled`, `max_listings_per_player = 5`, `listing_duration_hours = 48`,
  `tax_percent = 5.0`, `min_price = 1.0`, `max_price = 1000000.0`.
- **Команды и права:** `/ah` — GUI активных лотов (6 строк, 45 лотов на страницу, листание
  «Назад»/«Вперёд» без переоткрытия, кнопка «Мои лоты»), право `overload.auction.use`;
  `/ah sell <price>` — выставляет весь стак из основной руки (`overload.auction.sell`, лимит активных
  лотов, диапазон цены, непустая рука; предмет забирается из руки в `host.transaction` и
  сериализуется в `item_data`); `/ah cancel <id>` — снимает свой активный или забирает истёкший лот
  (`overload.auction.use` или `.sell`). Обе новые ноды выданы группе `default`.
- **«Мои лоты»:** активные лоты (ЛКМ — снять, предмет возвращается в инвентарь) и истёкшие
  невозвращённые (`returned = 0`, ЛКМ — забрать). В общем списке чужой лот — ЛКМ купить; свой лот —
  ЛКМ показывает подсказку, ПКМ снимает.
- **Атомарная покупка (`BEGIN IMMEDIATE`):** повторная проверка `status = 'active'` и срока (истёкший
  лот помечается `expired`), запрет покупки собственного лота, проверка баланса покупателя, списание
  `price_cents`, начисление продавцу `price_cents - tax` (налог округляется до цента: 25.50 × 5% →
  1.28, продавцу 24.22; при 100% продавцу 0), перевод лота в `sold` с `buyer_*`, `tax_cents`,
  `net_cents`, две записи `eco_transactions` (`withdraw` покупателя и `deposit` продавца). Выдача
  предмета покупателю выполняется в том же `host.transaction` до фиксации БД: если атомарная покупка
  отклонена (лот уже продан, не хватает денег и т. п.), транзакция игры откатывает слоты инвентаря —
  предмет не дублируется и не пропадает. Продавец онлайн получает уведомление сразу; оффлайн —
  при следующем входе (периодическая доставка `auction_pending_sales` + `seller_notified`).
- **Истечение:** `on_tick` раз в 5 с (и при открытии/обновлении меню) переводит просроченные активные
  лоты в `expired`; они исчезают из активного списка и доступны к возврату в «Моих лотах» или через
  `/ah cancel <id>`; повторный возврат невозможен (`returned = 1`, ошибка `AlreadyReturned`).
- **Ограничения API 26.4.1:** отдельного события/хука транзакции предметов для чужих инвентарей нет —
  выдача идёт через `player.set_inventory_slot` в `host.transaction`; `item_to_json` ограничивает
  count диапазоном 1..99 (стак игрока всегда в этих пределах), а иконка лота показывает исходный
  count; кастомные GUI-модели/анимации не используются, только ванильные слоты, custom_name и lore.

### `map` — лёгкая 2D-карта мира, API оверлеев и веб-карта
- **Секция `[map]`:** `enabled = true`, `render_interval_ms = 2000`, `max_chunks_per_tick = 2`,
  `show_players = true`, `hide_unauthenticated = true`, `default_zoom = 1`, `tile_storage = "sqlite"`,
  `[map.web]`: `enabled = true`, `bind = "0.0.0.0:8088"`, `public_url = ""`, `refresh_seconds = 3`.
  Ленивость: при `enabled = false` таблицы `map_tiles`/`map_hidden` не создаются, фоновый рендер,
  снимки игроков и веб-сервер не запускаются; при включённом модуле таблицы создаются через
  `Database::ensure_map_tables()` (вне общей миграции `Database::open`).
- **Тайлы и рендер:** таблица `map_tiles` (`dim, cx, cz, version, updated_at, colors BLOB 16x16 RGBA,
  heights BLOB 16xi16`) с ключом `(dim, cx, cz)`; `version` инкрементируется при каждом перерендере
  (`1` для нового тайла). Рендер читает только **загруженные** чанки: `level.chunk_ref` +
  `chunk.loaded` (без принудительной прогрузки), `chunk.heightmap(Heightmap::WorldSurface)` даёт
  верхнюю колонку, затем `block_state` + `BlockStates::{is_air, is_solid_render, map_color,
  map_color_rgba}` находят верхний твёрдый блок (скан до 24 блоков вниз, fallback на первый не-воздушный
  с цветом) и пишут цвет/высоту; высоты дают лёгкое затенение рельефа (±8%/±12% к востоку/югу).
- **Грязная очередь:** `on_block_changed` (существующий хук `protect`) помечает чанк изменённого блока;
  изменения игрока/команды/взрыва/жидкости/поршня/мода и появление игрока в новом чанке идут в
  приоритет (`push_front`), природные изменения (`Natural`/`Unknown`) — в хвост; размер очереди ограничен
  4096. `on_tick` раз в `render_interval_ms` (не чаще 100 мс) пересчитывает не более
  `max_chunks_per_tick` чанков; выгруженные чанки пропускаются (без загрузки).
- **API оверлеев в `OverloadAPI`:** `register_map_marker(MapMarker)` / `remove_map_marker(id)` и
  `register_map_region(MapRegion)` / `remove_map_region(id)`, чтение снимков `map_markers()` /
  `map_regions()`. `MapMarker`: `id, layer, dim, x, y, z, label, color, icon`. `MapRegion`: `id, layer,
  dim, name, chunks [[cx,cz]], polygon [[x,z]], fill_color, border_color, meta`. Реестр в памяти —
  будущие модули кланов/стран/приватов регистрируют свои слои при включении.
- **Автопубликация `essentials`:** `spawn` → маркер `id="spawn"`, слой `system` (`#FFB300`, иконка
  `spawn`); каждый варп → `id="warp:<name>"`, слой `warps` (`#38BDF8`, иконка `warp`). Синхронизация
  идёт при включении карты, в каждом проходе рендера и сразу после успешных `/setspawn`, `/setwarp`,
  `/delwarp` (маркер переносится/удаляется вместе с записью).
- **Встроенная веб-карта `[map.web]`:** отдельный лёгкий HTTP-сервер в потоке `overload-map-web`
  на `std::net::TcpListener` (без внешних зависимостей, соединения обрабатываются короткими
  потоками с лимитом 32 и таймаутами 5 с, игровой тик не блокируется). Стартует только при
  `map.enabled && map.web.enabled`: при `map.web.enabled = false` или `map.enabled = false` порт 8088
  не открывается; при выключении/релоаде/остановке сервера поток останавливается и порт
  освобождается. **Строго read-only:** только `GET`/`HEAD` (остальные методы — `405` с
  `Allow: GET, HEAD`), нет токенов и доступа к конфигу/экономике/логам/`ai_api` (`/api/v1/*` и
  прочие неизвестные пути на 8088 — `404`), `ai_api` остаётся строго на `127.0.0.1:8787`.
  Эндпоинты: `GET /` (и `/index.html`) — встроенная страница `include_str!("web_index.html")`
  (offline, без CDN и внешних URL, dark cyber/янтарь-графит), `GET /api/meta` (измерения, доступные
  слои, число тайлов, `refresh_seconds`, `revision` для кэша), `GET /api/overlays?dim=&layer=`
  (маркеры/регионы/видимые игроки с учётом `show_players`, `hide_unauthenticated` и `/map hide`),
  `GET /api/tiles?dim=&min_cx=&max_cx=&min_cz=&max_cz=` (пакетно до 64×64 чанков: `colors_hex`,
  `heights`, `version`, `updated_at`; иное окно/кривые параметры — `400`). UI: полноэкранный
  `<canvas>`, перетаскивание мышью, pan и pinch-зум на телефоне, зум колесом и кнопками `+`/`-`,
  кнопка «Центр на спавне», отрисовка тайлов с затенением рельефа, регионов (чанки и полигоны),
  маркеров и игроков с никами, панель слоёв (чекбоксы вкл/выкл), координаты курсора под мышью,
  автообновление раз в `refresh_seconds` с кэшем тайлов по `version` (окно перезапрашивается при
  смене `revision`, панорамировании/зуме/измерении). Ответы с `Cache-Control: no-store`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, для HTML — CSP.
- **Команды и права:** `/map` (`overload.map.use`) — текущий чанк `(cx, cz)`, координаты, статус карты
  (тайлы/очередь/скрыт ли игрок), строка «Веб-карта: …» (кликабельная ссылка `OpenUrl` при заданном
  `map.web.public_url` или конкретном `bind`; для LAN-`0.0.0.0` — подсказка `http://<ip>:<port>/` и
  локальный адрес), ближайшие маркеры и регионы; `/map layers` — активные слои с числом
  маркеров/регионов; `/map hide` / `/map show` (`overload.map.privacy`) — скрыть/показать себя на
  карте (SQLite `map_hidden`, сохраняется после перезахода и действует и в `ai_api`, и в веб-карте);
  `/map render` (`overload.map.admin`) — приоритетно поставить текущий чанк в очередь перерендера и
  запустить проход на следующем тике. Ноды `use` и `privacy` выданы группе `default`.
- **Ограничения 26.4.1:** прямого чтения незагруженных чанков без форсирования нет — индексируются
  только загруженные чанки (и только вокруг активных игроков/по изменениям), поэтому удалённые
  незагруженные области появляются на карте по мере прогрузки; рендер тайлов идёт в серверном тике
  с бюджетом (без отдельного потока), поэтому не роняет TPS; `tile_storage` поддерживает только
  `"sqlite"`; реестр оверлеев не персистентный (хранится в памяти процесса); веб-карта не имеет
  аутентификации и по умолчанию слушает LAN (`0.0.0.0:8088`) — доступ ограничивается файрволом или
  сменой `map.web.bind`/`public_url`.

### `chat_filter` — настраиваемый фильтр чата
- **Секция `[chat_filter]`:** `enabled = true`, `mode = "mask"` (`mask` — замена совпавшего слова
  на `mask_char`, `block` — отмена отправки с сообщением игроку, `log_only` — только запись в
  `audit_log`/лог сервера), `bypass_permission = "overload.chat.filter_bypass"`, компактный
  `blocked_words = [...]`, `mask_char = "*"`.
- **Нормализация:** нижний регистр, `ё → е`, типовые замены (`0→o`, `1→i`, `3→e`, `4→a`, `5→s`,
  `7→t`, `@→a`, `$→s`, `!→i`), удаление неалфавитно-цифровых символов внутри токена и схлопывание
  повторяющихся символов (`прииивет` → `привет`, `f.u.c.k` → `fuck`, `хуууй` → `хуй`). Совпадение —
  по префиксу нормализованного слова, чтобы ловить словоформы (`хуйня`, `fucking`) и не задевать
  посторонние слова (`дебаты`).
- **Пайплайн:** вызывается в `display::on_chat` **до** отправки и **до** перевода; заблокированное
  сообщение не уходит в переводчик. Срабатывания пишутся в `audit_log` (`kind = 'chat_filter'`,
  `mode`, `matched`, фрагмент сообщения) и в лог сервера. Игроки с `bypass_permission` (включая
  `admin` с `*`) фильтр обходят.

### `chat_translate` — опциональный переводчик сообщений
- **Секция `[chat_translate]`:** по умолчанию **строго выключен** (`enabled = false`,
  `provider = "none"`, `endpoint = ""`, `api_key = ""`, `timeout_ms = 800`,
  `cache_ttl_seconds = 86400`, `max_length = 200`, `default_lang = "en"`).
- **Архитектура:** trait `Translator` с адаптерами `none` (заглушка), `mock` (детерминированный
  локальный для тестов/проверки пайплайна), `libretranslate`/`http` (plain-HTTP POST к
  `/translate`; HTTPS не поддерживается без TLS-зависимостей — при недоступном/некорректном
  провайдере игроки получают оригинал). `api_key` маскируется как `***` в `GET /api/v1/config` и
  сохраняется при `PATCH`, если передан `***`.
- **Язык игрока:** Horizon 26.4.1 отдаёт локаль клиента в хуке `client_information_updated`
  (`ClientInfo.language`, например `ru_ru` → `ru`) — она используется как fallback для `/lang auto`.
  Команда `/lang [code]` (право `overload.chat.lang`, выдано группе `default`) сохраняет выбор в
  таблицу SQLite `chat_lang` и кэш `uuid -> lang` в памяти; поддерживаются `auto`, `off` и коды из
  2–5 латинских букв (`ru`, `sv`, `en`, `uk`, ...); `/lang` без аргумента показывает текущий выбор,
  локаль клиента, эффективный язык и состояние переводчика. Команда доступна и при выключенном
  переводчике (настройка сохранится на будущее).
- **Пайплайн перевода:** строго после `chat_filter`; метки `[pos]`, `[coords]`, `[bal]`, `[item]`
  временно заменяются на `{0}`, `{1}`, ... и восстанавливаются после перевода. Получатели
  группируются по уникальным целевым языкам, не совпадающим с языком отправителя (10 игроков на
  3 языках → не более 3 запросов); кэш в памяти по ключу `(FNV-1a hash текста, target_lang)` с TTL
  `cache_ttl_seconds` (ошибки кэшируются на 5 с). Сетевые вызовы идут в фоновом потоке
  `overload-chat-translate`; игровой поток не ждёт сеть, результат забирается в `on_tick`, а по
  истечении `timeout_ms` (+200 мс) или при ошибке/выключенном провайдере отправляется оригинал.
  Переведённая строка получает серую пометку `[%from%]` с hover-подсказкой оригинала; сообщения
  длиннее `max_length` не переводятся.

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
    `GET /api/v1/config` (все секции, включая `menus`, `shop`, `auction`, `map`, `chat_filter`,
    `chat_translate`; `ai_api.tokens[*].token` и `chat_translate.api_key` маскируются как `***`),
    `GET /api/v1/auction/listings?status=active|sold|cancelled|expired|all&u=&limit=`
    (read-only лоты `auction_listings`, по умолчанию активные и не истёкшие; `u` — ник или UUID
    продавца; `price` форматируется через `format_balance`, плюс `price_cents`, `tax_cents`,
    `net_cents`, `buyer_*`, `returned`, `seller_notified`),
    `GET /api/v1/map/meta` (настройки `[map]`, измерения, слои с числом маркеров/регионов, очередь
    и число отрендеренных тайлов), `GET /api/v1/map/overlays?dim=&layer=` (маркеры, регионы и
    видимые позиции игроков по правилам `show_players`/`hide_unauthenticated`/`/map hide`),
    `GET /api/v1/map/tile?dim=&cx=&cz=` (данные тайла: `version`, `updated_at`, `colors_hex` 16x16
    RGBA, `heights` 256×i16); в `/schema` секция `[map.web]` отражена в `config.map.web` и блоке
    `web_map` (read-only эндпоинты `/`, `/api/meta`, `/api/overlays`, `/api/tiles` на отдельном порту,
    независимом от `ai_api`), в `/config` — в `map.web`;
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
│       │   ├── storage.rs       SQLite-хранилище (auth, perms, eco, essentials, protect, auction, audit)
│       │   ├── logger.rs        логгер в консоль Horizon
│       │   └── text.rs          Text-хелперы (colored, plain, rich: &-коды, hex, градиенты)
│       └── modules/
│           ├── auth/            mod.rs, password.rs (Argon2id)
│           ├── perms/mod.rs     группы, права, команды /perm
│           ├── economy/mod.rs   счета, атомарные операции, команды /bal /pay /eco /baltop
│           ├── essentials/mod.rs спавн, дома, варпы, tpa, /msg и префиксы чата
│           ├── protect/mod.rs    асинхронный блок-лог, /co i|lookup|rollback|restore
│           ├── display/mod.rs    Tab, sidebar, интерактивный чат, /sb и /display reload
│           ├── menus/mod.rs      виртуальные сундучные GUI, клики, /menu (алиас /hub)
│           ├── shop/             mod.rs (GUI категорий/сделки, /shop reload), catalog.rs (shop.toml),
│           │                     craft_guard.rs (анти-арбитраж по нативным рецептам), default_shop.toml
│           ├── auction/mod.rs    auction_listings, /ah, /ah sell, /ah cancel, налог и истечение
│           ├── map/mod.rs        2D-тайлы map_tiles, грязная очередь, API оверлеев, /map, ai_api
│           ├── map/web.rs        встроенный read-only HTTP-сервер веб-карты (поток overload-map-web)
│           ├── map/web_index.html офлайн canvas-UI веб-карты (без CDN)
│           ├── chat_filter/mod.rs настраиваемый фильтр чата (mask/block/log_only, обход по праву)
│           ├── chat_translate/   Translator trait, /lang, SQLite chat_lang, кэш, метки, async-пайплайн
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
`config/config.toml` отклоняется движком. Файл создаётся при первом запуске (компактно, с явным
`enabled` для каждого модуля), изменения применяются после перезапуска сервера (часть секций
поддерживает горячий reload). Второстепенные файлы создаются лениво только при первом включении
модуля: `config/overload_core/shop.toml` появляется только при `[shop] enabled = true` (если файл
уже есть — он не перезаписывается); выключенные `protect`, `ai_api`, `shop`, `chat_translate` и др.
не запускают фоновые потоки и не создают лишних файлов.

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
enabled = true                   # явный флаг для каждого модуля
bootstrap_admins = []            # ники, проходящие все проверки (первый админ)

[essentials]
enabled = true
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
enabled = true
currency_name = "монет"         # валюта словами, если currency_symbol пустой
currency_symbol = "$"           # символ валюты
symbol_position = "prefix"      # "prefix" ($100.50) или "suffix" (100.50$)

[economy.wealth_tax]
enabled = false                 # опциональный налог на богатство, строго выключен по умолчанию
interval_minutes = 60           # как часто начислять/проверять
exempt_permission = "overload.economy.tax_exempt"

[[economy.wealth_tax.tiers]]    # списывается percent с баланса при превышении min_balance
min_balance = 1000.0
percent = 1.0

[[economy.wealth_tax.tiers]]
min_balance = 10000.0
percent = 2.5

[[economy.wealth_tax.tiers]]
min_balance = 50000.0
percent = 5.0

[menus]
enabled = true                  # /menu (алиас /hub) и обработка кликов виртуальных меню

[shop]
enabled = true
buy_quantity = 1                # начальное количество в окне покупки (кнопки меняют 1..лимит)
sell_quantity = 1               # начальное количество в окне продажи
auto_fix_arbitrage = true       # снижать/отключать продажу при арбитраже крафта (иначе только лог)
tax_percent = 0.0               # опциональный налог магазина, % (0.0 — выключен)
# Каталог магазина: config/overload_core/shop.toml (создаётся из встроенного набора из 315 товаров):
# [[categories]]
# id = "blocks"; title = "Блоки"; icon = "minecraft:stone_bricks"
# items = [ { id = "minecraft:stone", buy_cents = 150, sell_cents = 45 }, ... ]

[auction]
enabled = true
max_listings_per_player = 5     # 0 — без лимита
listing_duration_hours = 48
tax_percent = 5.0               # комиссия с продавца, 0..100
min_price = 1.0
max_price = 1000000.0

[map]
enabled = true
render_interval_ms = 2000       # не чаще одного прохода рендера в этот интервал
max_chunks_per_tick = 2         # сколько грязных чанков пересчитывать за проход
show_players = true             # позиции игроков в /api/v1/map/overlays
hide_unauthenticated = true     # не показывать неавторизованных игроков
default_zoom = 1                # 1 = 16x16 блоков на тайл
tile_storage = "sqlite"         # таблица map_tiles (создаётся лениво)

[map.web]
enabled = true                  # встроенная read-only веб-карта (не стартует при map.enabled = false)
bind = "0.0.0.0:8088"           # LAN: ПК и телефон; 127.0.0.1:8088 — только локально
public_url = ""                 # опционально: кликабельная ссылка в /map
refresh_seconds = 3             # автообновление UI и /api/meta

[chat_filter]
enabled = true
mode = "mask"                   # "mask" | "block" | "log_only"
bypass_permission = "overload.chat.filter_bypass"
blocked_words = ["хуй", "пизд", "бляд", "сука", "fuck", "shit", ...]  # компактный стартовый список
mask_char = "*"

[chat_translate]
enabled = false                 # переводчик строго выключен по умолчанию
provider = "none"               # "none" | "mock" | "libretranslate" | "http"
endpoint = ""                   # например http://127.0.0.1:5000/translate
api_key = ""                    # маскируется в ai_api как ***
timeout_ms = 800
cache_ttl_seconds = 86400
max_length = 200
default_lang = "en"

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
  `player_info`, `get_config`, `lookup_economy`, `investigate_player`, `call_tool(eco_take/display_reload)`;
- `menus` / `shop` / `auction` (Sprint 7): `/menu` и `/hub` открывают меню 9x5 с градиентным
  заголовком `OVERLOAD` и шестью кнопками; клики по декоративным слотам, пустым слотам и инвентарю
  под меню ничего не перемещают (`carried = null`, инвентарь не меняется); «Баланс» вывел
  `» Баланс: $93.00`, «Спавн» закрыл меню и выполнил `/spawn`; `/shop` → «Блоки» → ЛКМ по камню:
  `Куплено: Stone x1 за $10.00. Баланс: $90.00.`, ПКМ: `Продано: Stone x1 за $3.00. Баланс: $93.00.`
  (инвентарь `stone:1` → пусто, в `eco_transactions` записи `shop buy/sell minecraft:stone x1` на
  1000 и 300 центов); `/shop reload` администратором перечитал каталог, `NoPerms` получил отказ
  `overload.shop.admin`; `/ah sell 25.50` снял 5 алмазов из руки и создал лот #1
  (`item_data = {"count":5,"id":"minecraft:diamond"}`, `price_cents = 2550`, срок 48 ч);
  `NoPerms` купил лот из GUI `/ah`: получил 5 алмазов, баланс `$100.00 → $74.50`, `PosTester` —
  `$93.00 → $117.22` (налог 5%: `tax_cents = 128`, `net_cents = 2422`) и уведомление
  `[Аукцион] Ваш лот #1 продан...`; в `eco_transactions` — `withdraw 2550` и `deposit 2422`;
  отказы: цена вне `$1.00..$1000000.00`, `/ah cancel 999` («Лот не найден»), нехватка средств
  (`нужно $5.00, у вас $1.00`, инвентарь и баланс не изменились), покупка своего лота через GUI
  («Это ваш лот...»), шестой активный лот (`Достигнут лимит активных лотов`), пустая рука
  (`Возьмите предмет в основную руку...`); ПКМ по своему лоту в `/ah` и `/ah cancel 5` вернули
  предмет и перевели лоты в `cancelled`/`returned = 1`; после подмены `expires_at` в прошлое тик
  перевёл лоты #3/#4 в `expired`, они пропали из `/ah`, а возврат сработал через «Мои лоты» (клик) и
  `/ah cancel 3` (`returned = 1`, повторно не выдаются); продажа лота #7 при оффлайн-продавце
  зачислила `$4.75` на его баланс с `seller_notified = 0`, а после повторного входа пришло
  уведомление и `seller_notified = 1` (`/bal` — `$121.97`);
- `ai_api` (Sprint 7, временно включённый с токенами `readonly-test` [`read`] и
  `config-only-test` [`config`]): `GET /api/v1/auction/listings` без токена — `401`, с read-токеном —
  `200` (по умолчанию 1 активный лот #2 за `$5.00`; `status=all` — все 7 лотов со статусами
  `sold/cancelled/expired/active`; `status=expired` — #3/#4; `u=PosTester&limit=3` — 3 лота),
  токен без `read` — `403`, `status=weird` — `400`, `POST` — `405`; `/schema` содержит эндпоинт
  `/api/v1/auction/listings` и `config_sections` с `menus`, `shop`, `auction`; `/config` отдаёт новые
  секции и по-прежнему маскирует токены как `***`;
- `shop` (Sprint 7.5): `/shop` открыл 7 категорий (Блоки, Дерево, Руды и металлы, Еда и ферма,
  Дроп мобов, Редстоун и механизмы, Декор и утилиты); «Блоки» — 2 страницы (45 + 11 товаров),
  листание «Вперёд»/«Назад» и возврат к категориям работают; клик по камню открыл окно сделки с
  центром `Stone ×1` и кнопками `−64/−16/−1/+1/+16/+64`, `Покупка ↔ Продажа`, `Купить максимум`,
  `Назад`, `Подтвердить`; кнопки вели `×1 → ×2 → ×18 → ×64 → ×48 → ×1`, подтверждение на `×16`
  купило `Stone x16 за $24.00` (баланс `$500.00 → $476.00`, в инвентаре 16 камня); переключатель
  продажи и `Продать всё` продали те же 16 за `$7.20` (`$476.00 → $483.20`); ПКМ по дубовым доскам
  сразу открыл продажу, `Продать всё` насчитал 70 досок из двух стаков и продал за `$18.90`
  (`$502.10`); при `tax_percent = 5.0` (`/shop reload` применил без рестарта) покупка 10 камня
  вывела `за $15.75 (налог $0.75)`, продажа — `за $4.27 (налог $0.23)`; при подмене в `shop.toml`
  `oak_planks.sell_cents = 5000` `/shop reload` вернул `рецептов проверено — 1721 (нативные рецепты
  Horizon); анти-арбитраж исправил цен — 1`, а в логе появилось
  `shop: анти-арбитраж: minecraft:oak_planks (Oak Planks) — продажа $50.00 -> $0.60 (минимальная
  закупка сырья/крафта: $0.60, источник: minecraft:oak_planks)`; на чистом каталоге — 7 категорий,
  315 товаров, 1721 рецепт, 0 исправлений;
- `wealth_tax` (Sprint 7.5, тестовый конфиг `enabled = true`, `interval_minutes = 1`, один порог
  `50.0 / 10.0%`): после возобновления тиков `Iam_Diamond` `5075 → 4567` (списано 508 центов),
  `NoPerms` `10000 → 9000` (1000 центов), `PosTester` (группа `admin` с `*` → право
  `overload.economy.tax_exempt`) остался `49062`; в `eco_transactions` две записи `withdraw` с
  `reason = 'wealth_tax'`, в `audit_log` — `wealth_tax: accounts=2 total_cents=1508`, в лог сервера —
  `wealth_tax: списано $15.08 с 2 счетов`;
- Sprint 8 (полировка v1.0.0): `cargo test --lib` — 7/7 (нормализация фильтра, защита/восстановление
  меток, группировка 10 игроков на 3 языка, TTL/ошибки кэша, mock/none провайдеры, коды `/lang`);
  чистый `config.toml` — 165 строк/5585 байт с явным `enabled` у всех 14 модулей, `shop.toml`
  создан лениво при `[shop] enabled = true` (7 категорий, 315 товаров), а при `enabled = false`
  не создаётся; существующий `shop.toml` с маркером не перезаписан; `chat_filter`: в `mask`
  `NoPerms` написал `прииивет хуууй мир` → у обоих `прииивет ***** мир` (audit `mode=mask
  matched=[хуй]`), `f.u.c.k this` → `******* this`; `admin` `PosTester` (право
  `overload.chat.filter_bypass` через `*`) прошёл без маски; `block` — `NoPerms` получил
  `Сообщение заблокировано фильтром чата.`, `PosTester` сообщение не получил; `log_only` — сообщение
  доставлено без маски и записано в `audit_log`/лог; заблокированное `fuck [bal]` не ушло в
  перевод; `/lang` без аргумента показал локаль клиента `en` (хук `client_information_updated`),
  `/lang sv` сохранился в `chat_lang`; с `provider = "mock"`: `PosTester` (`/lang ru`) отправил
  `привет [bal] и [pos] и [item]` — он получил оригинал `привет [$500.00] и [⌖ 88, 138, -44] и
  [пустая рука]`, а `NoPerms` (`/lang sv`) — `[mock:sv] привет [$500.00] и [⌖ 88, 138, -44] и
  [пустая рука] [ru]`; повторная отправка пришла из кэша; при недоступном `http://127.0.0.1:9`
  провайдер вернулся оригинал без зависания (~0.7 с с учётом ctl), при `enabled = false` — оригинал
  сразу; `/lang auto` дал `[en]`-пометку, `/lang off` — оригинал без пометки;
- `ai_api` (Sprint 8): слушал только `127.0.0.1:8787`; попытка `bind = "0.0.0.0:8787"` отклонена
  (`not loopback`), порт не открыт; `/schema` и `/config` содержат `chat_filter` и `chat_translate`,
  `chat_translate.api_key` в ответе `***`, реальный ключ на диске сохраняется при PATCH `***` и
  очищается явным `""`; без токена `401`, read-токен на PATCH — `403`, `POST /config` — `405`;
- `map` (Sprint 9): при `[map] enabled = true` таблицы `map_tiles`/`map_hidden` созданы, при
  `enabled = false` (после `DROP TABLE` и перезапуска) не создаются и лишних файлов/потоков нет;
  тайл чанка `(5, -3)` (`minecraft:overworld`) отрендерен (1024 байта RGBA, 512 байт высот);
  `/setblock 90 150 -44 stone` → `version 5 → 6`, `/setblock ... air` → `7`, `/map render` → `8`;
  `/map` показал чанк `(5, -3)`, координаты, `2D-карта: включена • тайлов: N • в очереди: M`,
  ближайшие маркеры и регион; `/map layers` — `system` (1 маркер), `warps` (1), тестовый регистр
  `clans` (0 маркеров, 1 регион `Тестовый клан`, `chunks [[5,-3],[6,-3]]`, meta); `/setspawn` и
  `/setwarp maptest` → `/tp` → повторный `/setwarp maptest` → `/delwarp maptest` обновляли/удаляли
  маркеры `spawn [system]` и `warp:maptest [warps]` в `/api/v1/map/overlays`; `/map hide` записал
  `map_hidden.hidden = 1` и убрал `NoPerms` из `players`, `/map show` вернул; `/map render` от
  `NoPerms` — отказ `overload.map.admin`; `GET /api/v1/map/meta` — 200 (settings, dimensions,
  layers, `tiles.total`), `/api/v1/map/overlays?dim=overworld&layer=warps|clans` — 200 (маркеры/
  регионы/игроки), `/api/v1/map/tile?dim=minecraft:overworld&cx=5&cz=-3` — 200 (`version`,
  `colors_hex` len 2048, `heights` len 256), отсутствующий тайл — `404`, кривые параметры — `400`,
  без токена — `401`, токен без `read` — `403`, `POST /map/meta` — `405`; unit-тест
  `overlay_api_registers_updates_and_removes_markers_and_regions` проверяет
  `register/remove_map_marker/region` и чтение через API.
- `map.web` (Sprint 10): `cargo test --lib` — 11/11 (добавлены `web_ui_is_embedded_and_server_is_get_only`,
  `web_map_link_prefers_public_url_and_explains_unspecified_bind`,
  `query_parsing_decodes_percent_and_ignores_empty_segments`), SHA-256 native == engine
  `fa839e27336141e27f03d6908f1031b09abab30903fe731fc7d4f2f9296990e8`; свежий `config.toml` —
  180 строк с `[map.web]` (`enabled = true`, `bind = "0.0.0.0:8088"`, `public_url = ""`,
  `refresh_seconds = 3`), при дефолтном конфиге открыты `25565` и `0.0.0.0:8088`, `127.0.0.1:8787`
  закрыт; `GET /` — `200 text/html` (offline canvas UI без внешних URL, CSP, `no-store`/`nosniff`),
  `GET /api/meta` — `200` (`dimensions`, `layers`, `tiles_rendered=162`, `revision="162:349"`,
  `refresh_seconds=3`), `GET /api/overlays?dim=minecraft:overworld` — `200` (маркеры `spawn [system]`
  и `warp:market [warps]`, фильтры `dim=overworld`/`layer=warps|system`), `GET /api/tiles?dim=
  minecraft:overworld&min_cx=-4&max_cx=8&min_cz=-12&max_cz=4` — `200` (`99` тайлов, `colors_hex`
  len 2048 и `heights` len 256 побайтно совпали с SQLite, версии совпали; пустое окно — `count=0`),
  `HEAD /` и `HEAD /api/meta` — `200` без тела; с онлайн-`PosTester` `/api/overlays` содержал
  `PosTester` (`authenticated=true`), `/map hide` убрал его из `players` (маркеры остались),
  `/map show` вернул; `/map` в чате показал `Веб-карта: http://<ip>:8088/ (локально:
  http://127.0.0.1:8088/)`, а с `public_url = "http://192.168.1.50:8088/"` (PATCH `ai_api`) —
  `Веб-карта: http://192.168.1.50:8088/`; headless Edge (1280×800) отрисовал тайлы, маркеры,
  игрока и панель слоёв; на `8088` все `/api/v1/*` (`config`, `status`, `schema`, `map/meta`,
  `players/...`) и `/api/config`, `/.env`, `/config.toml` — `404` (в т.ч. с валидным bearer),
  `POST/PATCH/PUT/DELETE/OPTIONS` — `405` (`Allow: GET, HEAD`), неверные параметры `/api/tiles` —
  `400`; `ai_api` на `127.0.0.1:8787` продолжил работать: `/schema` содержит `web_map` и
  `config.map.web`, `/config` — `map.web` и `***` вместо токенов; PATCH `map.web.enabled=false`
  закрыл `8088`, PATCH `enabled=true` открыл снова, PATCH `map.enabled=false` закрыл `8088` и
  `map/meta` вернул `enabled=false`, PATCH `map.enabled=true` вернул `8088`; после перезапуска с
  `map.web.enabled=false` и с `map.enabled=false, map.web.enabled=true` порт `8088` не открывался;
  финальный дефолтный конфиг: `ai_api.enabled=false`, `tokens=[]`, сервер на `25565`, `8088` открыт
  (дефолтная веб-карта), `8787` закрыт.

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
