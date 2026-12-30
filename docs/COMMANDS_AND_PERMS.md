# OverloadCore — commands and permissions (v1.0.1)

Permission evaluation uses `OverloadAPI::has_permission(uuid, node)`: supports `*`, `overload.*`,
`prefix.*`, negative nodes (`-node`) and weight inheritance (admin group has `*`). Console bypasses
checks. Unauthenticated players are gated to `/register`, `/login`, `/changepass` until they log in.

Default groups (seeded by `perms`): **`default`** (weight 0) — basic user nodes; **`admin`** (weight 1000) —
`*`. In the tables below: `D` = default, `A` = admin, `—` = not granted.

## Commands by module

| Module | Command / usage | Permission | D | A | Notes |
| --- | --- | --- | --- | --- | --- |
| `auth` | `/register <password> <confirm>` | — (pre-auth) | — | — | Argon2id |
| `auth` | `/login <password>` | — (pre-auth) | — | — | Lockout after repeated failures |
| `auth` | `/changepass <old> <new>` | — (authenticated) | — | — | Requires login |
| `perms` | `/perm group create <name> [weight]` | `overload.perm.admin` | — | ✓ | |
| `perms` | `/perm group <name> setperm <node>` | `overload.perm.admin` | — | ✓ | `node` or `-node` |
| `perms` | `/perm group <name> setprefix <prefix>` | `overload.perm.admin` | — | ✓ | |
| `perms` | `/perm user <player> setgroup <group>` | `overload.perm.admin` | — | ✓ | |
| `perms` | `/perm user <player> setperm <node>` | `overload.perm.admin` | — | ✓ | Per-user override |
| `perms` | `/perm check <player> <node>` | `overload.perm.admin` | — | ✓ | Debug effective permission |
| `economy` | `/bal [player]`, `/balance [player]` | — | ✓ | ✓ | Read own or others' balance |
| `economy` | `/pay <player> <amount>` | — | ✓ | ✓ | Transfer integer cents |
| `economy` | `/eco give <player> <amount>` | `overload.economy.admin` | — | ✓ | |
| `economy` | `/eco take <player> <amount>` | `overload.economy.admin` | — | ✓ | |
| `economy` | `/eco set <player> <amount>` | `overload.economy.admin` | — | ✓ | Set absolute balance |
| `economy` | `/baltop` | — | ✓ | ✓ | Top balances |
| `essentials` | `/spawn` | `overload.essentials.spawn` | ✓ | ✓ | |
| `essentials` | `/setspawn` | `overload.essentials.setspawn` | — | ✓ | Sets `spawn` (map overlay) |
| `essentials` | `/sethome [name]` | `overload.essentials.sethome` | ✓ | ✓ | Max 3 homes; bypass with `homes.unlimited` |
| `essentials` | `/home [name]` | `overload.essentials.home` | ✓ | ✓ | |
| `essentials` | `/delhome <name>` | `overload.essentials.delhome` | ✓ | ✓ | |
| `essentials` | `/homes` | `overload.essentials.homes` | ✓ | ✓ | |
| `essentials` | `/warp <name>` | `overload.essentials.warp` | ✓ | ✓ | |
| `essentials` | `/warps` | `overload.essentials.warps` | ✓ | ✓ | |
| `essentials` | `/setwarp <name>` | `overload.essentials.warp.admin` | — | ✓ | Creates `warp:<name>` overlay |
| `essentials` | `/delwarp <name>` | `overload.essentials.warp.admin` | — | ✓ | Removes warp + overlay |
| `essentials` | `/tpa <player>` | `overload.essentials.tpa` | ✓ | ✓ | Teleport request |
| `essentials` | `/tpaccept` | `overload.essentials.tpaccept` | ✓ | ✓ | |
| `essentials` | `/tpdeny` | `overload.essentials.tpdeny` | ✓ | ✓ | |
| `essentials` | `/msg <player> <text>`, `/w`, `/tell` | `overload.essentials.msg` | ✓ | ✓ | Replaces vanilla roots |
| `protect` | `/co i`, `/co inspect` + click inspect | `overload.protect.inspect` (or `.admin`) | — | ✓ | Shows block/container history |
| `protect` | `/co lookup [u:player] [t:10m] [r:10] [x,y,z] [dim]` | `overload.protect.lookup` (or `.admin`) | — | ✓ | |
| `protect` | `/co rollback [filters]` | `overload.protect.rollback` (or `.admin`) | — | ✓ | Marks rows `rolled_back = 1` |
| `protect` | `/co restore [filters]` | `overload.protect.rollback` (or `.admin`) | — | ✓ | Restores rolled-back rows |
| `display` | `/sb`, `/sidebar`, `/scoreboard` | — | ✓ | ✓ | Toggle per-player sidebar |
| `display` | `/tab reload` | `overload.display.admin` | — | ✓ | Reloads `[display]` (Tab/sidebar/chat) |
| `display` | `/display reload` | `overload.display.admin` | — | ✓ | Same as `/tab reload` |
| `menus` | `/menu`, `/hub` | `overload.menus.use` | ✓ | ✓ | Opens GUI hub |
| `shop` | `/shop` | `overload.shop.use` | ✓ | ✓ | Catalog GUI + trade view |
| `shop` | `/shop reload` | `overload.shop.admin` | — | ✓ | Reloads `shop.toml` |
| `auction` | `/ah` | `overload.auction.use` | ✓ | ✓ | Listings (paginated) |
| `auction` | `/ah sell <price>` | `overload.auction.sell` | ✓ | ✓ | Creates listing |
| `auction` | `/ah cancel <id>` | `overload.auction.use` (or `.sell`) | ✓ | ✓ | Cancel own / any (admin) |
| `map` | `/map` | `overload.map.use` | ✓ | ✓ | Info, overlays, spawn |
| `map` | `/map layers` | `overload.map.use` | ✓ | ✓ | Toggle layers |
| `map` | `/map hide` / `/map show` | `overload.map.privacy` | ✓ | ✓ | Hide from `players` overlay |
| `map` | `/map render` | `overload.map.admin` | — | ✓ | Force re-render dirty chunks |
| `chat_translate` | `/lang [code]` | `overload.chat.lang` | ✓ | ✓ | `lang`/`auto`/`off` |
| `chat_filter` | (none) | `overload.chat.filter_bypass` | — | ✓ | Bypasses filter (`*` for admin) |
| `locale` | `/locale [code]`, `/language [code]` | `overload.locale.use` | ✓ | ✓ | Personal UI/system locale (en/ru) |
| `updates` | `/overload update check` | `overload.admin.update` (console allowed) | — | ✓ | Force GitHub Releases check |
| `updates` | `/overload update` (or `apply`) | `overload.admin.update` (console allowed) | — | ✓ | Download + verify SHA-256, backup, stage |
| `ai_api` | HTTP `/api/v1/*` | Bearer token + scopes | — | — | Loopback only |

