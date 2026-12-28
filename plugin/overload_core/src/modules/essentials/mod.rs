//! Essentials module: spawn, homes, warps, player teleport requests, private messages and
//! chat prefixes. Integrates with `perms` (permission nodes and prefixes) and the SQLite API.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerChatEvent, ServerHost, Text,
};

use crate::{
    api::{
        LastPosition, OverloadAPI,
        text::{colored, plain},
    },
    core::{
        config::OverloadConfig,
        module::OverloadModule,
    },
};

const PERM_SETSPAWN: &str = "overload.essentials.setspawn";
const PERM_SPAWN: &str = "overload.essentials.spawn";
const PERM_SETHOME: &str = "overload.essentials.sethome";
const PERM_HOME: &str = "overload.essentials.home";
const PERM_DELHOME: &str = "overload.essentials.delhome";
const PERM_HOMES: &str = "overload.essentials.homes";
const PERM_HOMES_UNLIMITED: &str = "overload.essentials.homes.unlimited";
const PERM_SETWARP: &str = "overload.essentials.warp.admin";
const PERM_WARP: &str = "overload.essentials.warp";
const PERM_WARPS: &str = "overload.essentials.warps";
const PERM_TPA: &str = "overload.essentials.tpa";
const PERM_TPACCEPT: &str = "overload.essentials.tpaccept";
const PERM_TPDENY: &str = "overload.essentials.tpdeny";
const PERM_MSG: &str = "overload.essentials.msg";
const PERM_COOLDOWN_BYPASS: &str = "overload.essentials.cooldown.bypass";

#[derive(Clone, Debug)]
struct TpaRequest {
    from_uuid: u128,
    from_name: String,
    created_at: Instant,
}

struct EssentialsState {
    enabled: bool,
    max_homes: usize,
    tpa_timeout: Duration,
    teleport_cooldown: Duration,
    last_teleport: HashMap<u128, Instant>,
    /// Pending `/tpa` requests keyed by the target player's UUID.
    requests: HashMap<u128, Vec<TpaRequest>>,
}

impl Default for EssentialsState {
    fn default() -> Self {
        Self {
            enabled: true,
            max_homes: 3,
            tpa_timeout: Duration::from_secs(60),
            teleport_cooldown: Duration::from_secs(5),
            last_teleport: HashMap::new(),
            requests: HashMap::new(),
        }
    }
}

pub fn is_enabled() -> bool {
    state().enabled
}

static STATE: LazyLock<Mutex<EssentialsState>> =
    LazyLock::new(|| Mutex::new(EssentialsState::default()));

fn state() -> MutexGuard<'static, EssentialsState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn prune_requests_locked(state: &mut EssentialsState, now: Instant) {
    let timeout = state.tpa_timeout;
    state.requests.retain(|_, queue| {
        queue.retain(|request| now.saturating_duration_since(request.created_at) < timeout);
        !queue.is_empty()
    });
}

pub struct EssentialsModule;

pub static ESSENTIALS: EssentialsModule = EssentialsModule;

impl OverloadModule for EssentialsModule {
    fn name(&self) -> &'static str {
        "essentials"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut state = state();
        state.enabled = config.essentials.enabled;
        state.max_homes = config.essentials.max_homes;
        state.tpa_timeout = Duration::from_secs(config.essentials.tpa_timeout_secs.max(1));
        state.teleport_cooldown = Duration::from_secs(config.essentials.teleport_cooldown_secs);
        state.last_teleport.clear();
        state.requests.clear();
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.enabled = false;
        state.last_teleport.clear();
        state.requests.clear();
    }

    fn on_tick(
        &self,
        _host: &mut dyn ServerHost,
        _api: &OverloadAPI,
        _config: &OverloadConfig,
    ) {
        let now = Instant::now();
        let mut state = state();
        if !state.enabled {
            return;
        }
        prune_requests_locked(&mut state, now);
        let keep = state.teleport_cooldown.max(Duration::from_secs(60));
        state
            .last_teleport
            .retain(|_, at| now.saturating_duration_since(*at) < keep);
    }
}

