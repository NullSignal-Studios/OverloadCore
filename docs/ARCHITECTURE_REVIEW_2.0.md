# OverloadCore 2.0 — Architecture Review

Status: **review only**. No source code or prior documents changed.
Reviewed documents: `AUDIT_2.0.md`, `ARCHITECTURE_2.0.md`, `SDK_SECURITY_MODEL.md`, `FEATURE_CONFIGURATION.md`,
`EXTRAS_ARCHITECTURE.md`, `MIGRATION_2.0.md`, `HOLOGRAMS_DESIGN.md`.

---

## A. Confirmed correct decisions

1. **Built-in modules remain in Core** (`ARCHITECTURE_2.0.md` §4, `EXTRAS_ARCHITECTURE.md` §1).
   Supported by `src/lib.rs::init_runtime()` (20 modules) and `docs/API_SDK.md` module matrix.
2. **Holograms as built-in module** (`HOLOGRAMS_DESIGN.md`, `ARCHITECTURE_2.0.md` §4).
   Uses confirmed Horizon Display entities (`host/displays.rs`, `host/entities.rs`).
3. **Per-player visibility confirmed** via `entity_set_visible_to` (`host/entities.rs` ~l.891).
4. **Single SQLite DB with lazy tables** (`src/api/storage.rs`, `ensure_map_tables`) — consistent with
   `HOLOGRAMS_DESIGN.md` §4.3.
5. **Permission system reuse** (`src/api/permissions.rs`, `src/modules/perms/`) — no new permission engine.
6. **Rich text/gradients reuse** (`src/api/text.rs::rich`) — Holograms design references it.
7. **Hot-reload thread discipline** for `protect`, `map`, `ai_api` (stop in `on_enable`) — good pattern.
8. **Compiled-in Extras honesty** (`SDK_SECURITY_MODEL.md` §2, `EXTRAS_ARCHITECTURE.md` §10) — correctly
   states no runtime isolation.
9. **No dynamic loading assumed** (all docs) — matches code (no dynamic loader found).
10. **Currency as integer cents** (`src/api/mod.rs::format_balance`, `EconomyError`) — invariant preserved.

---

## B. Found contradictions

B1. **SDK grouping as "minor if possible" vs major bump**
   - `MIGRATION_2.0.md` Phase 2 says "SDK grouping (minor if possible)".
   - `SDK_2.0_AUDIT.md` §8 and `AUDIT_2.0.md` §14 say grouped sub-APIs + `CoreEvent` non-exhaustive
     require a major bump.
   - Contradiction: adding `#[non_exhaustive]` to `CoreEvent` (`src/core/event_bus.rs`) is breaking.
   - Recommendation: state explicitly that SDK 2.0 is a major bump; grouping alone could be minor,
     but the event change is major.

B2. **Module master switches hot-reloadability**
   - `FEATURE_CONFIGURATION.md` §5 says module master switches are hot-reloaded via `on_enable`.
   - `SDK_SECURITY_MODEL.md`/`ai_api` section: `ai_api` master switch is read-only via PATCH
     (`src/modules/ai_api/mod.rs::handle_config_patch` rejects `ai_api` key).
   - Contradiction: not all master switches are hot-reloadable.
   - Recommendation: distinguish restart-required switches (`ai_api`, bind) from hot-reloadable ones.

B3. **Currency name "OC" vs configurable currency**
   - Requirement: one currency OC.
   - Current code: `EconomyConfig` has `currency_name`, `currency_symbol`, `symbol_position`
     (`src/core/config.rs`), applied via `OverloadAPI::configure_currency`.
   - Docs do not specify whether 2.0 fixes the name to "OC" or keeps it configurable.
   - Contradiction/ambiguity: requirement vs existing flexibility.

B4. **`publish` public vs restricted**
   - `SDK_SECURITY_MODEL.md` §4.2 recommends removing/restricting `publish`.
   - `HOLOGRAMS_DESIGN.md` §6.1/§6.2 still lists `publish` in API surface without restriction note.
   - Recommendation: align Holograms doc to security model (no public publish for Extras).

B5. **`OverloadModule` trait changes**
   - `ARCHITECTURE_2.0.md` §4.1 adds `dependencies()` and `on_reload()` with defaults.
   - `MIGRATION_2.0.md` Phase 3 covers updating modules, but does not list all 20+ modules that must
     compile (`src/lib.rs::init_runtime()`).
   - Risk: trait change touches every module; migration plan should enumerate.

