# OverloadCore — agent notes

## What this is
Modular server mod for Horizon Server 26.4.1 (Minecraft Java Edition 26.4.1), release `v1.3.0`.
Entry point is the native `.hmod` package in `plugin/overload_core/`. The registry holds 20 modules
(17 base + `map` with web map + `locale` + `updates` + `admin` + `ai_api`); public SDK is `overload_core::sdk`
(`API_VERSION = "1.0"`).

## Working rules
- Build only against the **exact Horizon SDK 26.4.1**: commit `0342a42bd8279d6d5ba4b06ef6f3271b797f5667`,
  horizon-mixins `4b21053b491513f3991272cca1898e39889de06c`, Rust toolchain `1.99.1`
  (`x86_64-pc-windows-gnu`).
- Do not invent Horizon API methods. Verify hook and type signatures against the SDK / `docs/modding`.
- Minimize dependencies and heavy work in hooks. Cryptography (Argon2) and SQLite only in the `auth`
  module and through `src/api`.
- After changes in `plugin/overload_core/`: run `cargo check` (or `cargo horizon-mod check`),
  `cargo test --lib` and `cargo horizon-mod build`; the `.hmod` build must be clean.
- Do not commit `target/`, `.horizon/`, the local server runtime (`test-server/engine`,
  `test-server/horizon`, `test-server/resources`, `test-server/config`, `test-server/horizon-mod-data`,
  worlds, caches, logs), databases or logs. Only `server.toml`, `start.bat`, `start.sh`,
  `prepare-engine.ps1`, `eula.txt` are tracked under `test-server/`.
- Mod config is `config/overload_core/config.toml` (Horizon gives each mod only its own folder
  `config/<mod id>/`; path `config/config.toml` is refused with `ConfigFileError::NotOwned`). Data is
  `horizon-mod-data/overload_core/`. `config.toml` is generated compactly with an explicit `enabled`
  per module; secondary files (e.g. `config/overload_core/shop.toml`) are created lazily only when
  the owning module is enabled and are not overwritten if they already exist. Disabled modules start
  no background threads (protect writer, ai_api HTTP, map web HTTP, shop catalog, chat-translate
  workers).
- Safe release defaults: `ai_api.enabled = false`, `tokens = []`, `bind = "127.0.0.1:8787"`;
  `chat_translate.enabled = false`, `api_key = ""`; `economy.wealth_tax.enabled = false`;
  `map.web.bind = "127.0.0.1:8088"`, `public_url = ""`; `perms.bootstrap_admins = []`.
  Templates: `docs/templates/config.toml` and `docs/templates/shop.toml`.
- Public contract for addons is only `src/sdk.rs` (`overload_core::sdk`); internals
  `Database`/`StorageError`/`OverloadRuntime`/`EventBus`/`SessionRegistry` and `storage()`/`auction_*`
  stay `pub(crate)`. Passwords/hashes, tokens, `api_key` and IP addresses (`PlayerSession::address`,
  addresses in `CoreEvent`) must not reach public messages, overlays or logs.
- Before commit: `git status` clean (no `.db*`, `ops.json`, logs, `config/`, `engine/`, tokens or
  personal data); after `prepare-engine.ps1` the native DLL SHA-256 must equal the engine DLL.
- When API/config/commands change, update `docs/API_SDK.md`, `docs/CONFIG_GUIDE.md`,
  `docs/COMMANDS_AND_PERMS.md`, `README.md`, `LLMS.md`, `ROADMAP.md`/`CHANGELOG.md` as appropriate.

## Structure
- `plugin/overload_core/src/lib.rs` — the single `impl Hooks`; thin routing of Horizon events to core.
- `src/sdk.rs` — public SDK facade `overload_core::sdk` (`API_VERSION = "1.0"`, `OverloadAPI`,
  `MapMarker`, `MapRegion`, `CoreEvent`, `EconomyError`, `OverloadModule`, `OverloadConfig`, text).
- `docs/examples/addon_template.rs` — addon skeleton (version check, command with `has_permission`,
  `CoreEvent` subscription, map marker/region, economy in cents); the `sdk` contract is covered by
  `sdk::tests`. `cargo horizon-mod build` does not support the Cargo `examples/` target, so the
  template lives in `docs/examples/` and is copied into `src/modules/`.
- `src/core/` — config `config/overload_core/config.toml`, module registry (`OverloadModule`),
  internal event bus, runtime.
- `src/api/` — internal facade `OverloadAPI`: player sessions, auth status, anti-bot/anti-spam
  checks, logger, SQLite storage (`storage`/`init_storage`/`events`/`sessions`/`checks`/
  `permissions`/`logger` and `auction_*` are `pub(crate)`, exposed externally only through `sdk`).
- `src/modules/auth/` — registration/login/password change, Argon2id, SQLite, lockout until login,
  60s timeout.
- `src/modules/antibot/` — connection and session limits per IP, temporary block/kick on flood,
  IP/CIDR whitelist (loopback and private LAN by default).
