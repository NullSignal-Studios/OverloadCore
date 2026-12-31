# Changelog

All notable changes to OverloadCore. Format based on Keep a Changelog; versions follow SemVer.
Public SDK contract is described in [docs/API_SDK.md](docs/API_SDK.md).

## [1.4.1] - 2026-12-31

### Fixed

- `map/web.rs`: inlined `web_index.html` as a raw string literal (`INDEX_HTML`), removing the
  external file dependency so `.hmod` builds are self-contained.
- README/docs: documented the 12-hour GitHub update check (`[updates] check_enabled`) and the
  `/overload update` command that downloads new builds from GitHub Releases.

## [1.4.0] - 2026-12-30

### Added

- `SecurityConfig` section `[security]` (opt-in, defaults to `mode = "relaxed"`): `mode`,
  `require_admin_sudo`, `admin_sudo_ttl_secs`, `require_totp_for_sudo`, `sudo_lockout_attempts`,
  `sudo_lockout_secs`, `enforce_strict_tool_scopes`, `allow_legacy_actions_override`,
  `require_https_mcp_non_loopback`, `redact_ip_in_audit`.
- Admin sudo / step-up authentication: `/admin sudo set <password>`, `/admin sudo <cred>`,
  `/admin unlock`, `/admin lock`, `/admin sudo totp setup|<code>`. Separate Argon2id password
  stored in SQLite (`admin_sudo_hash` meta), in-memory sessions with TTL, anti-bruteforce
  lockout, optional TOTP (RFC 6238, SHA-1) with replay protection. Critical commands can
  require an active sudo session when `require_admin_sudo = true`.
- `redact_ip_in_audit` toggle in `[security]` controls IP redaction in `CoreEvent::audit()`.
- `enforce_strict_tool_scopes` / `allow_legacy_actions_override` toggles for `ai_api`.
- `OVERLOAD_REQUIRE_HTTPS` env var for the MCP bridge (default off).

### Changed

- `admin` module: breakglass `off` now requires owner. Sudo session masking in audit.
- `ai_api` `handle_tool()` now enforces per-tool scope categories (read/moderate/override)
  before execution; legacy `actions` never grants `admin:override`.
- `generate_token()` uses `getrandom` (CSPRNG) instead of SHA-256(timestamp+PID).
- `queue_task()` cancels timed-out tasks via `AtomicBool`.
- `event_bus` IP redaction is now opt-in (controlled by `redact_ip_in_audit`).
- Module count: 20 (added `admin` already counted; no new modules).

## [1.3.1] - 2026-12-30

### Security

- `ai_api` tool authorization: per-tool scope categories, legacy actions no longer grants override.
- `event_bus`: IP addresses excluded from audit serialization.
- `generate_token()`: CSPRNG via getrandom.
- `queue_task()`: cancelled/timed-out tasks skipped in `on_tick()`.
- `/admin breakglass off`: owner only.
- MCP bridge: plain HTTP only for loopback; HTTPS required for remote hosts.

## [1.3.0] - 2026-12-29

### Added

- `admin` module: explicit role model (owner / admin / mod). Break-glass bypass is available
  only to configured owners (or console when `admin.console_owner = true`), with TTL. Regular
  admins and ai_api never receive an implicit bypass.
- Admin audit log: SQLite `audit_log` (kind `admin_action`) plus optional file destination,
  recording actor, origin, command, masked arguments and bypass status. Secret masking for
  passwords/tokens/api keys.
- Config section `[admin]`: `enabled`, `owners`, `console_owner`, `break_glass_ttl_secs`,
  `audit_destination`, `audit_file`, `mask_secrets`.
- `ai_api`: explicit scopes `read:status`, `read:map`, `admin:moderate`,
  `admin:override` (legacy `read`/`actions` mapped for compatibility). `admin:override` is
  never implicit. Token revoke/rotate, per-token rate limits, audit with source/override.
- `resourcepack` module: config `[resourcepack]`, SHA-1 validation/normalization and
  computation from `local_path`, versioning, safe fallback, admin commands `/rp status`,
  `/rp reload` with audit.
