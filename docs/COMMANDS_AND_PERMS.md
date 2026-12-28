# OverloadCore — команды и права (v1.0.0)

Все проверки идут через `OverloadAPI::has_permission(uuid, node)`: поддержка `*`, `overload.*`,
`prefix.*`, negative-нод (`-node`), наследования групп и весов (старшая группа задаёт префикс).
Консоль сервера считается имеющей все права для административных команд; игровые команды требуют
онлайн-игрока и (кроме `/register`, `/login`, `/changepass`) пройденного `/login`.

Стандартные группы (создаются `perms`): **`default`** (weight 0) — только явные игровые ноды;
**`admin`** (weight 1000) — `*`. В таблицах ниже: `D` — есть у `default`, `A` — есть у `admin`
(через `*`), `—` — ноды нет (выдаётся вручную или через группу).

## Сводная матрица команд

| Модуль | Команда / алиасы | Право | D | A | Примечание |
| --- | --- | --- | --- | --- | --- |
| `auth` | `/register <пароль> <пароль>` | — (до входа) | ✓ | ✓ | регистрация; Argon2id |
| `auth` | `/login <пароль>` | — (до входа) | ✓ | ✓ | вход, снимает блокировки до авторизации |
| `auth` | `/changepass <старый> <новый>` | — (после входа) | ✓ | ✓ | смена пароля |
| `perms` | `/perm group create <name> [weight]` | `overload.perm.admin` | — | ✓ | создание группы |
| `perms` | `/perm group <name> setperm <node>` | `overload.perm.admin` | — | ✓ | `node` или `-node` |
| `perms` | `/perm group <name> setprefix <prefix>` | `overload.perm.admin` | — | ✓ | префикс группы |
| `perms` | `/perm user <player> setgroup <group>` | `overload.perm.admin` | — | ✓ | явная группа игрока |
| `perms` | `/perm user <player> setperm <node>` | `overload.perm.admin` | — | ✓ | пользовательская нода |
| `perms` | `/perm check <player> <node>` | `overload.perm.admin` | — | ✓ | проверка эффективного права |
| `economy` | `/bal [player]`, `/balance [player]` | — | ✓ | ✓ | свой баланс; чужой — по нику |
| `economy` | `/pay <player> <amount>` | — | ✓ | ✓ | атомарный перевод, целые центы |
| `economy` | `/eco give <player> <amount>` | `overload.economy.admin` | — | ✓ | начисление |
| `economy` | `/eco take <player> <amount>` | `overload.economy.admin` | — | ✓ | списание |
| `economy` | `/eco set <player> <amount>` | `overload.economy.admin` | — | ✓ | установка баланса |
| `economy` | `/baltop` | — | ✓ | ✓ | топ балансов |
| `essentials` | `/spawn` | `overload.essentials.spawn` | ✓ | ✓ | телепорт на спавн |
| `essentials` | `/setspawn` | `overload.essentials.setspawn` | — | ✓ | установить спавн (обновляет маркер `spawn`) |
| `essentials` | `/sethome [name]` | `overload.essentials.sethome` | ✓ | ✓ | лимит `max_homes` (3); обход `overload.essentials.homes.unlimited` |
| `essentials` | `/home [name]` | `overload.essentials.home` | ✓ | ✓ | дом по имени или основной |
| `essentials` | `/delhome <name>` | `overload.essentials.delhome` | ✓ | ✓ | удалить дом |
| `essentials` | `/homes` | `overload.essentials.homes` | ✓ | ✓ | список домов |
| `essentials` | `/warp <name>` | `overload.essentials.warp` | ✓ | ✓ | телепорт на варп |
| `essentials` | `/warps` | `overload.essentials.warps` | ✓ | ✓ | список варпов |
| `essentials` | `/setwarp <name>` | `overload.essentials.warp.admin` | — | ✓ | создать/обновить варп (маркер `warp:<name>`) |
| `essentials` | `/delwarp <name>` | `overload.essentials.warp.admin` | — | ✓ | удалить варп и его маркер |
| `essentials` | `/tpa <player>` | `overload.essentials.tpa` | ✓ | ✓ | запрос телепорта |
| `essentials` | `/tpaccept` | `overload.essentials.tpaccept` | ✓ | ✓ | принять запрос |
| `essentials` | `/tpdeny` | `overload.essentials.tpdeny` | ✓ | ✓ | отклонить запрос |
| `essentials` | `/msg <player> <text>`, `/w <player> <text>`, `/tell <player> <text>` | `overload.essentials.msg` | ✓ | ✓ | ЛС; vanilla-корни заменены |
| `protect` | `/co i`, `/co inspect` + клик по блоку | `overload.protect.inspect` (или `overload.protect.admin`) | — | ✓ | последние записи блока |
| `protect` | `/co lookup [u:ник] [t:10m] [r:10] [x,y,z] [dim]` | `overload.protect.lookup` (или `.admin`) | — | ✓ | поиск изменений |
| `protect` | `/co rollback [фильтры]` | `overload.protect.rollback` (или `.admin`) | — | ✓ | откат с `rolled_back = 1` |
| `protect` | `/co restore [фильтры]` | `overload.protect.rollback` (или `.admin`) | — | ✓ | восстановление откатанного |
| `display` | `/sb`, `/sidebar`, `/scoreboard` | — | ✓ | ✓ | скрыть/показать sidebar себе |
| `display` | `/tab reload` | `overload.display.admin` | — | ✓ | перечитать `[display]` (Tab/sidebar/чат) |
| `display` | `/display reload` | `overload.display.admin` | — | ✓ | то же, что `/tab reload` |
| `menus` | `/menu`, `/hub` | `overload.menus.use` | ✓ | ✓ | открыть GUI-хаб |
| `shop` | `/shop` | `overload.shop.use` | ✓ | ✓ | категории и GUI сделки |
| `shop` | `/shop reload` | `overload.shop.admin` | — | ✓ | перечитать `shop.toml` |
| `auction` | `/ah` | `overload.auction.use` | ✓ | ✓ | лоты (активные/мои) |
| `auction` | `/ah sell <price>` | `overload.auction.sell` | ✓ | ✓ | выставить предмет в руке |
| `auction` | `/ah cancel <id>` | `overload.auction.use` или `overload.auction.sell` | ✓ | ✓ | снять активный лот / забрать истёкший |
| `map` | `/map` | `overload.map.use` | ✓ | ✓ | чанк/координаты, статус, ссылка на веб-карту, ближайшие маркеры/регионы |
| `map` | `/map layers` | `overload.map.use` | ✓ | ✓ | активные слои и число маркеров/регионов |
| `map` | `/map hide` / `/map show` | `overload.map.privacy` | ✓ | ✓ | скрыть/показать себя в `players` (SQLite `map_hidden`, веб-карта и `ai_api`) |
| `map` | `/map render` | `overload.map.admin` | — | ✓ | приоритетный перерендер текущего чанка |
| `chat_translate` | `/lang [code]` | `overload.chat.lang` | ✓ | ✓ | `lang`/`auto`/`off`; без аргумента — текущий язык |
| `chat_filter` | — | `overload.chat.filter_bypass` | — | ✓ | обход маскировки/блокировки чата (`*` у `admin`) |
| `ai_api` | HTTP `/api/v1/*` | Bearer-токены + scopes | — | — | не игровая команда; loopback-only |

