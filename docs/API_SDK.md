# OverloadCore API & SDK (v1.0.1)

Public addon contract: `overload_core::sdk` (`API_VERSION = "1.0"`). This document is the matrix of all
modules, their stability status, contracts and invariants. See `docs/CONFIG_GUIDE.md`,
`docs/COMMANDS_AND_PERMS.md`, `README.md`.

## SDK entrypoint

```rust
use overload_core::sdk::{API_VERSION, CoreEvent, EconomyError, MapMarker, MapRegion,
                         OverloadAPI, OverloadConfig, OverloadModule, colored, plain, rich};
```

- `API_VERSION = "1.0"`, `MOD_ID = "overload_core"`.
- `OverloadAPI::api_version() -> &'static str` returns `"1.0"`.
- `GET /api/v1/schema` reports `sdk.api_version`, `sdk.entrypoint`, `sdk.compatibility`.
- Addons must check `api.api_version().starts_with("1.")` and ignore unknown `CoreEvent` variants
  and unknown JSON fields.

## Re-exports (`src/sdk.rs`)

```rust
pub use crate::api::text::{colored, plain, rich};
pub use crate::api::{
    API_VERSION, AuthStatus, BlockReason, BlockStats, CoreEvent, EconomyError, MOD_ID, MapMarker,
    MapRegion, OverloadAPI, PlayerSession,
};
pub use crate::core::config::OverloadConfig;
pub use crate::core::module::OverloadModule;
```

## `OverloadAPI` public methods

| Group | Methods |
| --- | --- |
| Version / identity | `api_version()`, `MOD_ID` (const) |
| Sessions / auth | `auth_status(uuid)`, `is_authenticated(uuid)`, `session(uuid) -> Option<PlayerSession>` |
| Permissions | `has_permission(player, node)`, `get_prefix(player)`, `get_primary_group(player)` |
| Economy (cents) | `get_balance`, `deposit`, `withdraw`, `transfer`, `set_balance`, `format_balance`, `top_balances` |
| Map overlays | `register_map_marker`, `remove_map_marker`, `map_markers`, `register_map_region`, `remove_map_region`, `map_regions` |
| Events | `subscribe(name, handler)`, `publish(event)` |
| Stats / audit | `stats()`, `audit(kind, player, detail)` |
| Player resolution | `resolve_player(host, name)` |
| Locale (v1.0.1) | `player_locale`, `set_player_locale`, `effective_locale`, `available_locales` |

Internal (`pub(crate)`): `sessions()`, `checks()`, `permissions()`, `logger()`, `events()`,
`storage()`, `init_storage()`, `configure_currency()`, `account_balances()`, `auction_*`.
These must never be exposed through `sdk`.

## Types

- `PlayerSession { uuid, name, joined_at, authenticated, registered, failed_attempts, last_attempt_at,
  address: pub(crate) }` — `address` is hidden; never log/expose.
- `AuthStatus`: `Offline`, `Unauthenticated { registered }`, `Authenticated { registered }`.
- `EconomyError`: `InvalidAmount`, `SameAccount`, `InsufficientFunds`, `Overflow`, `Storage(String)`.
- `CoreEvent`: 16 variants (see below).
- `MapMarker`, `MapRegion`.
- `BlockReason`, `BlockStats`.
- `OverloadConfig` (full config, `Clone`).
- `OverloadModule` trait.
- Text helpers: `plain`, `colored`, `rich`.

## Module matrix

Status: `[stable]` shipped and supported; `[read-only]` read-only surface; `[planned v1.x]` not yet.

| Module | Status | Contract |
| --- | --- | --- |
| `auth` | stable | Registration/login/password, Argon2id, SQLite, lockout, 60s timeout |
| `perms` | stable | Groups, weights, inheritance, wildcard/negative, cache, bootstrap admins |
| `economy` | stable | Integer cents, atomic ops, currency formatting, optional wealth tax |
| `essentials` | stable | Spawn, homes, warps, `/tpa`, `/msg`, prefixes |
| `protect` | stable | `co_logs`, async writer, lookup, rollback/restore |
| `display` | stable | Tab, sidebar, interactive chat, placeholders, gradients, tab-complete |
| `menus` | stable | Native chest GUI hub |
| `shop` | stable | Catalog `shop.toml`, trade GUI, craft-guard, tax |
| `auction` | stable | `/ah`, commission, expiry/refund |
| `map` | stable | 2D tiles, dirty queue, overlay API, `/map` |
| `map.web` | stable (read-only) | HTTP web map, `GET`/`HEAD` only |
| `chat_filter` | stable | Normalization, mask/block/log_only, bypass |
| `chat_translate` | stable (optional) | Translator trait, `/lang`, cache |
| `ai_api` | stable (read-only write via PATCH) | Loopback Control Plane, scopes, hot-reload |
| `antibot` | stable | Connection/session limits, IP whitelist |
| `antigrief` | stable | Rate limits (chat/command/packet/click) |
| `locale` | stable (v1.0.1) | Personal UI/system locale (EN/RU) |
| `updates` | stable (v1.0.1) | GitHub Releases checker + safe updater |