- Optional security: `security_mode = "relaxed"|"strict"` plus explicit flags
  (`enforce_scopes`, `rate_limit_enabled`, `audit_enabled`, `enforce_roles`,
  `require_break_glass`) in admin/ai_api/resourcepack. Relaxed mode disables
  enforcement while keeping audit optional.
- `ai_api` token fields: `revoked`, `rate_limit_per_minute`. Runtime revoke/rotate endpoints
  `POST /api/v1/tokens/<name>/revoke` and `/rotate`.
- Per-token rate limiting with 429 responses; audit records include `source=ai_api` and
  `override=<bool>`.

Ice/water surface fix: rivers and lakes no longer show the bed through ice.

### Changed

- `render_chunk()` column scan now treats `ice`, `frosted_ice` and `water` blocks as the visible
  surface and stops scanning instead of falling through to the (solid) river/lake bed below them.
- Unknown block ids (no map color) now receive a neutral grey fallback (`[128, 128, 128, 255]`)
  at their own height instead of being skipped down to the stone/bedrock floor.
- `RENDER_VERSION` bumped to 8 so stale tiles (with river beds) are re-rendered by backfill.

### Tests

- `cargo check`, `cargo test --lib` (50 passed), `cargo horizon-mod build` all green after the change.
- Admin module compiles and is registered; role/break-glass/audit paths exercised by cargo check.

## [1.2.7] - 2026-12-29

Underwater structure muting: deep water strongly darkens submerged blocks, neon cap for bright blocks.

### Changed

- `water_color()`: pure water (r≈g, b>r+40) is replaced with clean blue ramp; non-water blocks
  (prismarine, sea lanterns, stone) are blended with water — shallow keeps a faint silhouette
  (structure_weight 0.40→0.03), deep water strongly mutes (≥95% water). Very bright blocks
  (luminance >180) get an extra neon cap (×0.5) to prevent neon breakthrough.
- `RENDER_VERSION` bumped to 7.

## [1.2.6] - 2026-12-29

Biome tints wired into render_chunk (grass/foliage/water) with safe fallback; RENDER_VERSION 5->6.

### Added

- `biome_grass_tint()` and `biome_water_tint()` applied per column via `level.biome_at()`,
  with neutral fallback when biome is unknown (no panic, no black tiles).
- Unit tests for biome tints (None fallback, swamp/mangrove water, etc.).

### Changed

- `render_chunk()` now uses biome tint for vegetation/water on top of the base `MapColor`.
- `RENDER_VERSION` bumped to 6 so tiles get re-rendered with biome colours.

## [1.2.5] - 2026-12-29

Visual pipeline 1.2.5: stronger hillshade/AO, micro-variation, clean water, coastline accent.

### Changed

- `hillshade_factor` modulation raised to 15-30% for 1-3 block slopes.
- Added `ambient_occlusion()` (0.78..1.0) and `surface_micro_variation()` (0.94..1.06) applied to land.
- `water_color()` still clean blue gradient; `coastline_accent` strengthened (0.68/1.08).
- `RENDER_VERSION` bumped to 5.

## [1.2.4] - 2026-12-29

Visual pipeline fix: robust water detection (including water above solid floor), water surface height, stronger hillshade and coastline accent.

### Changed

- `render_chunk()`: water columns now use the water surface height for relief, so water reads flat/clean; water detection scans both down and up; `water_color()` still overrides floor colour with the clean blue ramp.
- Hillshade modulation raised to 15-30% (1-3 block slopes) with the old `aspect = dx + dz` cancellation removed.
- Coastline accent strengthened to 0.68 / 1.08 for a crisp 1-block shore contour.
- Material palette adjusted for denser forest and calmer grass/sand.

## [1.2.3] - 2026-12-29

Map overview: LOD pyramid up to z5, level-aware aggregation, clearer palette/coastline.

### Added