Примечания:

- `/eco`, `/perm`, `/setspawn`, `/setwarp`, `/delwarp`, `/co`, `/shop reload`, `/tab reload`,
  `/display reload` скрыты из подсказок/дерева команд у игроков без соответствующих нод
  (`display::player_commands_sent`/`tab_complete`); после `/login` и мутаций прав дерево
  пересылается заново (`resync_command_tree_*`).
- `/sb` не требует права; доступна только игроку и не работает при `display.sidebar_enabled = false`.
- `/bal <player>` намеренно доступен всем авторизованным (публичный баланс); при необходимости
  закройте его своей группой/нодой на уровне форка.

## Полный список прав (нод)

| Нода | Модуль | Назначение | `default` | `admin` |
| --- | --- | --- | --- | --- |
| `*` | все | все права | — | ✓ |
| `overload.perm.admin` | `perms` | `/perm ...` | — | ✓ |
| `overload.economy.admin` | `economy` | `/eco give|take|set` | — | ✓ |
| `overload.economy.tax_exempt` | `economy` | не облагается wealth tax | — | ✓ |
| `overload.essentials.spawn` | `essentials` | `/spawn` | ✓ | ✓ |
| `overload.essentials.setspawn` | `essentials` | `/setspawn` | — | ✓ |
| `overload.essentials.sethome` | `essentials` | `/sethome` | ✓ | ✓ |
| `overload.essentials.home` | `essentials` | `/home` | ✓ | ✓ |
| `overload.essentials.delhome` | `essentials` | `/delhome` | ✓ | ✓ |
| `overload.essentials.homes` | `essentials` | `/homes` | ✓ | ✓ |
| `overload.essentials.homes.unlimited` | `essentials` | без лимита `max_homes` | — | ✓ |
| `overload.essentials.warp` | `essentials` | `/warp` | ✓ | ✓ |
| `overload.essentials.warps` | `essentials` | `/warps` | ✓ | ✓ |
| `overload.essentials.warp.admin` | `essentials` | `/setwarp`, `/delwarp` | — | ✓ |
| `overload.essentials.tpa` / `.tpaccept` / `.tpdeny` | `essentials` | `/tpa`, `/tpaccept`, `/tpdeny` | ✓ | ✓ |
| `overload.essentials.msg` | `essentials` | `/msg`, `/w`, `/tell` | ✓ | ✓ |
| `overload.essentials.cooldown.bypass` | `essentials` | без кулдауна телепортов | — | ✓ |
| `overload.protect.admin` | `protect` | все `/co`-операции | — | ✓ |
| `overload.protect.inspect` | `protect` | `/co i`, `/co inspect` | — | ✓ |
| `overload.protect.lookup` | `protect` | `/co lookup` | — | ✓ |
| `overload.protect.rollback` | `protect` | `/co rollback`, `/co restore` | — | ✓ |
| `overload.display.admin` | `display` | `/tab reload`, `/display reload` | — | ✓ |
| `overload.menus.use` | `menus` | `/menu`, `/hub` | ✓ | ✓ |
| `overload.shop.use` | `shop` | `/shop`, GUI-сделки | ✓ | ✓ |
| `overload.shop.admin` | `shop` | `/shop reload` | — | ✓ |
| `overload.auction.use` | `auction` | `/ah`, `/ah cancel` | ✓ | ✓ |
| `overload.auction.sell` | `auction` | `/ah sell` | ✓ | ✓ |
| `overload.map.use` | `map` | `/map`, `/map layers` | ✓ | ✓ |
| `overload.map.privacy` | `map` | `/map hide`, `/map show` | ✓ | ✓ |
| `overload.map.admin` | `map` | `/map render` | — | ✓ |
| `overload.chat.lang` | `chat_translate` | `/lang` | ✓ | ✓ |
| `overload.chat.filter_bypass` | `chat_filter` | обход фильтра чата (имя настраивается `bypass_permission`) | — | ✓ |

