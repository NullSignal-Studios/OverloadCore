# OverloadCore v1.4.1

> Russian version: [README.ru.md](README.ru.md)

Modular server core for **Horizon Server 26.4.1** (Minecraft Java Edition 26.4.1): authentication, permissions,
economy, essentials, protection, display, menus, shop, auction, 2D map and web map, chat tools, and a
local Control Plane over HTTP. Distributed as a `.hmod` package built against the pinned SDK, with
SQLite storage.

## Requirements

- **Horizon Server 26.4.1** — pinned SDK commit `0342a42bd8279d6d5ba4b06ef6f3271b797f5667`,
  `horizon-mixins 4b21053b491513f3991272cca1898e39889de06c`.
- **Rust 1.99.1** (`x86_64-pc-windows-gnu`, GNU toolchain + `gcc` from w64devkit), `cargo-horizon-mod`.
- **SQLite** (bundled `rusqlite`) — accounts, audit log, permissions, homes/warps, chat language,
  map tiles, auction listings; mutations use `BEGIN IMMEDIATE`.
- **Argon2id** (`argon2`) — password hashing.
- **std-only HTTP** — `ai_api` (loopback Control Plane) and the read-only web map; no external JS/CSS/CDN.
- **Python 3 stdlib** — MCP stdio bridge `tools/overload-mcp/overload_mcp.py`.

## Modules (20)

All 20 modules are registered in `init_runtime()`; each can be toggled with `enabled` in `config.toml`.
A disabled module starts no threads and creates no lazy files/tables.

| Module | Purpose | Main commands |
| --- | --- | --- |
| `auth` | Registration/login/password change, Argon2id, rate limits, session gating | `/register`, `/login`, `/changepass` |
| `admin` | Roles (owner/admin/mod), explicit break-glass bypass (owner only), audit log with secret masking | `/admin ...` |
| `resourcepack` | Config-driven resource pack metadata (URL, version, SHA-1, required), safe SHA-1 validation/computation, fallback | `/rp status`, `/rp reload` |
| `perms` | Groups, weights, inheritance, wildcard/negative nodes, bootstrap admins, cache | `/perm ...` |
| `economy` | Integer cents, atomic transactions, configurable currency, optional progressive wealth tax | `/bal`, `/pay`, `/eco`, `/baltop` |
| `essentials` | Spawn, homes, warps, `/tpa`, private messages, chat prefixes | `/spawn`, `/home`, `/warp`, `/tpa`, `/msg` |
| `protect` | Async writer for `co_logs`, inspector, rollback/restore | `/co i`, `/co lookup`, `/co rollback`, `/co restore` |
| `display` | Tab, sidebar, interactive chat, placeholders, gradients, tab-complete filtering | `/sb`, `/tab reload`, `/display reload` |
| `menus` | Native chest GUI hub | `/menu`, `/hub` |
| `shop` | Catalog-driven `/shop` with GUI trade view and craft-guard | `/shop`, `/shop reload` |
| `auction` | `/ah` listings: sell, buy, commission, expiry/refund | `/ah`, `/ah sell`, `/ah cancel` |
| `map` | 2D tiles 16x16 from loaded chunks, dirty queue, overlay API, `/map` | `/map`, `/map layers`, `/map hide/show`, `/map render` |
| `chat_filter` | Normalization + mask/block/log_only modes, bypass permission, audit | (none) |
| `chat_translate` | Optional translator (none/mock/libretranslate/http) with `/lang` | `/lang [code]` |
| `ai_api` | Loopback HTTP Control Plane (`/api/v1/*`, bearer scopes) | (HTTP) |
| `antibot` | Connection/session limits per IP, temporary bans, IP whitelist | (none) |
| `antigrief` | Rate limits for chat/commands/packets/clicks | (none) |
| `locale` | Personal UI/system locale preference (EN/RU) | `/locale`, `/language` |
| `updates` | GitHub Releases checker + safe one-command updater | `/overload update check`, `/overload update` |
| `pregen` | Spiral world pre-generation, tick budget, auto-pause | `/pregen start`, `/pregen pause/resume/cancel/status` |