Notes:

- `/eco`, `/perm`, `/setspawn`, `/setwarp`, `/delwarp`, `/co`, `/shop reload`, `/tab reload`,
  `/display reload` are hidden from the command tree for players without the relevant permission
  (`display::player_commands_sent`/`tab_complete`); the tree is resynced after `/login` and on
  permission changes (`resync_command_tree_*`).
- `/sb` is always available; sidebar can be disabled globally via `display.sidebar_enabled = false`.
- `/bal <player>` requires the target to be online or cached (resolved via `OverloadAPI::resolve_player`).

## Permission nodes (full list)

| Node | Module | Purpose | `default` | `admin` |
| --- | --- | --- | --- | --- |
| `*` | (all) | All permissions | — | ✓ |
| `overload.perm.admin` | `perms` | `/perm ...` | — | ✓ |
| `overload.economy.admin` | `economy` | `/eco give\|take\|set` | — | ✓ |
| `overload.economy.tax_exempt` | `economy` | Exempt from wealth tax | — | ✓ |
| `overload.essentials.spawn` | `essentials` | `/spawn` | ✓ | ✓ |
| `overload.essentials.setspawn` | `essentials` | `/setspawn` | — | ✓ |
| `overload.essentials.sethome` | `essentials` | `/sethome` | ✓ | ✓ |
| `overload.essentials.home` | `essentials` | `/home` | ✓ | ✓ |
| `overload.essentials.delhome` | `essentials` | `/delhome` | ✓ | ✓ |
| `overload.essentials.homes` | `essentials` | `/homes` | ✓ | ✓ |
| `overload.essentials.homes.unlimited` | `essentials` | Bypass `max_homes` | — | ✓ |
| `overload.essentials.warp` | `essentials` | `/warp` | ✓ | ✓ |
| `overload.essentials.warps` | `essentials` | `/warps` | ✓ | ✓ |
| `overload.essentials.warp.admin` | `essentials` | `/setwarp`, `/delwarp` | — | ✓ |
| `overload.essentials.tpa` / `.tpaccept` / `.tpdeny` | `essentials` | `/tpa`, `/tpaccept`, `/tpdeny` | ✓ | ✓ |
| `overload.essentials.msg` | `essentials` | `/msg`, `/w`, `/tell` | ✓ | ✓ |
| `overload.essentials.cooldown.bypass` | `essentials` | Bypass teleport cooldown | — | ✓ |
| `overload.protect.admin` | `protect` | All `/co` actions | — | ✓ |
| `overload.protect.inspect` | `protect` | `/co i`, `/co inspect` | — | ✓ |
| `overload.protect.lookup` | `protect` | `/co lookup` | — | ✓ |
| `overload.protect.rollback` | `protect` | `/co rollback`, `/co restore` | — | ✓ |
| `overload.display.admin` | `display` | `/tab reload`, `/display reload` | — | ✓ |
| `overload.menus.use` | `menus` | `/menu`, `/hub` | ✓ | ✓ |
| `overload.shop.use` | `shop` | `/shop`, trade GUI | ✓ | ✓ |
| `overload.shop.admin` | `shop` | `/shop reload` | — | ✓ |
| `overload.auction.use` | `auction` | `/ah`, `/ah cancel` | ✓ | ✓ |
| `overload.auction.sell` | `auction` | `/ah sell` | ✓ | ✓ |
| `overload.map.use` | `map` | `/map`, `/map layers` | ✓ | ✓ |
| `overload.map.privacy` | `map` | `/map hide`, `/map show` | ✓ | ✓ |
| `overload.map.admin` | `map` | `/map render` | — | ✓ |
| `overload.chat.lang` | `chat_translate` | `/lang` | ✓ | ✓ |
| `overload.chat.filter_bypass` | `chat_filter` | Bypass chat filter (default `bypass_permission`) | — | ✓ |
| `overload.locale.use` | `locale` | `/locale`, `/language` | ✓ | ✓ |
| `overload.admin.update` | `updates` | `/overload update` (console allowed) | — | ✓ |

