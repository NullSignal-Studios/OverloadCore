# OverloadCore — configuration guide (v1.0.1)

## Files and ownership

| File | Purpose | Notes |
| --- | --- | --- |
| `config/overload_core/config.toml` | Main config (Horizon gives each mod its own folder `config/<mod id>/`) | Parsed by `src/core/config.rs`; on a parse error the server falls back to defaults **without** overwriting the file |
| `config/overload_core/shop.toml` | Created only when `shop.enabled = true` | Default catalog embedded in `src/modules/shop/default_shop.toml` (7 categories, 315 items); never overwritten if it exists |
| `horizon-mod-data/overload_core/overload_core.db` | SQLite storage (WAL) | Tables created lazily in `Database::open`; `map_tiles`/`map_hidden` only when `map.enabled = true` (`ensure_map_tables`) |
| Map overlays | In-memory only | `spawn` and `warp:*` are republished on enable |

General rules:

- Every module has an `enabled` flag (plus nested ones: `map.web.enabled`, `economy.wealth_tax.enabled`,
  `antigrief.*.enabled`, `display.*_enabled`).
- Disabled modules start no background work: `protect` writer, `ai_api` HTTP, `map.web` HTTP, `shop`
  catalog loader, `chat-translate` workers. `map.enabled = false` keeps the web map down even if
  `map.web.enabled = true`.
- `ai_api` and `map.web` are isolated: `ai_api` is loopback only with bearer tokens; `map.web` is
  read-only (`GET`/`HEAD`), no `/api/v1/*`, loopback by default.
- Secrets (`ai_api.tokens[*].token`, `chat_translate.api_key`) are masked as `***` on read:
  `ai_api`; a masked value in `PATCH /config` keeps the existing secret.
- `PATCH /api/v1/config` validates JSON, saves `config.toml` (without touching `ai_api.tokens`) and
  hot-reloads modules (idle/restart behavior for `map.web`/`map` and reload of `shop`).

Release-safe defaults (see `docs/templates/config.toml`):

- `ai_api.enabled = false`, `tokens = []`, `bind = "127.0.0.1:8787"`;
- `chat_translate.enabled = false`, `api_key = ""`;
- `economy.wealth_tax.enabled = false`;
- `map.web.bind = "127.0.0.1:8088"`, `public_url = ""`;
- `perms.bootstrap_admins = []`.

Templates in `docs/templates/` are the source of truth; `config.toml` is generated at runtime.

## Section reference (15 modules)

### Top level

| Key | Default | Notes |
| --- | --- | --- |
| `log_events` | `true` | Record module events into `audit_log` |
| `locale` | `"en"` | Default locale for console/logs/system messages and new players (`en`/`ru`) |

### `[auth]` — authentication and login

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Enable auth module |
| `login_timeout_secs` | `60` | Timeout before an unauthenticated session is kicked |
| `min_password_len` / `max_password_len` | `6` / `64` | Password length bounds |
| `max_login_attempts` | `5` | Failures before lockout |
| `failure_window_secs` | `300` | Window for counting failures |
| `lockout_secs` | `60` | Lockout duration |
| `messages.*` | built-in | Customizable messages with `{min}`, `{max}`, `{left}`, `{seconds}` |

Passwords are stored as Argon2id hashes in `auth_users`; hashes never leave the DB.

### `[antibot]` — connection/session limits

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `max_connections_per_minute` | `20` | Per-IP connection rate |
| `max_sessions_per_ip` | `3` | Concurrent sessions per IP |
| `window_secs` | `60` | Rate window |
| `block_duration_secs` | `600` | Temporary IP block |
| `whitelist` | loopback + private LAN CIDRs | IP/CIDR bypass |
| `messages.*` | built-in | |

### `[antigrief]` — rate limits

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Master switch |
| `chat.enabled` / `max_messages` / `window_secs` | `true` / `4` / `5` | Chat rate limit |
| `commands.enabled` / `max_commands` / `window_secs` | `true` / `8` / `5` | Command rate limit |
| `packets.enabled` / `max_packets_per_second` | `true` / `400` | Packet rate limit |
| `clicks.enabled` / `max_clicks_per_second` | `true` / `12` | Click rate limit (50ms debounce) |

