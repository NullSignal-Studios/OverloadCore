//! Lightweight LuckPerms-style permissions: groups, inheritance, weights, prefixes, wildcard
//! and negative nodes, plus per-user nodes and groups.
//!
//! The API (`OverloadAPI::has_permission` / `get_prefix`) serves hot-path checks from the
//! in-memory cache; every mutation here invalidates that cache.

use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{OverloadAPI, text::{colored, plain}},
    core::{
        config::OverloadConfig,
        module::OverloadModule,
    },
};

pub const PERM_ADMIN_NODE: &str = "overload.perm.admin";

pub struct PermsModule;

pub static PERMS: PermsModule = PermsModule;

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

impl OverloadModule for PermsModule {
    fn name(&self) -> &'static str {
        "perms"
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        if !config.perms.enabled {
            ENABLED.store(false, Ordering::Relaxed);
            api.permissions().invalidate();
            return Ok(());
        }
        ENABLED.store(true, Ordering::Relaxed);
        api.permissions().configure(&config.perms.bootstrap_admins);
        let db = api.storage().map_err(|error| error.to_string())?;
        db.seed_permission_defaults().map_err(|error| error.to_string())?;
        api.permissions().invalidate();
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        ENABLED.store(false, Ordering::Relaxed);
        api.permissions().invalidate();
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("perm group create <name:word> [weight:integer]"));
    // `text` (greedy) keeps wildcard nodes such as `*` and `overload.*` unquoted; the optional
    // trailing `true|false` is split from the node by `node_and_allowed`.
    event.commands.push(Command::new("perm group <name:word> setperm <node:text>"));
    event.commands.push(Command::new("perm group <name:word> setprefix <prefix:text>"));
    event.commands.push(Command::new("perm user <player:word> setgroup <group:word>"));
    event.commands.push(Command::new("perm user <player:word> setperm <node:text>"));
    event.commands.push(Command::new("perm check <player:word> <node:text>"));
}

fn word_arg<'a>(invocation: &'a CommandInvocation, name: &str) -> Option<&'a str> {
    invocation
        .arguments
        .iter()
        .find(|argument| argument.name == name)
        .and_then(|argument| match &argument.value {
            CommandArgumentValue::String(value) => Some(value.as_str()),
            _ => None,
        })
}

/// Splits a greedy `<node>` text into the node and an optional trailing `true|false`.
fn node_and_allowed(text: &str) -> (&str, bool) {
    let text = text.trim();
    let mut parts = text.rsplitn(2, char::is_whitespace);
    let last = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    if !rest.is_empty() && last.eq_ignore_ascii_case("true") {
        (rest, true)
    } else if !rest.is_empty() && last.eq_ignore_ascii_case("false") {
        (rest, false)
    } else {
        (text, true)
    }
}

fn int_arg(invocation: &CommandInvocation, name: &str) -> Option<i32> {
    invocation
        .arguments
        .iter()
        .find(|argument| argument.name == name)
        .and_then(|argument| match argument.value {
            CommandArgumentValue::Integer(value) => Some(value),
            _ => None,
        })
}

fn green(message: impl Into<String>) -> Text {
    colored(message, "green")
}

fn red(message: impl Into<String>) -> Text {
    colored(message, "red")
}

fn yellow(message: impl Into<String>) -> Text {
    colored(message, "yellow")
}

fn is_admin(api: &OverloadAPI, source: &CommandSource) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), PERM_ADMIN_NODE),
        _ => false,
    }
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("perm") {
        return Flow::Continue;
    }
    if !is_enabled() {
        let _ = host
            .commands()
            .feedback(colored("Модуль perms отключён в конфигурации.", "red"));
        return Flow::Cancel;
    }
    let allowed = is_admin(api, event.source);
    let mutates = event.command.literals.iter().any(|literal| {
        matches!(
            literal.to_ascii_lowercase().as_str(),
            "create" | "setperm" | "setprefix" | "setgroup"
        )
    });
    let lines = if allowed {
        handle_perm(host, api, event.command)
    } else {
        vec![red(format!("Недостаточно прав: нужно право {PERM_ADMIN_NODE}."))]
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    if allowed && mutates {
        crate::modules::resync_command_trees_all(host, api);
    }
    Flow::Cancel
}