## HTTP endpoints (`ai_api`)

| Scope | Endpoints |
| --- | --- |
| `read` | `GET /api/v1/schema`, `/status`, `/players/<name>`, `/config`, `/auction/listings`, `/map/meta`, `/map/overlays`, `/map/tile` |
| `investigate` | `GET /api/v1/logs/protect`, `/logs/economy`, `/investigate` |
| `config` | `PATCH /api/v1/config` |
| `actions` | `POST /api/v1/tools/<tool>` |

Tokens are configured in `[[ai_api.tokens]]` (`name`, `token`, `scopes`); missing token → `401`,
missing scope → `403`. The web map (`map.web`) has no auth: only `GET`/`HEAD` on `/`, `/api/meta`,
`/api/overlays`, `/api/tiles`.

## Example: granting rights

```text
# Create a vip group with a few extra rights
/perm group create vip 50
/perm group vip setperm overload.essentials.warp
/perm group vip setperm overload.essentials.warps
/perm group vip setperm overload.essentials.homes.unlimited

# Promote a player to admin group
/perm user Moderator setgroup admin
# Or grant specific nodes:
/perm user Helper setperm overload.protect.inspect
/perm user Helper setperm overload.protect.lookup
/perm user Helper setperm overload.protect.rollback

# Check effective permission
/perm check Helper overload.protect.rollback
```
## v1.1.0 additions

- /pregen start <radius> [square|circle] [dim] - start spiral pre-generation (node overload.admin.pregen).
- /pregen pause / esume / cancel / status - control and inspect progress (%, chunks/s, ETA).
- /map backfill (alias /map fullrender) - enqueue already-loaded chunks for rendering (low priority).

## v1.1.1 additions

- /map backfill disk [radius] [--force] - safe disk backfill via read_saved_chunk (no chunk loading).
- /map backfill status|pause|resume|cancel - control and inspect progress.
- [map.backfill]: batch_size, min_tps_threshold, pause_if_players_online.

## Admin module (v1.4.0)

Existing break-glass and audit commands plus new sudo/step-up commands:

- `/admin breakglass on|off`, `/admin audit [limit]`, `/admin role <player>`.
- `/admin sudo set <password>` — set the separate admin sudo password (owner/console only).
- `/admin sudo <password|totp>` / `/admin unlock <password>` — open a temporary sudo session.
- `/admin lock` — clear the active sudo session.
- `/admin sudo totp setup|<code>` — TOTP setup / verify.

Critical commands (`/perm`, `/eco`, `/co rollback`, `/admin breakglass`, `/rp reload`) require
an active sudo session when `[security] require_admin_sudo = true`. All sudo input is masked
in audit logs.

| Command | Permission | Notes |
| --- | --- | --- |
| /admin audit [limit] | overload.admin.admin | Recent admin audit entries |
| /admin breakglass on|off | owner only | Explicit bypass with TTL |
| /admin role <player> | overload.admin.mod | Role check |


## Resourcepack module (v1.4.0)

| Command | Permission | Notes |
| --- | --- | --- |
| /rp status | overload.admin.mod | Version, SHA-1, URL, status |
| /rp reload | overload.admin.admin | Recompute SHA-1, audit |