/// Cleans pending teleport requests and cooldown state when a player logs out.
pub fn on_player_logout(uuid: u128) {
    let mut state = state();
    for queue in state.requests.values_mut() {
        queue.retain(|request| request.from_uuid != uuid);
    }
    state.requests.retain(|_, queue| !queue.is_empty());
    state.requests.remove(&uuid);
    state.last_teleport.remove(&uuid);
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("setspawn"));
    event.commands.push(Command::new("spawn"));
    event.commands.push(Command::new("sethome [name:word]"));
    event.commands.push(Command::new("home [name:word]"));
    event.commands.push(Command::new("delhome <name:word>"));
    event.commands.push(Command::new("homes"));
    event.commands.push(Command::new("setwarp <name:word>"));
    event.commands.push(Command::new("delwarp <name:word>"));
    event.commands.push(Command::new("warp <name:word>"));
    event.commands.push(Command::new("warps"));
    event.commands.push(Command::new("tpa <player:player>"));
    event.commands.push(Command::new("tpaccept"));
    event.commands.push(Command::new("tpdeny"));
    // Vanilla already has /msg, /w and /tell; `replace_vanilla_commands` hands these roots to us.
    event.commands.push(Command::new("msg <player:player> <text:text>"));
    event.commands.push(Command::new("w <player:player> <text:text>"));
    event.commands.push(Command::new("tell <player:player> <text:text>"));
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

