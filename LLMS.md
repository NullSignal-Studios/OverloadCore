# LLMS.md — compact knowledge map of OverloadCore

This file is compact context for LLM/AI agents and new contributors. Full contracts are in `docs/`,
agent rules are in `AGENTS.md`.

## What OverloadCore is

Modular native core (`.hmod` + Rust `rlib`/`cdylib`) for **Horizon Server 26.4.1**
(Minecraft Java 26.4.1). Version `1.0.1`, public SDK `overload_core::sdk`, `API_VERSION = "1.0"`.
Stack: Rust 1.99.1 (`x86_64-pc-windows-gnu`), pinned Horizon SDK, SQLite (`rusqlite` bundled),
Argon2id, std-only HTTP (`ai_api`, `map.web`), Python stdlib MCP bridge.

## Facts that must not be confused

- The registry has **18 modules**: `auth`, `perms`, `economy`, `essentials`, `locale`, `protect`,
  `display`, `menus`, `shop`, `auction`, `map`, `chat_filter`, `chat_translate`, `ai_api`, `antibot`,
  `antigrief`, `updates`, `pregen` (16 base + `map` + `locale` + `updates` + `pregen`). Do not add invented modules;
  `core` is not a module, it is core/SDK.
- There is exactly **one `impl Hooks`** in `plugin/overload_core/src/lib.rs`; it routes Horizon hooks
  into `src/core/` and `src/modules/`.
- The public contract for addons is **only** `overload_core::sdk` (`src/sdk.rs`). Internals
  `Database`/`StorageError`/`OverloadRuntime`/`EventBus`/`SessionRegistry`/`ProtectionChecks`,
  `storage()`/`auction_*`/`configure_currency` stay `pub(crate)`.
- `PlayerSession::address` is hidden; `CoreEvent` address fields are sensitive data only for the core
  and must not be logged or exposed to players, maps or external services. Passwords/hashes, tokens,
  `api_key` are masked (`***`) in `ai_api`.
- Money is integer cents (`i64`); balance mutations only through `OverloadAPI::{deposit, withdraw,
  transfer, set_balance}` (SQLite `BEGIN IMMEDIATE` + `eco_transactions`). No floats, no direct
  `eco_accounts` writes.
- `ai_api` is loopback only (`127.0.0.1:8787`), disabled by default with `tokens = []`. Non-loopback
  bind is refused. Scopes: `read`, `investigate`, `config`, `actions`.
- `map.web` is a read-only HTTP server (`GET`/`HEAD`; `/api/v1/*` → `404`, other methods → `405`),
  disabled-network by default (`bind = "127.0.0.1:8088"`); LAN only via explicit `0.0.0.0:8088`.
- `chat_translate.enabled = false`, `api_key = ""`; `economy.wealth_tax.enabled = false`;
  `perms.bootstrap_admins = []`; `ops.json` is not required. Default groups: `default` (basic
  essentials nodes) and `admin` (`*`).
- Lazy resources: `config.toml` is generated compactly with explicit `enabled` per module; `shop.toml`
  only when `shop.enabled`; `map_tiles`/`map_hidden` only when `map.enabled`; disabled modules start
  no background threads.

## Where to look

| Path | What is there |
| --- | --- |
| `plugin/overload_core/src/lib.rs` | Single `impl Hooks`; thin routing of Horizon events into core |
| `src/sdk.rs` | Public SDK facade `overload_core::sdk` (`API_VERSION = "1.0"`, `OverloadAPI`, `MapMarker`, `MapRegion`, `CoreEvent`, `EconomyError`, `OverloadModule`, `OverloadConfig`, text) |
| `src/core/` | Config `config/overload_core/config.toml`, module registry (`OverloadModule`), internal event bus, runtime |
| `src/api/` | Internal facade `OverloadAPI`: sessions, auth status, anti-bot/anti-spam checks, logger, SQLite storage (`storage`/`init_storage`/`events`/`sessions`/`checks`/`permissions`/`logger` and `auction_*` are `pub(crate)`) |
| `src/modules/<name>/` | 18 modules; `map/web.rs` + `map/web_index.html` for the web map |
| `src/modules/locale/` | Personal UI/system locale (`/locale`, alias `/language`), stored in `player_locale` |
| `src/modules/updates/` | GitHub Releases checker (`[updates]`) and safe one-command updater (`/overload update`) |
| `docs/examples/addon_template.rs` | Addon skeleton (version check, command with `has_permission`, `CoreEvent` subscription, map marker/region, economy in cents); `sdk` contract covered by `sdk::tests` |
| `docs/` | `API_SDK.md`, `CONFIG_GUIDE.md`, `COMMANDS_AND_PERMS.md`, `templates/` |
| `tools/overload-mcp/` | Python MCP stdio bridge to `ai_api` |
| `test-server/` | Local runner for Horizon Server 26.4.1; only runner files tracked |

## Build and check

```bash
cd plugin/overload_core
cargo check
cargo test --lib
cargo horizon-mod build
```

- Windows env: `PATH` must include `cargo-horizon-mod`, w64devkit `bin` and `.cargo/bin`;
  `RUSTUP_TOOLCHAIN=1.99.1-x86_64-pc-windows-gnu`.
- `test-server/prepare-engine.ps1` copies the native DLL from the SDK build output into
  `test-server/engine/`; SHA-256 of `target/horizon-mod/native/<commit>/overload_core.dll` must
  equal `test-server/engine/overload_core.dll`.
- Do not commit `prepare-engine.ps1` output artifacts.

## Documentation

- `docs/API_SDK.md` — module matrix (`[stable]`/`[read-only]`/`[planned v1.x]`), contracts,
  invariants, `ai_api` and MCP, addon checklist.
- `docs/CONFIG_GUIDE.md` — configuration, lazy files, reload, security notes.
- `docs/COMMANDS_AND_PERMS.md` — commands and permissions per module.
- `README.md` — overview, build, run, network, Known Limitations.
- `ROADMAP.md` — planned work (chunk preloading, hillshading, mobile UI, `admin` module,
  Unicode glyphs, clans/countries).
- `CHANGELOG.md` — history through v1.0.1.
- `AGENTS.md` — contributor rules; `tools/overload-mcp/README.md` — MCP bridge.

## Safety

- No secrets in git: `.gitignore` excludes `config/`, DBs, logs, `ops.json`, `target/`, `.horizon/`,
  test-server runtime.
- `ai_api` and the web map are loopback by default; non-loopback bind for `ai_api` is refused.
- Bearer tokens, `chat_translate.api_key` masked as `***` in `/config` and `/schema`.
- Auth uses Argon2id; sessions and `CoreEvent` addresses are sensitive.
- Long-running/blocking work must not run on the server thread; use background threads with a stop
  path (see `protect`, `chat_translate`, `map`, `ai_api`, `updates`).
- Disabled modules must not start threads or create lazy files/tables.
- `on_enable` must be idempotent (hot reload calls it without `on_disable`).
- Money only in integer cents via `OverloadAPI`; no floats, no direct `eco_*` writes.