## `CoreEvent` variants

`ServerStarted { dedicated }`, `ServerStopping`, `PlayerJoined { uuid, name, address }`,
`PlayerLeft { uuid, name }`, `PlayerRegistered { uuid, name }`, `PlayerAuthenticated { uuid, name }`,
`LoginFailed { uuid, name, attempts, locked }`, `LoginLocked { uuid, name, retry_after }`,
`LoginTimedOut { uuid, name }`, `PasswordChanged { uuid, name }`, `ChatBlocked { uuid, name, retry_after }`,
`CommandBlocked { uuid, name, retry_after }`, `PacketBlocked { uuid, name, retry_after }`,
`ClickBlocked { uuid, name, retry_after }`, `ConnectionBlocked { address, reason }`,
`SessionsKicked { address, count }`.

`CoreEvent` is `Clone, Debug`. Addons must match with `_ => {}`. Address-bearing variants are
sensitive: never forward to players, overlays, logs or external services.

`CoreEvent::audit()` maps events to `audit_log` rows `(kind, player, detail)`.

## Invariants

1. **No secrets or IPs in public data.** Passwords/hashes/salts never leave `auth`; `ai_api` tokens and
   `chat_translate.api_key` masked (`***`); `PlayerSession::address` hidden; `CoreEvent` addresses are
   sensitive (core only, never logged/exposed).
2. **Money is integer cents `i64`.** Mutations only via `deposit`/`withdraw`/`transfer`/`set_balance`;
   SQLite `BEGIN IMMEDIATE` + `eco_transactions`; no partial/fractional amounts, no bypassing
   transactions.
3. **Non-blocking.** Command/event/tick handlers must not block on network/disk for more than
   milliseconds; HTTP servers (`ai_api`, `map.web`) run in separate threads; map rendering is tick-budgeted
   (`max_chunks_per_tick`).
4. **Lazy.** Disabled modules start no threads and create no lazy files/tables; `map_tiles`/`map_hidden`
   only when `map.enabled`; `shop.toml` only when `shop.enabled`; `map.web` only when `map.enabled`.
5. **Read-only borders.** `ai_api` read scope does not mutate; web map is read-only with no access to
   `/api/v1/*`; addons do not write `co_logs`/`audit_log`/`map_tiles`/`eco_*` directly.
6. **Compatibility.** Addons check major `api_version()` and ignore unknown `CoreEvent`/JSON fields;
   breaking changes only with a major bump.

## Writing an addon (compiled-in module)

1. Create `plugin/overload_core/src/modules/<name>/mod.rs` using only `crate::sdk::*` and `mod_api::*`.
2. Implement `OverloadModule` (usually a zero-sized `static`), register in `init_runtime()` in
   `src/lib.rs`, add `register_commands(event)` in `Hooks::register_commands` and routing in
   `Hooks::run_mod_command`; add a hook in `impl Hooks` if needed.
3. Access `OverloadAPI` in hooks via `runtime().map(|rt| rt.api())`.
4. Add a config section to `OverloadConfig` + `Default`, template and docs.
5. Storage: `CREATE TABLE IF NOT EXISTS` in `Database::open` or a lazy `ensure_<module>_tables()`
   called from `on_enable` when enabled; table names prefixed `<module>_`.
6. Money via `deposit`/`withdraw`/`transfer`/`set_balance` with stable `reason` (`"<module>:<action>"`).
7. Permissions via `api.has_permission(uuid, "overload.<module>.<action>")`; console bypasses.
8. Register map overlays in `on_enable`, remove in `on_disable`; IDs namespaced `<module>:<id>`.

Minimal snippet:

```rust
use overload_core::sdk::{colored, CoreEvent, EconomyError, MapMarker, OverloadAPI, OverloadConfig,
                         OverloadModule};

struct ClanAddon;
impl OverloadModule for ClanAddon {
    fn name(&self) -> &'static str { "clan_addon" }
    fn on_enable(&self, api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
        if !api.api_version().starts_with("1.") {
            return Err(format!("unsupported SDK {}", api.api_version()));
        }
        api.register_map_marker(MapMarker {
            id: "clan:home".into(), layer: "clans".into(), dim: "minecraft:overworld".into(),
            x: 0.0, y: 64.0, z: 0.0, label: "Clan home".into(), color: "#FFB300".into(),
            icon: "dot".into(),
        });
        api.subscribe("clan_addon", |event| {
            if let CoreEvent::PlayerJoined { .. } = event { /* update cache */ }
        });
        Ok(())
    }
    fn on_disable(&self, api: &OverloadAPI) {
        api.remove_map_marker("clan:home");
    }
}
```

