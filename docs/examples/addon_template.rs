//! Minimal compilable addon template for OverloadCore `v1.0.0` (SDK API 1.0).
//!
//! It demonstrates the stable `overload_core::sdk` facade only:
//! - an `OverloadModule` that registers a map region/marker and subscribes to a core event;
//! - a `/clan` command registration + handler with a permission check;
//! - integer-cent economy calls.
//!
//! Wiring into a compiled-in addon (see `docs/API_SDK.md` for a standalone mod template):
//! - add `static CLAN_ADDON: ClanAddon = ClanAddon;` to the module registry in `src/lib.rs`;
//! - call `clan_addon::register_commands(event)` from `Hooks::register_commands`;
//! - route `clan_addon::run_mod_command(host, rt.api(), event)` from `Hooks::run_mod_command`.
//!
//! The public `sdk` surface used here is covered by `cargo test --lib` (`sdk::tests`).

use mod_api::{
    Command, CommandSource, Flow, RegisterCommandsEvent, RunModCommandEvent, ServerHost,
};
use overload_core::sdk::{
    CoreEvent, EconomyError, MapMarker, MapRegion, OverloadAPI, OverloadConfig, OverloadModule,
    plain,
};

const MODULE_NAME: &str = "clan_addon";
const PERM_USE: &str = "overload.clan.use";
const REGION_ID: &str = "clan:example";
const MARKER_ID: &str = "clan:example:home";

/// Addon module; add `&CLAN_ADDON` to `init_runtime()` in `src/lib.rs`.
pub struct ClanAddon;

pub static CLAN_ADDON: ClanAddon = ClanAddon;

impl OverloadModule for ClanAddon {
    fn name(&self) -> &'static str {
        MODULE_NAME
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        // Pin the SDK major version; `api_version()` is part of the stable facade.
        if !api.api_version().starts_with("1.") {
            return Err(format!(
                "clan_addon requires OverloadCore SDK 1.x, got {}",
                api.api_version()
            ));
        }
        // Addon config lives in its own section or reuses existing flags; keep it lazy.
        if !config.map.enabled {
            return Ok(());
        }
        api.register_map_region(MapRegion {
            id: REGION_ID.into(),
            layer: "clans".into(),
            dim: "minecraft:overworld".into(),
            name: "Example Clan".into(),
            chunks: vec![[0, 0], [1, 0]],
            polygon: Vec::new(),
            fill_color: "#FFB30033".into(),
            border_color: "#FFB300".into(),
            meta: serde_json::json!({ "owner": "example", "tag": "EX" }),
        });
        api.register_map_marker(MapMarker {
            id: MARKER_ID.into(),
            layer: "clans".into(),
            dim: "minecraft:overworld".into(),
            x: 8.0,
            y: 64.0,
            z: 8.0,
            label: "Example Clan".into(),
            color: "#FFB300".into(),
            icon: "dot".into(),
        });
        // Event hook: handlers are synchronous and must stay short/non-blocking.
        api.subscribe("clan_addon_events", |event| {
            if let CoreEvent::PlayerJoined { name, .. } = event {
                let _ = name; // e.g. update a cached clan roster
            }
        });
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        api.remove_map_region(REGION_ID);
        api.remove_map_marker(MARKER_ID);
    }
}

/// Registers `/clan`; also add it to `display::player_commands_sent`/`tab_complete` allowlists if
/// the addon should be hidden from unauthenticated players or get completions.
pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("clan"));
    event.commands.push(Command::new("clan info"));
}

/// Routes `/clan ...`; returns `Flow::Continue` for unrelated commands.
pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("clan") {
        return Flow::Continue;
    }
    let uuid = match event.source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    };
    let lines = match uuid {
        Some(uuid) if api.has_permission(uuid, PERM_USE) => {
            let balance = api.format_balance(api.get_balance(uuid));
            vec![plain(format!(
                "Clan addon (SDK API {}) • balance: {balance}",
                api.api_version()
            ))]
        }
        Some(_) => vec![plain(format!(
            "Недостаточно прав: нужно право {PERM_USE}."
        ))],
        None => vec![plain("Команда доступна только игроку.")],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

/// Economy operations use integer cents (100 = 1.00) and atomic SQLite transactions.
#[allow(dead_code)]
pub fn reward_member(api: &OverloadAPI, player: u128) -> Result<i64, EconomyError> {
    api.deposit(player, 100, "clan_addon:reward")?;
    api.withdraw(player, 25, "clan_addon:fee")
}