### `[perms]` — permissions and groups

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Seed groups/nodes |
| `bootstrap_admins` | `[]` | Nicks granted `admin` on first enable (empty = no auto-admin) |

### `[admin]` — roles and break-glass (v1.4.0)

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Master switch |
| `owners` | `[]` | Explicit owner identifiers (names or UUIDs); only owners may use break-glass |
| `console_owner` | `false` | Treat server console/RCON as owner (must be explicit) |
| `break_glass_ttl_secs` | `300` | Break-glass duration (0 = disabled) |
| `audit_destination` | `"sqlite"` | `"sqlite"` or `"file"` |
| `audit_file` | `"admin_audit.log"` | Used when destination = `"file"` |
| `mask_secrets` | `true` | Mask passwords/tokens/api keys in audit args |
| `security_mode` | `"strict"` | `"relaxed"` or `"strict"` |
| `enforce_roles` | `true` | Enforce role checks (relaxed disables) |
| `require_break_glass` | `true` | Require break-glass for bypass |
| `audit_enabled` | `true` | Write admin audit records |

Commands: `/admin audit [limit]`, `/admin breakglass on|off`, `/admin role <player>`.

### `[resourcepack]` — resource pack metadata (v1.4.0)

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | Master switch |
| `url` | `""` | Pack download URL |
| `local_path` | `""` | Optional path for SHA-1 computation |
| `version` | `"1.0.0"` | Pack version/identifier |
| `required` | `false` | If true, client must accept |
| `fallback_message` | `"Resource pack failed to load; continuing without it."` | Shown on failure |
| `sha1` | `""` | Optional SHA-1 override (hex, 40 chars) |
| `enforce_roles` | `true` | Enforce role checks (relaxed disables) |

Commands: `/rp status`, `/rp reload`.

### `[essentials]` — spawn, homes, warps, tpa, msg

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `max_homes` | `3` | Per-player home limit (bypass with `homes.unlimited`) |
| `tpa_timeout_secs` | `60` | TPA request expiry |
| `teleport_cooldown_secs` | `5` | Teleport cooldown (bypass with `cooldown.bypass`) |

Teleport destinations (spawn/warp) are persisted in SQLite.

### `[protect]` — CoreProtect-like logging

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `retention_days` | `14` | `co_logs` retention |
| `batch_interval_ms` | `500` | Writer flush interval (or 100 rows) |
| `default_radius` | `10` | Default lookup radius |
| `max_radius` | `50` | Max lookup radius |

### `[display]` — Tab, sidebar, chat

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `update_interval_ms` | `1000` | Tab/sidebar refresh |
| `tab_enabled` | `true` | Tab header/footer |
| `sidebar_enabled` | `true` | Sidebar |
| `chat_enabled` | `true` | Chat formatting |
| `tab_header` / `tab_footer` / `tab_player_format` | built-in (gradient) | Placeholders `%online%`, `%tps%`, `%balance%`, `%ping%`, `%prefix%`, `%player%` |
| `sidebar_title` / `sidebar_lines` | built-in | `%player%`, `%group%`, `%balance%`, `%online%`, `%world%`, `%x%`, `%y%`, `%z%` |
| `chat_format` | built-in | Chat format string |

### `[economy]` — currency and wealth tax

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `currency_name` | `Dollar` | Used by `format_balance` |
| `currency_symbol` | `$` | |
| `symbol_position` | `prefix` | `prefix` (`$100.50`) or `suffix` (`100.50$`) |
| `[economy.wealth_tax] enabled` | `false` | Optional progressive tax |
| `interval_minutes` | `60` | Tax interval |
| `exempt_permission` | `overload.economy.tax_exempt` | Exempt players |
| `tiers` | `1000 → 1%`, `10000 → 2.5%`, `50000 → 5%` | `min_balance` and `percent` |

Balances are integer cents `i64`; mutations via `withdraw(reason="wealth_tax")`.

### `[menus]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | `/menu` (`/hub`) and chest GUI |