## HTTP-скоупы `ai_api` (вместо игровых прав)

| Scope | Эндпоинты |
| --- | --- |
| `read` | `GET /api/v1/schema`, `/status`, `/players/<name>`, `/config`, `/auction/listings`, `/map/meta`, `/map/overlays`, `/map/tile` |
| `investigate` | `GET /api/v1/logs/protect`, `/logs/economy`, `/investigate` |
| `config` | `PATCH /api/v1/config` |
| `actions` | `POST /api/v1/tools/<tool>` |

Токены задаются в `[[ai_api.tokens]]` (`name`, `token`, `scopes`); без токена — `401`, без нужного
скоупа — `403`. В веб-карте (`map.web`) прав/токенов нет: только `GET`/`HEAD` на чтение
`/`, `/api/meta`, `/api/overlays`, `/api/tiles`.

## Примеры выдачи прав

```text
# группе vip — варпы и дома без лимита
/perm group create vip 50
/perm group vip setperm overload.essentials.warp
/perm group vip setperm overload.essentials.warps
/perm group vip setperm overload.essentials.homes.unlimited

# игроку — модератор блока
/perm user Moderator setgroup admin        # полный доступ
# или точечно:
/perm user Helper setperm overload.protect.inspect
/perm user Helper setperm overload.protect.lookup
/perm user Helper setperm overload.protect.rollback

# проверить эффективное право
/perm check Helper overload.protect.rollback
```

## v1.0.1 additions

- /locale [code] (alias /language) - set personal UI/system locale (en/u).
  Node: overload.locale.use. Console prints usage.
- /overload update check - force GitHub Releases check, show current vs latest + changelog summary.
  /overload update (or pply) - download + verify SHA-256, backup, stage .pending, helper script.
  Node: overload.admin.update (console allowed).