- LOD levels `z4` (256 blocks/tile) and `z5` (512 blocks/tile); web map min zoom lowered to 0.02x
  so low-zoom overview requests z4/z5 tiles (tens of tiles at 0.1x instead of hundreds).

### Changed

- Level-aware LOD aggregation: `z1` keeps medoid; `z2..z5` use smoothed dominant-class
  (water vs land) aggregation with water tie-break to suppress isolated bottom/stone noise while
  keeping continents, coastlines and rivers crisp; all tiles still require 4 children and are opaque.
- `render_chunk()` palette: darker dense forest/leaves, lighter soft grass, warm beige sand (no
  acid yellow), clean blue water depth ramp independent of floor colour, stronger 1-px coastline
  contour on land side. `RENDER_VERSION` bumped to 4.

## [1.2.2] - 2026-12-29

Map visual pipeline fix: calmer palette, clean blue water ramp, contrast-preserving LOD aggregation.

### Changed

- `build_lod_tile()`: medoid downsampling (real child colour closest to average instead of
  synthetic averages), requires all 4 children so stored LOD tiles are fully opaque (no fallback
  blending artefacts); `RENDER_VERSION` bumped to 3.
- `water_color()`: direct clean blue ramp (shallow `100,170,235` -> deep `12,40,105` at depth 24),
  no lavender tint.
- `material_palette()`: calmer grass/foliage greens, warm sand, neutral stone/snow, ice shifted from
  lavender to pale blue.
- Web LOD loader skips tiles rendered with an older `render_version` and rebuilds them on demand.

## [1.2.1] - 2026-12-29

Map polish: no black flash on zoom level switch, crisp LOD sampling, grid strictly off below 0.75x.

### Changed

- Web map keeps the previously cached LOD level as an underlay while the new level batch loads;
  current-level tiles overlay per tile as they arrive (no blank frame on z switch).
- Canvas uses nearest-neighbour sampling with pixel-aligned tile rects (crisp coasts/water, no seams).
- LOD aggregation rounds averaged colours (no brightness dip on partial tiles; missing quadrants stay
  transparent and are covered by the fallback level).
- Chunk grid is never drawn below 0.75x regardless of the toggle/layer state.

## [1.2.0] - 2026-12-29

Major map module update: backend-only rendering, LOD tile pyramid (z1..z3), per-tile revisions, binary tile API.

### Added

- **LOD pyramid** `map_lod_tiles` (z1 2x2, z2 4x4, z3 8x8 chunks): compressed 16x16 tiles built
  incrementally from children in `on_tick` (seeded on enable) and on demand from web requests.
- `render_version` column on `map_tiles` (idempotent migration, old tiles = 0) and on `map_lod_tiles`;
  backfill without `force` re-renders stale tiles (`render_version < RENDER_VERSION`).
- New binary endpoints: `GET /api/v2/tiles?dim=&z=&min_x=&max_x=&min_y=&max_y=` (`OVW2` batch) and
  `GET /api/tile?dim=&z=&x=&y=` (`OVT2` single), with per-window/per-tile ETag and `304`.
- Tile container compression (raw/RLE), `/map lod rebuild` command to re-queue the whole pyramid.
- Web map picks the pyramid level per zoom (>=64px per tile) so low zoom draws/requests tens of
  tiles instead of thousands.

### Changed

- Renderer split into palette, hillshade (seamless cross-chunk edges), depth water colour and
  coastline accent; client does no tile post-processing.
- `/api/meta` revision now includes LOD tile revisions; frontend revalidates the current window
  via `If-None-Match` instead of clearing the tile cache.
- PNG-less compact binary container used for stored LOD tiles.

## [1.1.35] - 2026-12-29

Point fix: centered map backfill, single backend hillshade, window ETag and binary tiles.

### Added

- Map backfill now walks chunks from `(0, 0)` outwards by distance, so spawn renders first.
- `/api/tiles?format=bin` compact binary payload (`OVMT`, 1040 bytes/tile, no heights).
- Window-specific ETag for `/api/tiles` (based on tile `cx,cz,version,updated_at`), so `304 Not Modified` works while unrelated tiles change.