### `[shop]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | Creates `shop.toml` lazily |
| `buy_quantity` / `sell_quantity` | `1` / `1` | Default trade quantities |
| `auto_fix_arbitrage` | `true` | Auto-lower `sell_cents` if craft arbitrage detected |
| `tax_percent` | `0.0` | Shop tax % |

Catalog schema in `shop.toml`: `[[categories]]` with `id`, `title`, `icon`, `items = [{ id, buy_cents, sell_cents }]`;
`sell_cents < buy_cents` is enforced by craft-guard.

### `[auction]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | `/ah` |
| `max_listings_per_player` | `5` | `0` = unlimited |
| `listing_duration_hours` | `48` | Listing expiry |
| `tax_percent` | `5.0` | Commission on sale |
| `min_price` / `max_price` | `1.0` / `1000000.0` | Price bounds (in currency units) |

### `[map]` and `[map.web]`

| Key | Default | Notes |
| --- | --- | --- |
| `[map] enabled` | `true` | 2D map; `false` skips `map_tiles`/`map_hidden` and web map |
| `render_interval_ms` | `2000` | Tile render tick interval |
| `max_chunks_per_tick` | `2` | Chunks rendered per tick |
| `show_players` | `true` | Show players on overlays |
| `hide_unauthenticated` | `true` | Hide unauthenticated players |
| `default_zoom` | `1` | Default web map zoom |
| `tile_storage` | `sqlite` | Tile storage backend |
| `[map.web] enabled` | `true` | Read-only web map (requires `map.enabled`) |
| `map.web.bind` | `127.0.0.1:8088` | Loopback by default; `0.0.0.0:8088` for LAN |
| `map.web.public_url` | `""` | Public URL printed by `/map` |
| `map.web.refresh_seconds` | `3` | UI refresh interval (1..300) |

### `[chat_filter]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `true` | |
| `mode` | `mask` | `mask` / `block` / `log_only` |
| `bypass_permission` | `overload.chat.filter_bypass` | |
| `blocked_words` | built-in list | Normalized: case, `ё→е`, leet, repeat collapse |
| `mask_char` | `*` | |

### `[chat_translate]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | Disabled by default |
| `provider` | `none` | `none` / `mock` / `libretranslate` / `http` |
| `endpoint` | `""` | Plain `http://` URL |
| `api_key` | `""` | Masked in `ai_api` |
| `timeout_ms` | `800` | Request timeout |
| `cache_ttl_seconds` | `86400` | Translation cache TTL |
| `max_length` | `200` | Max message length to translate |
| `default_lang` | `en` | Fallback language |

### `[ai_api]`

| Key | Default | Notes |
| --- | --- | --- |
| `enabled` | `false` | Loopback Control Plane |
| `bind` | `127.0.0.1:8787` | Loopback only; non-loopback rejected |
| `max_limit` | `200` | Upper bound for `limit` in queries |
| `tokens` | `[]` | `[[ai_api.tokens]]` with `name`, `token`, `scopes`, `revoked`, `rate_limit_per_minute`. Scopes: `read`, `investigate`, `config`, `actions` (legacy) or `read:status`, `read:map`, `admin:moderate`, `admin:override`. `admin:override` must be granted explicitly. |
| `security_mode` | `"strict"` | `"relaxed"` or `"strict"` |
| `enforce_scopes` | `true` | Enforce scope checks (relaxed disables) |
| `rate_limit_enabled` | `true` | Enable per-token rate limits |
| `audit_enabled` | `true` | Write ai_api audit records |

Notes:
- Tokens are stored in plaintext in `config.toml` (masked only on read); keep file permissions strict.
- Runtime revoke/rotate is in-memory only and resets on restart (persist via config for durability).

### `[updates]` (v1.0.1)

| Key | Default | Notes |
| --- | --- | --- |
| `check_enabled` | `true` | Background GitHub Releases check |
| `repo` | `djaleeecx/OverloadCore` | `owner/name` |
| `channel` | `stable` | `stable` / `prerelease` |
| `check_interval_hours` | `12` | Check interval |
| `notify_admins_on_join` | `true` | Notify `overload.admin.update` holders on join |

## Default groups (seeded)

