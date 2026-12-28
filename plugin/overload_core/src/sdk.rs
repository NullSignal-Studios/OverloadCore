//! Public addon SDK facade for OverloadCore.
//!
//! This is the only supported import surface for third-party addons and modules outside the core
//! implementation. It deliberately hides SQLite, storage rows and runtime internals.
//!
//! ```ignore
//! use overload_core::sdk::{
//!     API_VERSION, CoreEvent, EconomyError, MapMarker, MapRegion, OverloadAPI,
//! };
//!
//! fn enable_clan(api: &OverloadAPI) {
//!     api.register_map_region(MapRegion { /* ... */ });
//!     api.register_map_marker(MapMarker { /* ... */ });
//!     api.subscribe("clan_addon", |event| {
//!         if let CoreEvent::PlayerJoined { name, .. } = event {
//!             let _ = name;
//!         }
//!     });
//! }
//! ```
//!
//! See `docs/API_SDK.md` for the full contract and `examples/addon_template.rs` for a compilable
//! command + hook + map overlay example.

pub use crate::api::text::{colored, plain, rich};
pub use crate::api::{
    API_VERSION, AuthStatus, BlockReason, BlockStats, CoreEvent, EconomyError, MOD_ID, MapMarker,
    MapRegion, OverloadAPI, PlayerSession,
};
pub use crate::core::config::OverloadConfig;
pub use crate::core::module::OverloadModule;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_exposes_versioned_contract() {
        let api = OverloadAPI::new();
        assert_eq!(api.api_version(), API_VERSION);
        assert_eq!(API_VERSION, "1.0");
        assert_eq!(MOD_ID, "overload_core");
    }

    #[test]
    fn release_defaults_are_clean_and_safe() {
        let config = OverloadConfig::default();
        assert!(config.auth.enabled);
        assert!(config.antibot.enabled);
        assert!(config.antigrief.enabled);
        assert!(config.perms.enabled && config.perms.bootstrap_admins.is_empty());
        assert!(config.essentials.enabled);
        assert!(config.protect.enabled);
        assert!(config.display.enabled);
        assert!(config.economy.enabled && !config.economy.wealth_tax.enabled);
        assert!(config.menus.enabled);
        assert!(config.shop.enabled);
        assert!(config.auction.enabled);
        assert!(config.map.enabled);
        assert!(config.chat_filter.enabled);

        assert!(!config.chat_translate.enabled);
        assert_eq!(config.chat_translate.provider, "none");
        assert!(config.chat_translate.api_key.is_empty());
        assert!(config.chat_translate.endpoint.is_empty());

        assert!(!config.ai_api.enabled);
        assert_eq!(config.ai_api.bind, "127.0.0.1:8787");
        assert!(config.ai_api.tokens.is_empty());

        assert!(config.map.web.enabled);
        assert_eq!(config.map.web.bind, "127.0.0.1:8088");
        assert!(config.map.web.public_url.is_empty());
        assert_eq!(config.map.web.refresh_seconds, 3);
        assert_eq!(config.map.tile_storage, "sqlite");
    }

    #[test]
    fn sdk_overlay_contract_uses_public_types_only() {
        let api = OverloadAPI::new();
        api.register_map_marker(MapMarker {
            id: "sdk:marker".into(),
            layer: "example".into(),
            dim: "minecraft:overworld".into(),
            x: 0.0,
            y: 64.0,
            z: 0.0,
            label: "Example".into(),
            color: "#FFB300".into(),
            icon: "dot".into(),
        });
        api.register_map_region(MapRegion {
            id: "sdk:region".into(),
            layer: "example".into(),
            dim: "minecraft:overworld".into(),
            name: "Example".into(),
            chunks: vec![[0, 0]],
            polygon: Vec::new(),
            fill_color: "#FFB30033".into(),
            border_color: "#FFB300".into(),
            meta: serde_json::json!({}),
        });
        assert_eq!(api.map_markers().len(), 1);
        assert_eq!(api.map_regions().len(), 1);
        assert!(api.remove_map_marker("sdk:marker"));
        assert!(api.remove_map_region("sdk:region"));
    }
}
