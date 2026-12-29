//! OverloadCore — modular server core for Horizon Server 26.4.1.
//!
//! This file is the only `impl Hooks` in the crate: Horizon hooks are routed into the core
//! runtime (`src/core/`) and the modules under `src/modules/` (`auth`, `antibot`, `antigrief`).

#![allow(dead_code)]
mod api;
mod core;
mod modules;

/// Stable public addon SDK facade (see `docs/API_SDK.md`).
pub mod sdk;

use std::sync::{Arc, OnceLock};

use mod_api::{
    AttackEntityEvent, BlockChangedByEvent, BreakBlockEvent, ClientInformationUpdatedEvent,
    ConnectionAcceptedEvent, ContainerClickEvent, ContainerOpeningEvent,
    EntityInteractSpecificEvent, Flow, Hooks, HostSide, ItemTossEvent, LeftClickBlockEvent,
    LevelHost, MenuClickedEvent, MenuClosedEvent, PlayerClientLoadedWorldEvent, PlayerCommandEvent,
    PlayerCommandsSentEvent, PlayerContainerCloseEvent, PlayerContainerOpenEvent,
    PlayerLeavingEvent, PlayerLoginStartEvent, PlayerLoggedInEvent, PlayerLoggedOutEvent,
    PlayerMoveEvent, PlayerPickItemEvent, PlayerSwapHandsEvent, RegisterCommandsEvent,
    ReplaceVanillaCommandsEvent, RightClickBlockEvent, RightClickItemEvent, RunModCommandEvent,
    ServerChatEvent, ServerHost, ServerStartedEvent, ServerStoppingEvent, ServerTickEvent,
    ServerTickPhase, ServerboundPacketEvent, TabCompleteEvent, UseItemOnBlockEvent,
};

use crate::{
    api::OverloadAPI,
    core::module::OverloadModule,
    core::runtime::OverloadRuntime,
};

static RUNTIME: OnceLock<OverloadRuntime> = OnceLock::new();

pub(crate) fn runtime() -> Option<&'static OverloadRuntime> {
    RUNTIME.get()
}

fn init_runtime() -> &'static OverloadRuntime {
    RUNTIME.get_or_init(|| {
        let modules: Vec<&'static dyn OverloadModule> = vec![
            &crate::modules::admin::ADMIN,
            &crate::modules::auth::AUTH,
            &crate::modules::perms::PERMS,
            &crate::modules::economy::ECONOMY,
            &crate::modules::essentials::ESSENTIALS,
            &crate::modules::locale::LOCALE,
            &crate::modules::pregen::PREGEN,
            &crate::modules::protect::PROTECT,
            &crate::modules::resourcepack::RESOURCEPACK,
            &crate::modules::chat_filter::CHAT_FILTER,
            &crate::modules::chat_translate::CHAT_TRANSLATE,
            &crate::modules::display::DISPLAY,
            &crate::modules::menus::MENUS,
            &crate::modules::shop::SHOP,
            &crate::modules::auction::AUCTION,
            &crate::modules::map::MAP,
            &crate::modules::ai_api::AI_API,
            &crate::modules::antibot::ANTIBOT,
            &crate::modules::antigrief::ANTIGRIEF,
            &crate::modules::updates::UPDATES,
        ];
        OverloadRuntime::new(Arc::new(OverloadAPI::new()), modules)
    })
}

/// Runs the pre-login guard (`auth`) and then the click rate limit (`antigrief`) for a player.
fn guard_interaction(rt: &OverloadRuntime, uuid: u128) -> Flow {
    let flow = crate::modules::auth::on_interaction(rt.api(), uuid);
    if !matches!(flow, Flow::Continue) {
        return flow;
    }
    crate::modules::antigrief::on_click(rt.api(), uuid)
}

/// Same as [`guard_interaction`] for a hook without an explicit player: the acting player is
/// resolved through the host. Hooks without an acting player are never blocked.
fn guard_acting(rt: &OverloadRuntime, host: &dyn ServerHost) -> Flow {
    match host.players().acting_player() {
        Some(player) => guard_interaction(rt, player.uuid()),
        None => Flow::Continue,
    }
}

#[derive(Default)]
struct OverloadCore;

#[mod_api::horizon_mod]
impl Hooks for OverloadCore {
    // --- lifecycle -------------------------------------------------------------------------