See [docs/COMMANDS_AND_PERMS.md](docs/COMMANDS_AND_PERMS.md) for the full list.

## Building

### 1. Compile

```bash
cd plugin/overload_core
cargo check
cargo test --lib
cargo horizon-mod build      # .hmod + native lib in target/horizon-mod/
cargo build --release
```

On Linux/VM the build uses Rust 1.99.1 (`x86_64-pc-windows-gnu` toolchain is used for Windows builds);
`cargo-horizon-mod` fetches the pinned SDK 26.4.1 into `.horizon/sdk/`. Primary artifact:
`target/horizon-mod/native/<commit>/liboverload_core.so` (Linux) or `overload_core.dll` (Windows,
secondary).

### 2. Run locally

```powershell
# Assemble engine + resources once:
horizon-prepare --prepare --server-jar <path-to-server.jar> --output test-server/resources
# Build the mod:
cd plugin/overload_core; cargo horizon-mod build
# Start:
cd ../../test-server; .\start.bat
```

`test-server/prepare-engine.ps1` copies the native DLL from the SDK build output into `test-server/engine/`;
`start.bat`/`start.sh` launch Horizon Server 26.4.1 on port `25565`.

### 3. First run

1. Open `config/overload_core/config.toml` and set `locale = "en"` (or `"ru"`).
2. Register with `/register <password> <password>`, then `/login <password>`.
3. Grant admin via `[perms] bootstrap_admins = ["YourNick"]` or `/perm user YourNick setgroup admin`.
4. Configure `map.web.bind` (default `127.0.0.1:8088`). See [docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md).

## Configuration

Config lives at `config/overload_core/config.toml` (Horizon gives each mod its own folder). Secondary files
(`shop.toml`) are created lazily only when the owning module is enabled. See
[docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md) for every section.

Release-safe defaults: `ai_api.enabled = false`, `tokens = []`, `bind = "127.0.0.1:8787"`;
`chat_translate.enabled = false`, `api_key = ""`; `economy.wealth_tax.enabled = false`;
`map.web.bind = "127.0.0.1:8088"`, `public_url = ""`; `perms.bootstrap_admins = []`.

v1.4.0 additions:

- `locale = "en"` — default locale for console/logs/system messages and new players (`en`/`ru`).
  Personal `/locale <code>` is stored in `player_locale` and takes priority.
- `[updates]` — `check_enabled` (default true), `repo`, `channel` (`stable`/`prerelease`), `check_interval_hours`
  (default 12). The plugin contacts GitHub every 12 hours to check for updates (enabled by default,
  `[updates] check_enabled`). On a new version the console gets one notice, admins with
  `overload.admin.update` are notified on join, and `/api/v1/status` reports `update_available`.
  `/overload update` downloads the new build from GitHub Releases.

## Network and security

| Port (bind in `server.toml`) | Service | Default | Notes |
| --- | --- | --- | --- |
| `25565` | Minecraft Java/Bedrock-compatible play | `bind = ""` (loopback + LAN) | OverloadCore `/login`; `online_mode` as configured |
| `127.0.0.1:8787` | `ai_api` Control Plane (`/api/v1/*`) | `ai_api.enabled = false`, `tokens = []` | Bearer tokens, scopes `read`, `investigate`, `config`, `actions` |
| `127.0.0.1:8088` | Read-only web map (`map.web`) | `map.web.enabled = true`, `bind = "127.0.0.1:8088"` | No auth (intended read-only, `GET`/`HEAD` only) |

- `ai_api` refuses non-loopback binds; missing/invalid token → `401`, missing scope → `403`;
  `chat_translate.api_key` and tokens are masked as `***` in `/config` and `/schema`.
