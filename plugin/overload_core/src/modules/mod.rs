//! Built-in OverloadCore modules.

pub mod admin;
pub mod ai_api;
pub mod antibot;
pub mod antigrief;
pub mod auction;
pub mod auth;
pub mod chat_filter;
pub mod chat_translate;
pub mod display;
pub mod economy;
pub mod essentials;
pub mod locale;
pub mod map;
pub mod menus;
pub mod perms;
pub mod pregen;
pub mod protect;
pub mod resourcepack;
pub mod shop;
pub mod updates;
use mod_api::ServerHost;

use crate::api::OverloadAPI;

/// Re-sends the command tree to one online player (after `/login`, `/register` or a direct
/// permission change) so mobile/desktop completions reflect the current permission filter.
pub(crate) fn resync_command_tree_for(host: &mut dyn ServerHost, uuid: u128) {
    if let Some(player) = host.player(uuid) {
        let _ = host.player_resend_command_tree(player);
    }
}

/// Re-sends the filtered command tree to every online player after a group/node mutation.
pub(crate) fn resync_command_trees_all(host: &mut dyn ServerHost, api: &OverloadAPI) {
    for session in api.sessions().all() {
        if let Some(player) = host.player(session.uuid) {
            let _ = host.player_resend_command_tree(player);
        }
    }
}