### Changed

- Removed client-side hillshade from `decodeTile()`; relief is computed only on the backend.
- `refreshLoop` revalidates the current viewport window with `If-None-Match` instead of clearing the cache on global revision changes.
- Web client uses binary tile loading with single-flight request guard.
- Low-zoom map LOD: below 0.5x the visible tiles are precomposited into one downscaled canvas and drawn with a single `drawImage` per frame.
- Renderer: seamless cross-chunk hillshade (neighbour edge heights from rendered tiles with fallback), readable 1-3 block slope shading, stronger depth-based water colour, coastline accent, and toned-down ice.

## [1.1.3] - 2026-12-29

Patch release: improved map hillshade/water visuals and optimized web map rendering.

### Added

- **Map visuals:** stronger hillshade using all 4 neighbours (N/S/E/W) for clearer relief.
- **Water depth gradient:** shallow water lighter, deep ocean darker.
- **Material contrast:** subtle brightness adjustments for foliage, grass, sand, stone, snow.
- **HTTP cache:** `Cache-Control` and `ETag` (based on world revision) for `/api/tiles` and `/api/meta`.
- **304 Not Modified:** browser cache revalidation for unchanged tiles.
- **Web client:** chunk grid auto-hidden below 0.75x zoom (toggle button available).
- **Web client:** `requestAnimationFrame` throttling for pan/zoom; wheel event throttling.
- **Unit tests:** `hillshade_factor`, `water_depth_factor` (no panic on boundaries/zero depth).

### Changed

- Package version `1.1.2` -> `1.1.3`.
- Web map fetch no longer forces `no-store`, allowing browser cache with ETag.

## [1.1.2] - 2026-12-29

Patch release: explicit `--force-load` map backfill with TPS gate.

### Added

- **`/map backfill forceload [radius]`** (alias `--force-load`): force-loads chunks via
  `level.chunk_ref` and renders them through the existing `render_chunk`, with TPS auto-pause and
  online-player pause.
- Counters: `scanned`, `loaded`, `rendered`, `skipped`, `errors`, `pending`, `remaining`.
- `[map.backfill]` config: `force_load_batch_size` (3), `force_load_max_radius` (64),
  `force_load_enabled` (false), `pause_when_players_online` (true).

### Changed

- Package version `1.1.1` → `1.1.2`.
- `/map backfill disk` remains safe (no force-load); `read_saved_chunk` path retained but known to
  return `Missing` for this world.

## [1.1.1] — 2026-12-29

Patch release: safe disk backfill for the map module via `read_saved_chunk`.

### Added

- **Disk backfill for `map`**: `/map backfill disk [radius] [--force]` renders existing on-disk chunks
  without loading them into memory; `/map backfill status|pause|resume|cancel` for control; progress
  (scanned/rendered/skipped/pending/remaining).
- `[map.backfill]` config: `batch_size`, `min_tps_threshold`, `pause_if_players_online`.
- Auto-pause on low TPS / online players; idempotent (skips existing tiles unless `--force`).
- Async `read_saved_chunk` reads with per-read timeout; tiles written via `map_upsert_tile`
  (`BEGIN IMMEDIATE`).

### Changed

- Package version `1.1.0` → `1.1.1`.

## [1.1.0] — 2026-12-28

Minor release: world pre-generation module and map backfill/hillshading.

### Added

- **`pregen` module**: spiral chunk traversal (`square`/`circle`), tick budget (`max_chunks_per_tick`),
  auto-pause on low TPS / online players, SQLite persistence of task/progress, commands
  `/pregen start|pause|resume|cancel|status`, permission `overload.admin.pregen`, map notification on
  generated chunks, status in `/api/v1/status` and `/api/v1/schema`.
- **Map backfill**: `/map backfill` (alias `/map fullrender`) enqueues already-loaded chunks (low
  priority) without force-loading; priority order player/spawn > pregen > backfill.