- `src/modules/antigrief/` — chat/command rate limits, packet and click spam protection (one physical
  click collapsed by 50ms debounce; denials audited at most once per second).
- `src/modules/perms/` — groups/nodes/wildcard/negative, cache in `api/permissions.rs`; default
  groups `default` (basic essentials nodes) and `admin` (`*`); `bootstrap_admins` in config.
- `src/modules/economy/` — integer cents, `BEGIN IMMEDIATE` transactions, `/bal /pay /eco /baltop`;
  `[economy]` (`currency_name`, `currency_symbol`, `symbol_position`) applied in
  `OverloadAPI::format_balance`, used by commands, `display`, `shop` and `ai_api`.
  `[economy.wealth_tax]` (default `enabled = false`): every `interval_minutes` picks the highest
  exceeded `[[economy.wealth_tax.tiers]]` threshold, withdraws `percent` of the balance via
  `OverloadAPI::withdraw(reason="wealth_tax")` (all accounts in `eco_account_balances` except
  `exempt_permission`), writes `audit_log` (`wealth_tax`) and logs.
- `src/modules/essentials/` — spawn, homes, warps, `/tpa`/`/tpaccept`/`/tpdeny`, `/msg` (roots
  `msg`/`w`/`tell` replace vanilla via `replace_vanilla_commands`) and chat prefixes from `get_prefix`.
- `src/modules/protect/` — `co_logs`: hooks only enqueue into an `mpsc` queue; background thread
  `overload-protect-writer` flushes batches (500ms / 100 rows) in one `BEGIN IMMEDIATE` transaction;
  commands `/co i|lookup|rollback|restore`, rights `overload.protect.admin|inspect|lookup|rollback`.
  Containers are logged as a `container_listing` diff on open/close (no actor-post-write hook in the API).
- `src/modules/display/` — Tab (`PlayerRef::tab_list` + `set_list_name`), sidebar (`set_sidebar`,
  `/sb` with aliases, `/scoreboard` replaces the vanilla root), interactive chat (`Text`/`TextClick`/
  `TextHover`, broadcast + cancel `server_chat` for exact format), placeholders, per-character
  gradients `<g:#RRGGBB:#RRGGBB>…</g>`, tags `[pos]`/`[bal]`/`[item]`, `/tab|display reload`,
  `player_commands_sent` (root filtering by rights/auth) and `tab_complete` (homes, warps, players,
  groups, `u:`/`t:`/`r:`). Command-tree resync after login/register and permission mutations via
  `modules::resync_command_tree_for/all` (`player_resend_command_tree`).
- `src/modules/menus/` — native chest GUIs (`host.open_menu`, `menu_set_items`,
  `menu_clicked`/`menu_closed`); the engine never moves items on click, so decorative icons are
  protected; `/menu` (alias `/hub`), registry `(uuid, window) -> MenuOwner`, icon helpers
  (`set_display`), rich text (`api::text::rich`) and 36-slot inventory planning.
- `src/modules/shop/` — `mod.rs` (category root, categories with 45/page pagination, `TradeView`
  trade window: center item with custom_name/lore, ±1/±16/±64 buttons, `Buy ↔ Sell`, `Sell all`/
  `Buy max`, `Back`, `Confirm`; updates via `menu_set_items`; `tax_percent`,
  `api.withdraw/deposit` + `set_inventory_slot` inside `host.transaction`; `eco_transactions`),
  `catalog.rs` (catalog in `config/overload_core/shop.toml`, `include_str!("default_shop.toml")` —
  7 categories/315 items, migration of old `[shop.categories]`), `craft_guard.rs` (anti-arbitrage
  via native `Host::recipes_of_type` + fallback table, auto-lowering `sell_cents` when
  `auto_fix_arbitrage`), `/shop reload`.
- `src/modules/auction/` — `auction_listings` (integer cents, `item_data` JSON), `/ah` with
  pagination (45/page) and `My listings`, `/ah sell <price>`, `/ah cancel <id>`; atomic purchase
  `Database::auction_buy` (`BEGIN IMMEDIATE`: status active, not own listing, withdraw/deposit with
  tax, `sold`, two `eco_transactions`), item delivery in `host.transaction`; expiry every 5s,
  refund via `returned`, offline seller notification (`seller_notified`).
