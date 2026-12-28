# OverloadCore — ROADMAP

Status after `v1.0.1` (Horizon Server 26.4.1, Rust 1.99.1, SQLite): 17 modules shipped, public SDK
`overload_core::sdk` (`API_VERSION = "1.0"`). This document lists what is **not** in v1.0.1 yet.

## 1. Map improvements

The 2D map (16x16 tiles) renders only **loaded chunks** (`chunk.loaded`), rate-limited by
`max_chunks_per_tick`, SQLite `map_tiles`/`map_hidden`, overlay API and the read-only web map
(`map.web`, loopback `127.0.0.1:8088` by default).

- **Chunk preloading (v1.x).** Render not-yet-loaded chunks safely: chunk loading/unloading callbacks,
  ticket-based loading, optional worker thread with CPU/budget caps so TPS stays stable. Depends on
  Horizon 26.4.1 exposing a safe async/preload API or a controlled worker.
- **Hillshading and elevation (v1.x).** Surface normals from heightmap, +3.5% cost, configurable
  hillshade intensity and sun angle, optional biome tinting and contour lines. Cost must stay within
  `on_tick` budget.
- **Mobile UI (v1.x).** Touch-first controls (pan, pinch-zoom, double-tap), responsive layout,
  safe-area handling, `devicePixelRatio > 1` rendering, offline-friendly assets (no CDN).
- **Streaming endpoint (v2).** Tile streaming protocol (SQLite or HTTP) for remote clients, auth,
  caching, query params `?dim=&x=&z=&zoom=`.
- **Vector overlays (v1.x).** SVG/PNG export of regions/markers, batched export, legend.

## 2. `admin` module

A dedicated admin module (not in v1.0.1):

- `/admin` hub/UI: player info, kick/ban, whitelist, economy adjustments, audit log viewer,
  backup/restore triggers.
- Integrates with `protect` (moderation: rollback/restore), `auth` (account state), `antibot`
  (ban/whitelist), `economy` (adjustments via `deposit/withdraw/set_balance`).
- Rights under `overload.admin.*` (separate from `overload.perm.admin`/`overload.protect.admin`),
  all actions audited, confirmations for destructive ops.
- Read-only views exposed to `ai_api` (`investigate`/`read`) and MCP.

## 3. Unicode glyphs and HUD

- **Custom glyphs `\uE000+` (Private Use Area).** Extend `display::rich`/text pipeline to render
  custom glyphs from a resource pack: range `\uE000..\uF8FF`, fallback to normal text when the pack
  is missing, graceful degradation.
- **Negative spaces.** Negative-space characters (zero-width and similar) for precise HUD/overlay
  alignment, with bounds checks against font metrics.
- **HUD.** Bossbar/actionbar/sidebar widgets driven by placeholders, periodic updates, API
  `render_glyphs()` (see `docs/API_SDK.md`, marked `[planned v1.x]`).
- **Resource pack.** Ship a default pack (`pack.mcmeta`, textures), auto-detect installed packs,
  document overrides.

## 4. Clans and nations (v2)

- **Clans (v1.x/v2).** Create/disband, roles (`leader`/`officer`/`member`), invites, chat,
  economy integration (cents, `BEGIN IMMEDIATE`), homes, claims, warps.
- **Nations/factions (v2).** Multi-clan alliances, diplomacy, territory, shared resources.
- **Moderation.** Extends `protect`: audit trail for clan actions, read-only API for
  economy/map/claims.
- **SDK events.** SQLite-backed storage, `ClanCreated`/`ClanJoined` (new `CoreEvent` variants),
  read-only views in `ai_api` and web map (`clans`/`nations` overlays).

## 5. SDK expansion

- `[planned v1.x]` in `docs/API_SDK.md`: `module_enabled`, read-only `protect` helpers
  (`last_actor`/`block_history`), `essentials` API (`spawn`/`warps`/`homes`/`teleport`), `economy`
  ledger, read-only `shop`/`auction` views, `chat_filter`/`chat_translate` helpers, `menus` widget API,
  localization keys.
- Dynamic addon loading without breaking ABI (careful semver of the OverloadCore SDK).
- `ai_api` improvements: registered tools, pagination, OpenAPI spec.
- Telemetry: TPS/MSPT/player counts in `GET /api/v1/status`, opt-in.
- Testing: fuzz for chat/commands, integration tests against `protect`/auth.

## 6. Quality and hardening

- Localization beyond EN/RU (community catalogs).
- Performance: chunk preloading, map render budgets, SQLite write batching review.
- Security review of `ai_api` tokens and web map exposure.
- Documentation parity (English primary, Russian mirror).