- `ai_api` scopes: `read:status`, `read:map`, `admin:moderate`, `admin:override` (legacy `read`/`actions`
  compatible); `security_mode` (`relaxed`/`strict`) and flags control enforcement and rate limits.
- The web map is strictly isolated from `ai_api`: no `/api/v1/*` (`404`), no config/economy/logs access,
  `POST/PATCH/PUT/DELETE` → `405`. Expose to LAN only by setting `map.web.bind = "0.0.0.0:8088"`
  (and `public_url` / reverse proxy) deliberately.
- No `ops.json` is required; `.gitignore` excludes `config/`, DBs, logs, `test-server/engine`, `target/`.

## SDK and addons

The supported addon surface is `overload_core::sdk` (API version `1.0`, checked via
`API_VERSION` / `OverloadAPI::api_version()`):

- Map overlays: `register_map_marker`/`remove_map_marker`, `register_map_region`/`remove_map_region`;
- Economy: `get_balance`, `deposit`, `withdraw`, `transfer`, `set_balance`, `format_balance`,
  plus `EconomyError`;
- Permissions: `has_permission`, `get_primary_group`, `get_prefix`;
- Events: `subscribe`, `publish`, `CoreEvent`;
- Sessions: `auth_status`, `is_authenticated`, `session`.

Full contract: [docs/API_SDK.md](docs/API_SDK.md); compilable skeleton:
[docs/examples/addon_template.rs](docs/examples/addon_template.rs) (validated by `cargo test --lib`).

## Documentation

- [docs/API_SDK.md](docs/API_SDK.md) — SDK, invariants, `ai_api` and MCP;
- [docs/CONFIG_GUIDE.md](docs/CONFIG_GUIDE.md) — configuration, lazy files, reload;
- [docs/COMMANDS_AND_PERMS.md](docs/COMMANDS_AND_PERMS.md) — commands and permissions;
- [ROADMAP.md](ROADMAP.md) — planned work (Unicode glyphs, clans/countries);
- [CHANGELOG.md](CHANGELOG.md) - history through `v1.4.0`;
- [AGENTS.md](AGENTS.md) and [LLMS.md](LLMS.md) — contributor/LLM notes;
- [tools/overload-mcp/README.md](tools/overload-mcp/README.md) — MCP stdio bridge.

## Known limitations

- **Chunk loading is not instant.** Horizon 26.4.1 has no synchronous chunk-loading API for mods, so map
  tiles are rendered only for loaded chunks; under load, TPS may drop. Tune `render_interval_ms` and
  `max_chunks_per_tick`; keep `tile_storage = "sqlite"`.
- **Overlays are in-memory.** `MapMarker`/`MapRegion` are not persisted: re-register in `on_enable` and
  remove in `on_disable`. `spawn`/warp overlays are republished by `map`/`essentials`.
- **Web map is read-only.** No auth on port `8088`; expose to LAN (`0.0.0.0:8088`) only deliberately;
  no CDN — UI is self-contained.
- **`ai_api` is loopback-only.** Non-loopback binds are rejected; MCP bridge needs SSH tunnel or
  reverse proxy. Console command access requires an operator.
- **Known risks:** tokens are stored in plaintext in `config.toml` (masked only on read); runtime
  revoke/rotate is in-memory and resets on restart. Persist via config for durability.
- **SQLite and concurrency.** All writes use `BEGIN IMMEDIATE`; avoid long-running transactions that
  block the server thread.
- **Localization is EN/RU only.** Only `en` and `ru` catalogs ship; unknown codes fall back to `en`.
- **Addon loading is compile-in.** There is no dynamic `.hmod` addon loader in v1.4.0; addons are
  compiled into the crate. The OverloadCore SDK follows semver; see [docs/API_SDK.md](docs/API_SDK.md).
- **Pinned SDK.** Built only against Horizon SDK 26.4.1; newer Horizon releases need a SDK bump.

## License

MIT — see [LICENSE](LICENSE). For security issues use GitHub Security Advisories; see [SECURITY.md](SECURITY.md).