Seeded by `[perms]` on first enable (`INSERT OR IGNORE`):

| Group | Weight | Nodes |
| --- | --- | --- |
| `default` | `0` | `overload.essentials.spawn`, `.home`, `.sethome`, `.delhome`, `.homes`, `.warp`, `.warps`, `.tpa`, `.tpaccept`, `.tpdeny`, `.msg`; `overload.menus.use`; `overload.shop.use`; `overload.auction.use`, `.sell`; `overload.chat.lang`; `overload.map.use`, `.privacy` |
| `admin` | `1000` | `*` |

No `ops.json` is required. Vanilla/Horizon `ops.json` is empty by default.

## Safe defaults (production)

```toml
[perms]
bootstrap_admins = []                 # grant admin on first enable; empty = no auto-admin

[ai_api]
enabled = false                       # enable only when needed, behind SSH tunnel
bind = "127.0.0.1:8787"
tokens = []

[chat_translate]
enabled = false
provider = "none"
endpoint = ""
api_key = ""

[economy.wealth_tax]
enabled = false                       # enable only after tuning tiers

[map.web]
enabled = true
bind = "127.0.0.1:8088"               # use "0.0.0.0:8088" for LAN, plus public_url / reverse proxy
public_url = ""

[antibot]
# Default whitelist covers loopback + private LAN CIDRs (127.0.0.0/8, ::1,
# 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, fc00::/7, fe80::/10).
```

- `server.toml`: use `online_mode = true` and `whitelist = true` for production;
  `test-server/server.toml` uses `online_mode = false` and `bind = ""` for local testing.
- Do not expose port `8787` publicly; reach `ai_api` via SSH tunnel or reverse proxy. `map.web`
  is read-only and safe to expose, but set `bind = "0.0.0.0:8088"` deliberately.
- `config.toml` and `overload_core.db` are gitignored; verify with `git grep` for tokens/IPs and
  `git status`.

## Release checklist (v1.0.1)

- `locale = "en"` — default locale for console/logs/system messages and new players (`en`/`ru`).
  Personal `/locale <code>` is stored in `player_locale` and takes priority.
- `[updates]`: `check_enabled`, `repo`, `channel` (`stable`/`prerelease`), `check_interval_hours`,
  `notify_admins_on_join`. Async GitHub Releases check; on a new version the console gets one notice,
  admins with `overload.admin.update` are notified on join, `/api/v1/status` reports `update_available`.
## [pregen] (v1.1.0)

- enabled (default true), max_chunks_per_tick (4), pause_tps_threshold (15.0),
  pause_if_players_online (false), shape_default ("square").
- Task persisted in pregen_task (SQLite); restored on restart.

## [security] (v1.4.0)

Optional security / step-up authentication. Strictly opt-in: defaults keep everything relaxed
and backward-compatible (`mode = "relaxed"`).

- `mode` (`"relaxed"` | `"strict"`): relaxed disables all checks; strict enables presets for
  unset fields.
- `require_admin_sudo` (default false): require an active sudo session before critical commands.
- `admin_sudo_ttl_secs` (default 600): sudo session lifetime.
- `require_totp_for_sudo` (default false): require TOTP in addition to the sudo password.
- `sudo_lockout_attempts` (default 3), `sudo_lockout_secs` (default 900): anti-bruteforce.
- `enforce_strict_tool_scopes` (default false): ai_api override requires `admin:override`.
- `allow_legacy_actions_override` (default true): legacy `actions` grants `admin:moderate`.
- `require_https_mcp_non_loopback` (default false): require HTTPS for non-loopback MCP URLs.
- `redact_ip_in_audit` (default false): redact IP addresses in audit log.

Commands:
- `/admin sudo set <password>` — set the separate admin password (Argon2id, owner/console only).
- `/admin sudo <password|totp>` / `/admin unlock` — open a temporary sudo session.
- `/admin lock` — clear the active sudo session.
- `/admin sudo totp setup|<code>` — TOTP setup/verify.

- atch_size (4), min_tps_threshold (15.0), pause_if_players_online (false).
- Reads saved chunks from disk, renders tiles, writes via map_upsert_tile (BEGIN IMMEDIATE).