    fn server_started(&self, host: &mut dyn ServerHost, event: &mut ServerStartedEvent) {
        init_runtime().start(host, event.dedicated);
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, _: &mut ServerStoppingEvent) {
        if let Some(runtime) = runtime() {
            runtime.stop(host);
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        if let Some(runtime) = runtime() {
            runtime.tick(host);
        }
    }

    // --- connections and sessions (antibot + auth) -----------------------------------------

    fn connection_accepted(&self, event: &mut ConnectionAcceptedEvent<'_>) -> Flow {
        match runtime() {
            Some(rt) => crate::modules::antibot::on_connection_accepted(rt.api(), event),
            None => Flow::Continue,
        }
    }

    fn player_login_start(&self, event: &mut PlayerLoginStartEvent<'_>) -> Flow {
        match runtime() {
            Some(rt) => crate::modules::antibot::on_login_start(rt.api(), event),
            None => Flow::Continue,
        }
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        if let Some(rt) = runtime() {
            crate::modules::auth::on_player_logged_in(host, rt.api(), event.player, event.name);
        }
    }

    fn player_leaving(&self, host: &mut dyn ServerHost, event: &mut PlayerLeavingEvent<'_>) {
        if let Some(rt) = runtime() {
            crate::modules::auth::on_player_leaving(host, rt.api(), event.player);
        }
    }

    fn player_logged_out(&self, _host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        crate::modules::essentials::on_player_logout(event.player);
        crate::modules::chat_translate::on_player_logout(event.player);
        if let Some(rt) = runtime() {
            crate::modules::auth::on_player_logged_out(rt.api(), event.player, event.name);
        }
    }

    fn client_information_updated(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ClientInformationUpdatedEvent<'_>,
    ) {
        crate::modules::chat_translate::on_client_information(event.player, &event.new.language);
    }

    fn player_client_loaded_world(
        &self,
        _host: &mut dyn ServerHost,
        _event: &mut PlayerClientLoadedWorldEvent<'_>,
    ) {
        // The login prompt is sent from `player_logged_in` and repeated from the server tick.
    }

    // --- chat, commands, movement, packets --------------------------------------------------

    fn server_chat(&self, host: &mut dyn ServerHost, event: &mut ServerChatEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        let flow = crate::modules::auth::on_chat(rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::antigrief::on_chat(rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        crate::modules::essentials::on_chat(rt.api(), event);
        crate::modules::display::on_chat(host, rt.api(), event)
    }

    fn player_command(&self, _host: &mut dyn ServerHost, event: &mut PlayerCommandEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        let flow = crate::modules::auth::on_command(rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        crate::modules::antigrief::on_command(rt.api(), event)
    }

    fn player_move(&self, _host: &mut dyn ServerHost, event: &mut PlayerMoveEvent) -> Flow {
        match runtime() {
            Some(rt) => crate::modules::auth::on_move(rt.api(), event),
            None => Flow::Continue,
        }
    }

    fn serverbound_packet(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ServerboundPacketEvent<'_>,
    ) -> Flow {
        match runtime() {
            Some(rt) => crate::modules::antigrief::on_packet(rt.api(), event.player),
            None => Flow::Continue,
        }
    }

    // --- commands ---------------------------------------------------------------------------

    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        crate::modules::admin::register_commands(event);
        crate::modules::auth::register_commands(event);
        crate::modules::perms::register_commands(event);
        crate::modules::economy::register_commands(event);
        crate::modules::essentials::register_commands(event);
        crate::modules::locale::register_commands(event);
        crate::modules::pregen::register_commands(event);
        crate::modules::protect::register_commands(event);
        crate::modules::resourcepack::register_commands(event);
        crate::modules::display::register_commands(event);
        crate::modules::menus::register_commands(event);
        crate::modules::shop::register_commands(event);
        crate::modules::auction::register_commands(event);
        crate::modules::map::register_commands(event);
        crate::modules::updates::register_commands(event);
        crate::modules::chat_translate::register_commands(event);
    }

    fn replace_vanilla_commands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ReplaceVanillaCommandsEvent<'_>,
    ) {
        // Private messages: take over vanilla /msg and its aliases so the permission node and
        // the custom delivery format apply.
        event.roots.push("msg".into());
        event.roots.push("w".into());
        event.roots.push("tell".into());
        // `/scoreboard` is a documented alias of `/sb` (the per-player sidebar toggle).
        event.roots.push("scoreboard".into());
    }

    fn player_commands_sent(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut PlayerCommandsSentEvent<'_>,
    ) {
        if let Some(rt) = runtime() {
            crate::modules::display::on_player_commands_sent(rt.api(), event);
        }
    }

    fn tab_complete(&self, host: &mut dyn ServerHost, event: &mut TabCompleteEvent<'_>) {
        if let Some(rt) = runtime() {
            crate::modules::display::on_tab_complete(host, rt.api(), event);
        }
    }

    fn run_mod_command(&self, host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        let flow = crate::modules::auth::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::admin::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::perms::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::economy::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::essentials::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::protect::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::resourcepack::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::display::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::menus::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::shop::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::auction::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::map::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::updates::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        let flow = crate::modules::pregen::run_mod_command(host, rt.api(), event);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        crate::modules::chat_translate::run_mod_command(host, rt.api(), event)
    }

    // --- virtual menus ----------------------------------------------------------------------

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut MenuClickedEvent) {
        if let Some(rt) = runtime() {
            crate::modules::menus::on_menu_clicked(host, rt.api(), event);
        }
    }

    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
        crate::modules::menus::on_menu_closed(event);
    }