fn handle_perm(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let lits: Vec<String> = invocation
        .literals
        .iter()
        .map(|literal| literal.to_ascii_lowercase())
        .collect();
    let has = |name: &str| lits.iter().any(|literal| literal == name);
    let usage = "Использование: /perm group create <name> [weight], /perm group <name> setperm <node> [true|false], /perm group <name> setprefix <prefix>, /perm user <player> setgroup <group>, /perm user <player> setperm <node> [true|false], /perm check <player> <node>";

    if has("group") {
        if has("create") {
            let Some(name) = word_arg(invocation, "name") else {
                return vec![plain(usage)];
            };
            let weight = i64::from(int_arg(invocation, "weight").unwrap_or(0));
            return match db.perm_group_create(name, weight) {
                Ok(group) => {
                    api.permissions().invalidate();
                    vec![green(format!(
                        "Группа {} создана (weight {}).",
                        group.name, group.weight
                    ))]
                }
                Err(error) => vec![red(format!("Не удалось создать группу: {error}"))],
            };
        }
        if has("setperm") {
            let (Some(group_name), Some(node_raw)) = (
                word_arg(invocation, "name"),
                word_arg(invocation, "node"),
            ) else {
                return vec![plain(usage)];
            };
            let (node, parsed_allowed) = node_and_allowed(node_raw);
            if node.is_empty() {
                return vec![plain(usage)];
            }
            let allowed = if node.starts_with('-') {
                false
            } else {
                parsed_allowed
            };
            let group = match db.perm_group_by_name(group_name) {
                Ok(Some(group)) => group,
                Ok(None) => return vec![red(format!("Группа {group_name} не найдена."))],
                Err(error) => return vec![red(format!("Ошибка чтения группы: {error}"))],
            };
            return match db.perm_group_set_node(group.id, node, allowed) {
                Ok(()) => {
                    api.permissions().invalidate();
                    vec![green(format!(
                        "Группе {} установлено право {} = {}.",
                        group.name, node, allowed
                    ))]
                }
                Err(error) => vec![red(format!("Не удалось установить право: {error}"))],
            };
        }
        if has("setprefix") {
            let (Some(group_name), Some(prefix)) = (
                word_arg(invocation, "name"),
                word_arg(invocation, "prefix"),
            ) else {
                return vec![plain(usage)];
            };
            let group = match db.perm_group_by_name(group_name) {
                Ok(Some(group)) => group,
                Ok(None) => return vec![red(format!("Группа {group_name} не найдена."))],
                Err(error) => return vec![red(format!("Ошибка чтения группы: {error}"))],
            };
            let prefix = prefix.trim();
            let stored = (!prefix.is_empty()).then_some(prefix);
            return match db.perm_group_set_prefix(group.id, stored) {
                Ok(()) => {
                    api.permissions().invalidate();
                    vec![green(format!(
                        "Группе {} установлен префикс: {}.",
                        group.name,
                        stored.unwrap_or("(пусто)")
                    ))]
                }
                Err(error) => vec![red(format!("Не удалось установить префикс: {error}"))],
            };
        }
        return vec![plain(usage)];
    }

    if has("user") {
        if has("setgroup") {
            let (Some(player_name), Some(group_name)) = (
                word_arg(invocation, "player"),
                word_arg(invocation, "group"),
            ) else {
                return vec![plain(usage)];
            };
            let Some((uuid, name)) = api.resolve_player(host, player_name) else {
                return vec![red(format!("Игрок {player_name} не найден."))];
            };
            let group = match db.perm_group_by_name(group_name) {
                Ok(Some(group)) => group,
                Ok(None) => return vec![red(format!("Группа {group_name} не найдена."))],
                Err(error) => return vec![red(format!("Ошибка чтения группы: {error}"))],
            };
            return match db.perm_user_set_group(uuid, group.id) {
                Ok(true) => {
                    api.permissions().invalidate();
                    vec![green(format!(
                        "Игрок {name} добавлен в группу {}.",
                        group.name
                    ))]
                }
                Ok(false) => vec![yellow(format!(
                    "Игрок {name} уже состоит в группе {}.",
                    group.name
                ))],
                Err(error) => vec![red(format!("Не удалось выдать группу: {error}"))],
            };
        }
        if has("setperm") {
            let (Some(player_name), Some(node_raw)) = (
                word_arg(invocation, "player"),
                word_arg(invocation, "node"),
            ) else {
                return vec![plain(usage)];
            };
            let Some((uuid, name)) = api.resolve_player(host, player_name) else {
                return vec![red(format!("Игрок {player_name} не найден."))];
            };
            let (node, parsed_allowed) = node_and_allowed(node_raw);
            if node.is_empty() {
                return vec![plain(usage)];
            }
            let allowed = if node.starts_with('-') {
                false
            } else {
                parsed_allowed
            };
            return match db.perm_user_set_node(uuid, node, allowed) {
                Ok(()) => {
                    api.permissions().invalidate();
                    vec![green(format!(
                        "Игроку {name} установлено право {node} = {allowed}."
                    ))]
                }
                Err(error) => vec![red(format!("Не удалось установить право: {error}"))],
            };
        }
        return vec![plain(usage)];
    }

    if has("check") {
        let (Some(player_name), Some(node)) = (
            word_arg(invocation, "player"),
            word_arg(invocation, "node"),
        ) else {
            return vec![plain(usage)];
        };
        let node = node.trim();
        if node.is_empty() {
            return vec![plain(usage)];
        }
        let Some((uuid, name)) = api.resolve_player(host, player_name) else {
            return vec![red(format!("Игрок {player_name} не найден."))];
        };
        let allowed = api.has_permission(uuid, node);
        return vec![if allowed {
            green(format!("{name} имеет право {node}: true"))
        } else {
            red(format!("{name} не имеет права {node}: false"))
        }];
    }

    vec![plain(usage)]
}