fn player_target_arg(
    host: &dyn ServerHost,
    api: &OverloadAPI,
    invocation: &CommandInvocation,
    name: &str,
) -> Option<(u128, String)> {
    let argument = invocation.arguments.iter().find(|argument| argument.name == name)?;
    match &argument.value {
        CommandArgumentValue::Player(player) => {
            let uuid = player.uuid();
            let resolved = api
                .sessions()
                .get(uuid)
                .map(|session| session.name)
                .or_else(|| player.name(host))
                .unwrap_or_else(|| format!("{uuid:032x}"));
            Some((uuid, resolved))
        }
        CommandArgumentValue::String(value) => api.resolve_player(host, value),
        _ => None,
    }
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

fn denied(node: &str) -> Vec<Text> {
    vec![red(format!("Недостаточно прав: нужно право {node}."))]
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn is_authenticated(api: &OverloadAPI, uuid: u128) -> bool {
    api.sessions()
        .get(uuid)
        .is_some_and(|session| session.authenticated)
}

fn session_name(api: &OverloadAPI, uuid: u128) -> String {
    api.sessions()
        .get(uuid)
        .map(|session| session.name)
        .unwrap_or_else(|| format!("{uuid:032x}"))
}

fn current_position(host: &mut dyn ServerHost, player: mod_api::PlayerRef) -> Option<LastPosition> {
    let entity = player.entity();
    let position = entity.position(host)?;
    let rotation = entity.rotation(host)?;
    let dimension = player.dimension(host)?.to_string();
    Some(LastPosition {
        dimension,
        x: position[0],
        y: position[1],
        z: position[2],
        yaw: rotation[0],
        pitch: rotation[1],
    })
}

fn check_cooldown(api: &OverloadAPI, uuid: u128) -> Result<(), String> {
    if api.has_permission(uuid, PERM_COOLDOWN_BYPASS) {
        return Ok(());
    }
    let state = state();
    if state.teleport_cooldown.is_zero() {
        return Ok(());
    }
    if let Some(at) = state.last_teleport.get(&uuid) {
        let elapsed = at.elapsed();
        if elapsed < state.teleport_cooldown {
            let left = state.teleport_cooldown - elapsed;
            return Err(format!(
                "Подождите {} с. перед следующим телепортом.",
                left.as_secs().max(1)
            ));
        }
    }
    Ok(())
}

fn mark_teleport(uuid: u128) {
    state().last_teleport.insert(uuid, Instant::now());
}

fn teleport_player(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    target: &LastPosition,
) -> Result<(), String> {
    if !target.is_finite() || target.dimension.trim().is_empty() {
        return Err("Некорректная точка телепорта.".into());
    }
    check_cooldown(api, uuid)?;
    let Some(player) = host.player(uuid) else {
        return Err("Игрок не в сети.".into());
    };
    let current_dimension = player.dimension(host).map(|dimension| dimension.to_string());
    let moved = if current_dimension.as_deref() == Some(target.dimension.as_str()) {
        player
            .entity()
            .teleport_to(host, target.position(), Some(target.rotation()))
    } else {
        player.entity().teleport_to_level(
            host,
            &target.dimension,
            target.position(),
            Some(target.rotation()),
        )
    };
    if moved {
        mark_teleport(uuid);
        Ok(())
    } else {
        Err("Не удалось телепортироваться в эту точку.".into())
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
    let root = root.to_ascii_lowercase();
    if !state().enabled
        && matches!(
            root.as_str(),
            "setspawn"
                | "spawn"
                | "sethome"
                | "home"
                | "delhome"
                | "homes"
                | "setwarp"
                | "delwarp"
                | "warp"
                | "warps"
                | "tpa"
                | "tpaccept"
                | "tpdeny"
                | "msg"
                | "w"
                | "tell"
        )
    {
        let _ = host
            .commands()
            .feedback(colored("Модуль essentials отключён в конфигурации.", "red"));
        return Flow::Cancel;
    }
    let lines = match root.as_str() {
        "setspawn" => cmd_setspawn(host, api, event.source),
        "spawn" => cmd_spawn(host, api, event.source),
        "sethome" => cmd_sethome(host, api, event.source, event.command),
        "home" => cmd_home(host, api, event.source, event.command),
        "delhome" => cmd_delhome(host, api, event.source, event.command),
        "homes" => cmd_homes(host, api, event.source),
        "setwarp" => cmd_setwarp(host, api, event.source, event.command),
        "delwarp" => cmd_delwarp(host, api, event.source, event.command),
        "warp" => cmd_warp(host, api, event.source, event.command),
        "warps" => cmd_warps(host, api, event.source),
        "tpa" => cmd_tpa(host, api, event.source, event.command),
        "tpaccept" => cmd_tpaccept(host, api, event.source),
        "tpdeny" => cmd_tpdeny(host, api, event.source),
        "msg" | "w" | "tell" => cmd_msg(host, api, event.source, event.command),
        _ => return Flow::Continue,
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_setspawn(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_SETSPAWN) {
        return denied(PERM_SETSPAWN);
    }
    let Some(player) = host.player(uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let Some(position) = current_position(host, player) else {
        return vec![red("Не удалось прочитать позицию игрока.")];
    };
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_save_spawn(&position) {
        Ok(()) => {
            crate::modules::map::sync_essential_overlays(api);
            vec![green(format!(
                "Спавн установлен: {} ({:.2}, {:.2}, {:.2}).",
                position.dimension, position.x, position.y, position.z
            ))]
        }
        Err(error) => vec![red(format!("Не удалось сохранить спавн: {error}"))],
    }
}

fn cmd_spawn(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_SPAWN) {
        return denied(PERM_SPAWN);
    }
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let spawn = match db.essentials_spawn() {
        Ok(Some(spawn)) => spawn,
        Ok(None) => return vec![red("Спавн ещё не установлен.")],
        Err(error) => return vec![red(format!("Ошибка чтения спавна: {error}"))],
    };
    match teleport_player(host, api, uuid, &spawn) {
        Ok(()) => vec![green("Вы телепортированы на спавн.")],
        Err(error) => vec![red(error)],
    }
}

fn cmd_sethome(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_SETHOME) {
        return denied(PERM_SETHOME);
    }
    let name = word_arg(invocation, "name").unwrap_or("home").trim();
    if name.is_empty() {
        return vec![red("Укажите имя дома.")];
    }
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let existing = match db.essentials_home(uuid, name) {
        Ok(existing) => existing.is_some(),
        Err(error) => return vec![red(format!("Ошибка чтения дома: {error}"))],
    };
    if !existing && !api.has_permission(uuid, PERM_HOMES_UNLIMITED) {
        let limit = state().max_homes;
        let count = match db.essentials_home_count(uuid) {
            Ok(count) => count,
            Err(error) => return vec![red(format!("Ошибка подсчёта домов: {error}"))],
        };
        if count >= limit {
            return vec![red(format!(
                "Достигнут лимит домов ({limit}). Удалите лишний дом через /delhome."
            ))];
        }
    }
    let Some(player) = host.player(uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let Some(position) = current_position(host, player) else {
        return vec![red("Не удалось прочитать позицию игрока.")];
    };
    match db.essentials_save_home(uuid, name, &position) {
        Ok(()) => vec![green(format!(
            "Дом {name} сохранён: {:.2}, {:.2}, {:.2}.",
            position.x, position.y, position.z
        ))],
        Err(error) => vec![red(format!("Не удалось сохранить дом: {error}"))],
    }
}

fn cmd_home(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_HOME) {
        return denied(PERM_HOME);
    }
    let name = word_arg(invocation, "name").unwrap_or("home").trim();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let home = match db.essentials_home(uuid, name) {
        Ok(Some(home)) => home,
        Ok(None) => return vec![red(format!("Дом {name} не найден."))],
        Err(error) => return vec![red(format!("Ошибка чтения дома: {error}"))],
    };
    match teleport_player(host, api, uuid, &home) {
        Ok(()) => vec![green(format!("Вы телепортированы домой: {name}."))],
        Err(error) => vec![red(error)],
    }
}

fn cmd_delhome(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_DELHOME) {
        return denied(PERM_DELHOME);
    }
    let _ = host;
    let Some(name) = word_arg(invocation, "name") else {
        return vec![plain("Использование: /delhome <name>")];
    };
    let name = name.trim();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_delete_home(uuid, name) {
        Ok(true) => vec![green(format!("Дом {name} удалён."))],
        Ok(false) => vec![red(format!("Дом {name} не найден."))],
        Err(error) => vec![red(format!("Не удалось удалить дом: {error}"))],
    }
}

fn cmd_homes(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_HOMES) {
        return denied(PERM_HOMES);
    }
    let _ = host;
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_homes(uuid) {
        Ok(homes) if homes.is_empty() => vec![yellow("У вас нет домов.")],
        Ok(homes) => {
            let mut lines = vec![yellow(format!("Ваши дома ({}):", homes.len()))];
            for home in homes {
                lines.push(plain(format!(
                    "- {} ({:.1}, {:.1}, {:.1})",
                    home.name, home.position.x, home.position.y, home.position.z
                )));
            }
            lines
        }
        Err(error) => vec![red(format!("Ошибка чтения домов: {error}"))],
    }
}

fn cmd_setwarp(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_SETWARP) {
        return denied(PERM_SETWARP);
    }
    let Some(name) = word_arg(invocation, "name") else {
        return vec![plain("Использование: /setwarp <name>")];
    };
    let name = name.trim();
    if name.is_empty() {
        return vec![red("Укажите имя варпа.")];
    }
    let Some(player) = host.player(uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let Some(position) = current_position(host, player) else {
        return vec![red("Не удалось прочитать позицию игрока.")];
    };
    let created_by = session_name(api, uuid);
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_set_warp(name, &position, &created_by) {
        Ok(()) => {
            crate::modules::map::sync_essential_overlays(api);
            vec![green(format!(
                "Варп {name} установлен: {} ({:.2}, {:.2}, {:.2}).",
                position.dimension, position.x, position.y, position.z
            ))]
        }
        Err(error) => vec![red(format!("Не удалось сохранить варп: {error}"))],
    }
}

fn cmd_delwarp(
    _host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    match source {
        CommandSource::Console { .. } => {}
        CommandSource::Player { player, .. } => {
            if !is_authenticated(api, player.uuid()) {
                return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
            }
            if !api.has_permission(player.uuid(), PERM_SETWARP) {
                return denied(PERM_SETWARP);
            }
        }
        _ => return vec![red("Команда недоступна для этого источника.")],
    }
    let Some(name) = word_arg(invocation, "name") else {
        return vec![plain("Использование: /delwarp <name>")];
    };
    let name = name.trim();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_delete_warp(name) {
        Ok(true) => {
            crate::modules::map::sync_essential_overlays(api);
            vec![green(format!("Варп {name} удалён."))]
        }
        Ok(false) => vec![red(format!("Варп {name} не найден."))],
        Err(error) => vec![red(format!("Не удалось удалить варп: {error}"))],
    }
}

fn cmd_warp(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(uuid, PERM_WARP) {
        return denied(PERM_WARP);
    }
    let Some(name) = word_arg(invocation, "name") else {
        return vec![plain("Использование: /warp <name>")];
    };
    let name = name.trim();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let warp = match db.essentials_warp(name) {
        Ok(Some(warp)) => warp,
        Ok(None) => return vec![red(format!("Варп {name} не найден."))],
        Err(error) => return vec![red(format!("Ошибка чтения варпа: {error}"))],
    };
    match teleport_player(host, api, uuid, &warp) {
        Ok(()) => vec![green(format!("Вы телепортированы на варп {name}."))],
        Err(error) => vec![red(error)],
    }
}

fn cmd_warps(_host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    if let CommandSource::Player { player, .. } = source {
        if !is_authenticated(api, player.uuid()) {
            return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
        }
        if !api.has_permission(player.uuid(), PERM_WARPS) {
            return denied(PERM_WARPS);
        }
    }
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    match db.essentials_warps() {
        Ok(warps) if warps.is_empty() => vec![yellow("Варпов пока нет.")],
        Ok(warps) => {
            let mut lines = vec![yellow(format!("Варпы ({}):", warps.len()))];
            for warp in warps {
                lines.push(plain(format!(
                    "- {} ({:.1}, {:.1}, {:.1})",
                    warp.name, warp.position.x, warp.position.y, warp.position.z
                )));
            }
            lines
        }
        Err(error) => vec![red(format!("Ошибка чтения варпов: {error}"))],
    }
}

fn cmd_tpa(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(from_uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, from_uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(from_uuid, PERM_TPA) {
        return denied(PERM_TPA);
    }
    let Some((target_uuid, resolved_target)) = player_target_arg(host, api, invocation, "player")
    else {
        return vec![plain("Использование: /tpa <player>")];
    };
    if target_uuid == from_uuid {
        return vec![red("Нельзя телепортироваться к самому себе.")];
    }
    if !is_authenticated(api, target_uuid) || host.player(target_uuid).is_none() {
        return vec![red(format!(
            "Игрок {resolved_target} не в сети или не авторизован."
        ))];
    }
    let from_name = session_name(api, from_uuid);
    let now = Instant::now();
    let timeout = {
        let mut state = state();
        prune_requests_locked(&mut state, now);
        let timeout = state.tpa_timeout;
        let queue = state.requests.entry(target_uuid).or_default();
        queue.retain(|request| request.from_uuid != from_uuid);
        queue.push(TpaRequest {
            from_uuid,
            from_name: from_name.clone(),
            created_at: now,
        });
        timeout
    };
    if let Some(target) = host.player(target_uuid) {
        let _ = target.tell(
            host,
            yellow(format!(
                "Игрок {from_name} хочет телепортироваться к вам. /tpaccept или /tpdeny ({} с).",
                timeout.as_secs().max(1)
            )),
        );
    }
    vec![green(format!(
        "Запрос на телепортацию отправлен игроку {resolved_target}."
    ))]
}

fn cmd_tpaccept(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
) -> Vec<Text> {
    let Some(target_uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, target_uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(target_uuid, PERM_TPACCEPT) {
        return denied(PERM_TPACCEPT);
    }
    let now = Instant::now();
    let request = {
        let mut state = state();
        prune_requests_locked(&mut state, now);
        state
            .requests
            .get(&target_uuid)
            .and_then(|queue| queue.last().cloned())
    };
    let Some(request) = request else {
        return vec![red("У вас нет активных запросов телепортации.")];
    };
    if !is_authenticated(api, request.from_uuid) || host.player(request.from_uuid).is_none() {
        let mut state = state();
        if let Some(queue) = state.requests.get_mut(&target_uuid) {
            queue.retain(|pending| pending.from_uuid != request.from_uuid);
        }
        return vec![red(format!(
            "Игрок {} уже не в сети или не авторизован.",
            request.from_name
        ))];
    }
    let Some(accepter) = host.player(target_uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let Some(target_position) = current_position(host, accepter) else {
        return vec![red("Не удалось прочитать позицию игрока.")];
    };
    match teleport_player(host, api, request.from_uuid, &target_position) {
        Ok(()) => {
            {
                let mut state = state();
                if let Some(queue) = state.requests.get_mut(&target_uuid) {
                    queue.retain(|pending| pending.from_uuid != request.from_uuid);
                }
            }
            let target_name = session_name(api, target_uuid);
            if let Some(requester) = host.player(request.from_uuid) {
                let _ = requester.tell(
                    host,
                    green(format!(
                        "Игрок {target_name} принял ваш запрос телепортации."
                    )),
                );
            }
            vec![green(format!("Вы приняли запрос от {}.", request.from_name))]
        }
        Err(error) => vec![red(error)],
    }
}

fn cmd_tpdeny(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    let Some(target_uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, target_uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(target_uuid, PERM_TPDENY) {
        return denied(PERM_TPDENY);
    }
    let now = Instant::now();
    let request = {
        let mut state = state();
        prune_requests_locked(&mut state, now);
        let request = state
            .requests
            .get_mut(&target_uuid)
            .and_then(|queue| queue.pop());
        state.requests.retain(|_, queue| !queue.is_empty());
        request
    };
    let Some(request) = request else {
        return vec![red("У вас нет активных запросов телепортации.")];
    };
    if let Some(requester) = host.player(request.from_uuid) {
        let _ = requester.tell(
            host,
            yellow(format!(
                "Игрок {} отклонил ваш запрос телепортации.",
                session_name(api, target_uuid)
            )),
        );
    }
    vec![yellow(format!("Запрос от {} отклонён.", request.from_name))]
}

fn cmd_msg(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(sender_uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_authenticated(api, sender_uuid) {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    if !api.has_permission(sender_uuid, PERM_MSG) {
        return denied(PERM_MSG);
    }
    let Some(text) = word_arg(invocation, "text") else {
        return vec![plain("Использование: /msg <player> <text>")];
    };
    let Some((target_uuid, resolved_target)) = player_target_arg(host, api, invocation, "player")
    else {
        return vec![plain("Использование: /msg <player> <text>")];
    };
    if !is_authenticated(api, target_uuid) || host.player(target_uuid).is_none() {
        return vec![red(format!(
            "Игрок {resolved_target} не в сети или не авторизован."
        ))];
    }
    let text = text.trim();
    if text.is_empty() {
        return vec![plain("Использование: /msg <player> <text>")];
    }
    let sender_name = session_name(api, sender_uuid);
    if let Some(target) = host.player(target_uuid) {
        let _ = target.tell(
            host,
            yellow(format!("[MSG] {sender_name} → вам: {text}")),
        );
    }
    vec![green(format!(
        "[MSG] Вы → {resolved_target}: {text}"
    ))]
}

/// Adds the player's permission prefix in front of their public chat message.
pub fn on_chat(api: &OverloadAPI, event: &mut ServerChatEvent<'_>) {
    if !state().enabled {
        return;
    }
    let Some(prefix) = api.get_prefix(event.player) else {
        return;
    };
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return;
    }
    let original = event.message.clone();
    *event.message = Text::literal(format!("{prefix} ")).append(original);
}