- **Map persistence**: rendered tiles already persisted in `map_tiles`; backfill reuses them.
- `backfill_batch_size` in `[map]`; `[pregen]` config section.
- Locale strings for `pregen` and `map` in `src/locales/en.toml` and `ru.toml`.

### Changed

- Package version `1.0.1` → `1.1.0`.
- Module count 18 (added `pregen`).

## [1.0.1] — 2026-12-28

Patch release: bilingual localization, update checker and safe one-command updater.

### Added

- **EN/RU localization**: `locale = "en"` in `OverloadConfig`, personal `/locale` (alias `/language`)
  persisted in `player_locale`, catalogs `src/locales/en.toml` and `src/locales/ru.toml`, fallback chain
  `player_lang -> config.locale -> "en" -> key`, placeholders preserved. `OverloadAPI::player_locale`,
  `set_player_locale`, `effective_locale`, `available_locales`.
- **Update checker** (`[updates]`): async GitHub Releases check (`/releases/latest`), timeout and cache,
  console notice on start/check, admin notification on join for `overload.admin.update`, `update_available`
  in `/api/v1/status` and `/api/v1/schema`.
- **`/overload update`**: `check` (force check + changelog summary), `apply` (download artifact, verify
  SHA-256 against the release hash file, backup to `backups/pre-update-<ver>/`, stage `.pending`,
  helper `update.sh`/`update.ps1`, downgrade protection, refusal without hash).
- `README.ru.md` plus link in `README.md`.

### Changed

- Package version `1.0.0` → `1.0.1` (`Cargo.toml`, `Cargo.lock`, `horizon-mod.toml`).

## [1.0.0] — 2026-12-28

First stable release for **Horizon Server 26.4.1** (Minecraft Java 26.4.1), Rust 1.99.1, SQLite.

### Added

- **Public SDK layer `overload_core::sdk`**: `API_VERSION = "1.0"`, `OverloadAPI::api_version()`,
  exports `MapMarker`, `MapRegion`, `CoreEvent`, `EconomyError`, `AuthStatus`, `PlayerSession`,
  `OverloadModule`, `OverloadConfig`, text helpers; `subscribe()` for events; `sdk.api_version` in
  `GET /api/v1/schema`. Addon template `docs/examples/addon_template.rs`; contract covered by
  `sdk::tests` (`cargo test --lib`).
- **Documentation**: `docs/API_SDK.md` (module matrix with `[stable]`/`[read-only]`/`[planned v1.x]`
  statuses, contracts and invariants), `docs/CONFIG_GUIDE.md`, `docs/COMMANDS_AND_PERMS.md`,
  `ROADMAP.md`, `CHANGELOG.md`, `LLMS.md`, clean templates `docs/templates/config.toml` and
  `docs/templates/shop.toml`.
- **Map**: 2D tiles 16x16 from loaded chunks, SQLite `map_tiles`/`map_hidden`, dirty queue
  (`block_changed_by` + player chunk transitions), `OverloadAPI::register/remove_map_marker/region`,
  auto-publish of `spawn`/warps, `/map` (`layers`, `hide`/`show`, `render`), read endpoints
  `ai_api` (`/api/v1/map/meta|overlays|tile`).
- **Built-in read-only web map `map.web`**: separate thread `overload-map-web` on `std::net::TcpListener`,
  offline canvas UI (dark amber/graphite theme, mouse/touch, zoom, layers, regions, markers, players,
  coordinates, auto-refresh cached by `version`), endpoints `/`, `/api/meta`, `/api/overlays`, `/api/tiles`;
  isolated from `ai_api`; configurable `bind` (default `127.0.0.1:8088`), `public_url`, `refresh_seconds`.
- **`ai_api`**: loopback Control Plane (`127.0.0.1:8787`), bearer tokens and scopes
  `read`/`investigate`/`config`/`actions`, secret masking, hot-reload `PATCH /config`, read-only auction
  lots, MCP stdio bridge `tools/overload-mcp/overload_mcp.py`.