---

## C. Architectural risks

C1. **Compiled-in Extras isolation (high)**
   - `src/sdk.rs` boundary is convention only; compiled-in addons can import `crate::api`.
   - `src/api/mod.rs::storage()` is `pub(crate)` but accessible within crate.
   - Mitigation proposed: CI lint. Enforceability unproven.

C2. **Hot reload without `on_disable` (medium)**
   - `src/modules/ai_api/mod.rs::handle_config_patch` calls `on_enable` only; `on_disable` skipped.
   - Most modules self-reset in `on_enable` (protect, map, ai_api stop threads first).
   - Fragile: any module forgetting self-reset leaks state. `reload_module` helper proposed but not
     implemented.

C3. **`CoreEvent` not non-exhaustive (medium)**
   - `src/core/event_bus.rs::CoreEvent` has no `#[non_exhaustive]`.
   - Adding variants breaks all match sites.

C4. **Placeholder extraction coupling (medium)**
   - Placeholder logic is private to `display` (`src/modules/display/mod.rs::placeholder_value`,
     `render_template`).
   - Holograms design proposes extraction; requires modifying display (approved in HOLOGRAMS doc).

C5. **Performance: per-player visibility (medium)**
   - `entity_set_visible_to` per viewer per hologram on join/change; O(players × holograms).
   - Cached but recomputed on changes; needs tick budget and caching discipline.

C6. **Orphaned entities after crash (medium)**
   - No entity iteration API in Horizon host (`src/.../host/entities.rs` has no list method).
   - Mitigation: store IDs + cleanup command; on-enable validation.

C7. **Text depth limit 512 nodes (medium)**
   - `display_set_text` refuses >512 component nodes.
   - Per-char gradients (HOLOGRAMS) may exceed; must cap line length.

C8. **Config `deny_unknown_fields` forward-compat (medium)**
   - `src/core/config.rs::OverloadConfig` uses `deny_unknown_fields`.
   - Newer config files fail on older binaries.

C9. **Economy currency configurability vs OC requirement (medium)**
   - `configure_currency` allows arbitrary name/symbol.
   - Requirement says one currency OC; decision needed.

C10. **Storage foreign keys unverified (low)**
    - `Database::open` pragma not checked in review; cascade for hologram lines uncertain.

---

## D. Unresolved questions

D1. Should `publish` be removed from public SDK entirely or split into Public/Internal events?
D2. Should `OverloadAPI::audit` be permission-gated or rate-limited?
D3. Can CI lint reliably ban `crate::api` imports in modules?
D4. Is a separate SDK crate feasible for 2.0?
D5. Should `OverloadAPI::new()` remain public?
D6. Should module master switches be hot-reloadable or restart-required?
D7. Should dependency violations be hard errors or auto-disable dependents?
D8. Should `deny_unknown_fields` be relaxed?
D9. Should Extras get namespaced KV storage?
D10. Should Holograms interaction be enabled by default?
D11. OC currency: fixed name or configurable with OC default?
D12. Deprecation window length for flat SDK methods.

---

## E. Recommendations before implementation

1. Resolve contradictions B1–B5 with explicit owner decisions.
2. Add `reload_module` helper and update hot-reload path before adding Holograms.
3. Extract placeholder helper from `display` only after approval (HOLOGRAMS prerequisite).
4. Define `PublicEvent`/`InternalEvent` split and restrict `publish` (security).
5. Enforce module `enabled` gates consistently (admin, display, chat_translate).
6. Add integration tests for SQLite and hook routing before major changes.
7. Document restart-required settings explicitly.
8. Decide OC currency policy.
9. Keep all changes additive until major bump; avoid silent removals.

---

## Decisions requiring owner approval

1. SDK 2.0 major vs minor bump strategy (B1).
2. Hot-reload vs restart-required for master switches (B2, D6).
3. OC currency: fixed or configurable (B3, D11).
4. `publish` removal vs event split (D1).
5. `deny_unknown_fields` relaxation (D8).
6. `OverloadAPI::new()` visibility (D5).
7. Placeholder extraction from display (C4).
8. Holograms interaction default and animation scope.
9. Whether to create a separate SDK crate (D4).
10. Deprecation window length (D12).

No implementation started. Awaiting owner review.