    // --- interactions -----------------------------------------------------------------------

    fn right_click_block(&self, host: HostSide, event: &mut RightClickBlockEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        let HostSide::Server(server) = host else {
            return Flow::Continue;
        };
        let flow = guard_interaction(rt, event.click.player);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        crate::modules::protect::on_block_click(
            server,
            rt.api(),
            event.click.player,
            event.click.dimension.key().id(),
            event.click.pos,
        );
        Flow::Continue
    }

    fn right_click_item(&self, host: HostSide, event: &mut RightClickItemEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        if !matches!(&host, HostSide::Server(_)) {
            return Flow::Continue;
        }
        guard_interaction(rt, event.click.player)
    }

    fn use_item_on_block(&self, host: HostSide, event: &mut UseItemOnBlockEvent<'_>) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        if !matches!(&host, HostSide::Server(_)) {
            return Flow::Continue;
        }
        guard_interaction(rt, event.click.player)
    }

    fn left_click_block(&self, host: &mut dyn ServerHost, event: &mut LeftClickBlockEvent) -> Flow {
        let Some(rt) = runtime() else {
            return Flow::Continue;
        };
        let flow = guard_acting(rt, host);
        if !matches!(flow, Flow::Continue) {
            return flow;
        }
        if let Some(player) = host.players().acting_player() {
            let uuid = player.uuid();
            if let Some(dimension) = player.dimension(host).map(|dim| dim.to_string()) {
                crate::modules::protect::on_block_click(
                    host,
                    rt.api(),
                    uuid,
                    &dimension,
                    event.pos,
                );
            }
        }
        Flow::Continue
    }

    fn break_block(&self, host: &mut dyn ServerHost, _event: &mut BreakBlockEvent<'_>) -> Flow {
        match runtime() {
            Some(rt) => guard_acting(rt, host),
            None => Flow::Continue,
        }
    }

    fn attack_entity(&self, host: &mut dyn ServerHost, _event: &mut AttackEntityEvent<'_>) -> Flow {
        match runtime() {
            Some(rt) => guard_acting(rt, host),
            None => Flow::Continue,
        }
    }

    fn entity_interact_specific(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut EntityInteractSpecificEvent<'_>,
    ) -> Flow {
        match runtime() {
            Some(rt) => guard_acting(rt, host),
            None => Flow::Continue,
        }
    }

    fn container_click(&self, _host: &mut dyn ServerHost, event: &mut ContainerClickEvent<'_>) -> Flow {
        match runtime() {
            Some(rt) => guard_interaction(rt, event.player),
            None => Flow::Continue,
        }
    }

    fn container_opening(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ContainerOpeningEvent<'_>,
    ) -> Flow {
        match runtime() {
            Some(rt) => guard_interaction(rt, event.player),
            None => Flow::Continue,
        }
    }

    fn player_container_open(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerContainerOpenEvent<'_>,
    ) {
        crate::modules::protect::on_container_open(host, event);
    }

    fn player_container_close(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerContainerCloseEvent<'_>,
    ) {
        if let Some(rt) = runtime() {
            crate::modules::protect::on_container_close(host, rt.api(), event);
        }
    }

    fn block_changed_by(&self, level: &dyn LevelHost, event: &mut BlockChangedByEvent<'_>) {
        if let Some(rt) = runtime() {
            crate::modules::protect::on_block_changed(rt.api(), level, event);
            crate::modules::map::on_block_changed(rt.api(), level, event);
        }
    }

    fn item_toss(&self, _host: &mut dyn ServerHost, event: &mut ItemTossEvent) -> Flow {
        match runtime() {
            Some(rt) => guard_interaction(rt, event.player),
            None => Flow::Continue,
        }
    }

    fn player_pick_item(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut PlayerPickItemEvent<'_>,
    ) -> Flow {
        match runtime() {
            Some(rt) => guard_interaction(rt, event.player),
            None => Flow::Continue,
        }
    }

    fn player_swap_hands(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut PlayerSwapHandsEvent<'_>,
    ) -> Flow {
        match runtime() {
            Some(rt) => guard_interaction(rt, event.player),
            None => Flow::Continue,
        }
    }
}