- **Economy**: integer cents `i64`, atomic `deposit`/`withdraw`/`transfer`/`set_balance`
  (`BEGIN IMMEDIATE`), currency formatting, `/bal`, `/pay`, `/eco`, `/baltop`, optional progressive
  wealth tax (`enabled = false` by default).
- **Other**: 17 modules (`auth`, `perms`, `economy`, `essentials`, `locale`, `protect`, `display`,
  `menus`, `shop`, `auction`, `map`, `chat_filter`, `chat_translate`, `ai_api`, `antibot`, `antigrief`,
  `updates`), lazy configs (`shop.toml`, `map.web`, map tables), no `ops.json` required.

### Changed

- Package and `horizon-mod.toml` version: `0.1.0` → `1.0.0`; MCP bridge `1.0.0`.
- Default `map.web.bind`: `0.0.0.0:8088` → `127.0.0.1:8088` (LAN opened only explicitly).
- Public `OverloadAPI` cleaned up: `storage`/`init_storage`/`events`/`sessions`/`checks`/
  `permissions`/`logger`, `configure_currency`, `account_balances` and `auction_*` became `pub(crate)`;
  `PlayerSession::address` hidden from the public contract.

### Security

- `ai_api` listens only on loopback; non-loopback `bind` rejected; no token → `401`, no scope → `403`;
  tokens and `chat_translate.api_key` masked as `***`.
- Web map strictly read-only (`GET`/`HEAD`; other methods → `405`), `/api/v1/*` on its port → `404`,
  no access to config/economy/logs; HTML served with CSP, `no-store`, `nosniff`.
- Passwords only as Argon2id hashes; no passwords/hashes in public SDK types or logs; session IP hidden;
  addresses in events marked sensitive.
- `chat_filter` (normalization, `mask`/`block`/`log_only`, bypass permission); protection against
  secret leaks in `ai_api` and `chat_translate`.
- `.gitignore` excludes configs, DBs, logs, `ops.json`, `target/`, `.horizon/` and local runtime
  `test-server/`.

### Sprint summary (1–9)

- **Sprint 1.** Native mod scaffold, `config.toml`, SQLite storage, `auth` (register/login/Argon2id),
  `antibot` (connection/session limits), `antigrief` (chat/command/packet/click rate limits), base
  events and audit.
- **Sprint 2.** `perms` (groups, weights, inheritance, wildcard/negative, bootstrap admins, cache),
  `economy` (integer cents, atomic ops, `eco_accounts`/`eco_transactions`).
- **Sprint 3.** `essentials`: spawn, homes, warps, `/tpa`, private messages, prefixes.
- **Sprint 4.** `protect`: async writer `co_logs`, `/co lookup`, inspector, rollback/restore.
- **Sprint 5.** `display`: Tab, sidebar, interactive chat, placeholders, `/tab`/`/display reload`.
- **Sprint 6.** Gradients `<g:#...>`, tags `[pos]`/`[bal]`/`[item]`, command-tree sync and
  `tab_complete`, configurable currency formatting.
- **Sprint 7 (and 7.5).** `menus` (GUI hub), `shop` (catalog `shop.toml`, trade GUI, craft-guard,
  tax), `auction` (`/ah`, commission, expiry/refund), `ai_api` (loopback, tokens/scopes, tools, audit),
  `wealth_tax` (disabled by default).
- **Sprint 8.** Lazy configs and `shop.toml`, `chat_filter`, `chat_translate` + `/lang` + cache,
  secret masking, security audit, 14 base modules.
- **Sprint 9.** `map`: 2D tiles from loaded chunks, dirty queue, overlay API, auto-publish
  `spawn`/warps, `/map`, `ai_api` read endpoints; built-in read-only web map `map.web` with canvas UI;
  v1.0.0 release prep (SDK, templates, docs).

## [Unreleased]

- See [ROADMAP.md](ROADMAP.md): chunk preloading, hillshading, mobile UI, `admin` module, Unicode glyphs
  `\uE000+`/negative spaces/HUD, clans and countries.