Full skeleton: `docs/examples/addon_template.rs` (copied into `src/modules/` because
`cargo horizon-mod build` rejects the `examples/` target).

## Semver / API_VERSION rules

- `API_VERSION` is `"MAJOR.MINOR"` (currently `"1.0"`).
- **Patch**: bug fixes, internal refactors, docs.
- **Minor** (bump MINOR): additive only — new methods at the end of `OverloadAPI`, new `CoreEvent`
  variants (addons use `_ =>`), new config fields with defaults, new public types. Existing
  signatures/behavior unchanged.
- **Major**: breaking changes — renamed/removed methods or types, changed signatures, changed
  `CoreEvent` semantics, incompatible config shape. Requires migration notes.
- `#[non_exhaustive]` is used on `CommandSource` and `CommandArgumentValue`; `CoreEvent` is not
  marked non-exhaustive in v1.0.0 (addons match with `_ => {}` by convention).

## Security rules for the SDK surface

- `PlayerSession::address` is `pub(crate)`; keep it that way. No public IP accessor.
- Config secrets (`chat_translate.api_key`, `ai_api.tokens`) masked (`***`) on read; `PATCH` treats
  `***` as "keep existing".
- `CoreEvent` address fields are sensitive: handlers must not forward to player output, overlays,
  logs or external services.
- `OverloadAPI::new()` is public (used in tests) and must not open storage or read config on its own.
- Addons must not reach `Database`/SQL; add a typed method to `OverloadAPI` (minor) instead.

## Checklist before publishing an addon

- [ ] `cargo check`, `cargo test --lib`, `cargo horizon-mod build` pass.
- [ ] Only `crate::sdk::*`/`overload_core::sdk::*`; no `Database`, `OverloadRuntime`, raw SQL or
      private tables.
- [ ] Major `api_version()` checked; unknown `CoreEvent`/JSON fields ignored.
- [ ] Money in integer cents `i64`; mutations via `deposit`/`withdraw`/`transfer`/`set_balance`.
- [ ] No logging/publishing of IP addresses, passwords/hashes, tokens or `api_key`.
- [ ] Map overlays registered in `on_enable` and removed in `on_disable`; IDs do not collide with
      `spawn`/`warp:*`.
- [ ] Handlers short and non-blocking; background threads stopped in `on_disable`.
- [ ] Secrets and local configs not committed (`.gitignore`).

## Invariants (summary)

1. No secrets/IPs in public data.
2. Money is integer cents `i64` via `OverloadAPI` only.
3. Non-blocking handlers.
4. Lazy when disabled.
5. `on_enable` idempotent (hot reload).
6. Read-only borders (read scopes don't mutate; web map read-only).
7. Compatibility via major `api_version()`.

## `ai_api` Control Plane

- Loopback only (`127.0.0.1:8787`), bearer tokens with scopes `read`/`investigate`/`config`/`actions`.
- Endpoints: `/api/v1/schema`, `/status`, `/players/<name>`, `/config`, `/logs/protect`,
  `/logs/economy`, `/investigate`, `/tools/*`, `/map/*`.
- `PATCH /config` validates JSON, saves `config.toml` without changing `ai_api.tokens`, hot-reloads
  modules.
- `GET /api/v1/status` includes `version`, `uptime_seconds`, `enabled_modules`, `tps`, `online`,
  `players`, `update_available`.
- `GET /api/v1/schema` includes `locales`, `update_available`, `sdk.api_version`.

## MCP bridge

`tools/overload-mcp/overload_mcp.py` — stdlib-only Python MCP stdio bridge to `ai_api`
(env `OVERLOAD_API_URL`, `OVERLOAD_API_TOKEN`). See `tools/overload-mcp/README.md`.

## Localization (v1.0.1)

- `locale = "en"` in `OverloadConfig`; personal `/locale` stored in `player_locale`.
- Catalogs `src/locales/en.toml`, `src/locales/ru.toml`; fallback chain
  `player_lang -> config.locale -> "en" -> key`.
- `OverloadAPI::effective_locale(player, config_locale)` resolves the code.
- Placeholders `{player}`, `{amount}`, etc. and gradients `<g:...>` preserved by `t()`.

## Update checker (v1.0.1)

- `[updates]`: `check_enabled`, `repo`, `channel` (`stable`/`prerelease`), `check_interval_hours`,
  `notify_admins_on_join`.
- Async GitHub Releases check (curl, timeout, cache); console notice once; admin notification on join
  for `overload.admin.update`; `update_available` in `/status` and `/schema`.
- `/overload update check` forces a check and prints current vs latest + changelog summary.
- `/overload update` downloads the artifact, verifies SHA-256 against the release hash file, backs up
  to `backups/pre-update-<ver>/`, stages `.pending`, writes `update.sh`/`update.ps1`, refuses
  downgrade and refuses to apply without a hash. Never overwrites the running binary in place.