- `src/modules/map/` — lightweight 2D map: `map_tiles` (`dim,cx,cz,version,updated_at,colors,heights`)
  and `map_hidden` created lazily (`Database::ensure_map_tables`) only when `map.enabled = true`;
  renders only loaded chunks (`chunk.loaded`, `chunk.heightmap(WorldSurface)`, `block_state`,
  `BlockStates::{is_air,is_solid_render,map_color,map_color_rgba}`), dirty queue from
  `block_changed_by` and new player chunks, priority to unnatural changes; `on_tick` every
  `render_interval_ms` up to `max_chunks_per_tick`; `OverloadAPI::{register,remove}_map_marker/region` +
  `map_markers()/map_regions()`, auto-publish of `spawn`/warps (`sync_essential_overlays` called from
  `essentials` after `/setspawn`/`/setwarp`/`/delwarp`), commands `/map [layers|hide|show|render]`
  (`overload.map.use|privacy|admin`), read endpoints `/api/v1/map/{meta,overlays,tile}`.
  `src/modules/map/web.rs` — separate read-only HTTP server for the web map in thread
  `overload-map-web` (`std::net::TcpListener`, connections as short threads capped at 32; `GET`/`HEAD`
  only, `405` otherwise, `/api/v1/*` → `404`, no tokens and no access to `ai_api`/config/economy/logs).
  Starts only when `map.enabled && map.web.enabled` (`[map.web]`: `enabled=true`,
  `bind="127.0.0.1:8088"`, `public_url=""`, `refresh_seconds=3`; LAN only via explicit
  `0.0.0.0:8088`), stops in `map::on_disable` (server stop) and at the start of `map::on_enable`
  (hot reload via PATCH config). Endpoints: `GET /` — `include_str!("web_index.html")` (offline
  canvas UI dark cyber/amber, mouse + touch pinch/pan, zoom, center on spawn, layers, regions,
  markers, players, coordinates, auto-refresh cached by `version`), `GET /api/meta`
  (`dimensions`, `layers`, `tiles`, `refresh_seconds`, `revision`), `GET /api/overlays` (same
  `api_overlays_json` as `ai_api`, honoring `show_players`/`hide_unauthenticated`/`/map hide`),
  `GET /api/tiles` (batch up to 64x64 chunks via `Database::map_tiles_in_window`).
  `[map.web]` is reflected in `/api/v1/schema` (`config.map.web`, `web_map`) and `/api/v1/config`;
  `/map` prints a clickable `public_url` or a hint `http://<ip>:<port>`.
- `src/modules/chat_filter/` — configurable chat filter (`[chat_filter]`: `mask`/`block`/`log_only`,
  `bypass_permission`, `blocked_words`, `mask_char`); normalization (case, `ё→е`, leet substitutions,
  repeat collapse, prefix match); `audit_log` `chat_filter` + log; called from `display::on_chat`
  before sending and before translation.
- `src/modules/chat_translate/` — optional translator (`[chat_translate]`, default `enabled=false`,
  `provider="none"`); trait `Translator` (`NoneTranslator`, `MockTranslator`, plain-HTTP
  `HttpTranslator`), `/lang [code]` (`overload.chat.lang`, SQLite `chat_lang` + cache `uuid -> lang`),
  fallback via `client_information_updated` (`ClientInfo.language`), protection of tags
  `[pos]/[coords]/[bal]/[item]` via `{0}`, grouping by unique target languages, cache `(hash, target)`
  with TTL, background threads `overload-chat-translate`, delivery via `display::on_tick`;
  `api_key` masked in `ai_api`.
- `src/modules/ai_api/` — local loopback-only HTTP/1.1 Control Plane (`/api/v1/*`, bearer tokens and
  scopes `read|investigate|config|actions`) in thread `overload-ai-api`; requests to `ServerHost`
  (status, PATCH config, tools) go through a queue executed in `on_tick`. `PATCH /config` validates
  JSON, saves `config.toml` without changing `ai_api.tokens` and reloads modules.
- `src/modules/locale/` — personal UI/system locale preference (`/locale`, alias `/language`) stored in
  `player_locale`; independent of `chat_translate`.
- `src/modules/updates/` — GitHub Releases checker (`[updates]`) and safe one-command updater
  (`/overload update`); async check with cache, admin notifications, SHA-256-verified staging.
- `tools/overload-mcp/overload_mcp.py` — standalone Python MCP stdio bridge to `ai_api` (env
  `OVERLOAD_API_URL`, `OVERLOAD_API_TOKEN`), no external dependencies.
- `test-server/` — local runner for Horizon Server 26.4.1 (`bind = ""`, port 25565 for loopback and LAN).
- `docs/API_SDK.md`, `docs/CONFIG_GUIDE.md`, `docs/COMMANDS_AND_PERMS.md`, `docs/templates/`,
  `README.md`, `LLMS.md`, `ROADMAP.md`, `CHANGELOG.md` - release documentation v1.3.0.
- Horizon itself prepends `[mod_id] ` to `console_log`; `Logger` must not add the prefix again.

## Build on Windows
Uses the GNU toolchain Rust 1.99.1 and `gcc` from w64devkit; `cargo-horizon-mod` builds `.hmod` into
`plugin/overload_core/target/horizon-mod/overload_core.hmod` (the SDK engine slice is downloaded by the
tool automatically). Quick start, networking model and Known Limitations are in `README.md`; SDK
contracts in `docs/API_SDK.md`; compact knowledge map for LLMs in `LLMS.md`.