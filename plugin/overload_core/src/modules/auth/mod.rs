//! Player authorization module.
//!
//! * `/register <password> <confirm>` creates the account (Argon2id hash in SQLite).
//! * `/login <password>` signs in; failed attempts are counted and locked out temporarily.
//! * `/changepass <old> <new>` replaces the password of a signed-in player.
//!
//! Until a player signs in, the module blocks movement, chat, non-auth commands and every
//! interaction hook, repeats the prompt and disconnects the player after the login timeout.
//! All state lives behind one mutex + the API's session registry; hooks never allocate on the
//! happy path of `player_move`.

pub mod password;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerChatEvent, ServerHost, PlayerCommandEvent, PlayerMoveEvent, Text,
};

use crate::{
    api::{
        LastPosition, OverloadAPI,
        text::{colored, plain},
    },
    core::{
        config::AuthConfig,
        event_bus::CoreEvent,
        module::OverloadModule,
    },
};

/// How often an unauthenticated player is reminded of the login prompt.
const PROMPT_INTERVAL: Duration = Duration::from_secs(5);

/// Command roots that stay available before sign-in.
const AUTH_COMMANDS: &[&str] = &["register", "reg", "login", "l", "changepass", "cp"];

#[derive(Default)]
struct LoginAttempts {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

struct AuthState {
    enabled: bool,
    config: AuthConfig,
    attempts: HashMap<u128, LoginAttempts>,
    /// When each unauthenticated player was last sent the prompt.
    last_prompt: HashMap<u128, Instant>,
    /// Players already disconnected for timing out, until `player_logged_out` arrives.
    timing_out: HashSet<u128>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            enabled: false,
            config: AuthConfig::default(),
            attempts: HashMap::new(),
            last_prompt: HashMap::new(),
            timing_out: HashSet::new(),
        }
    }
}

static STATE: LazyLock<Mutex<AuthState>> = LazyLock::new(|| Mutex::new(AuthState::default()));

fn state() -> MutexGuard<'static, AuthState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct AuthModule;

pub static AUTH: AuthModule = AuthModule;

impl OverloadModule for AuthModule {
    fn name(&self) -> &'static str {
        "auth"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &crate::core::config::OverloadConfig) -> Result<(), String> {
        let mut state = state();
        state.enabled = config.auth.enabled;
        state.config = config.auth.clone();
        state.attempts.clear();
        state.last_prompt.clear();
        state.timing_out.clear();
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.enabled = false;
        state.attempts.clear();
        state.last_prompt.clear();
        state.timing_out.clear();
    }

    fn on_tick(&self, host: &mut dyn ServerHost, api: &OverloadAPI, _config: &crate::core::config::OverloadConfig) {
        tick(host, api);
    }
}

/// Replaces `{key}` placeholders in a message template.
fn render(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in vars {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out
}

fn root_of(command: &str) -> String {
    command
        .trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_auth_command(root: &str) -> bool {
    AUTH_COMMANDS.contains(&root)
}

/// True while the player is online, not signed in and the module is enabled.
fn is_guarded(api: &OverloadAPI, uuid: u128) -> bool {
    state().enabled && api.sessions().is_open(uuid) && !api.sessions().is_authenticated(uuid)
}

fn validate_password(config: &AuthConfig, password: &str) -> Result<(), String> {
    if password.chars().any(char::is_whitespace) {
        return Err(config.messages.password_whitespace.clone());
    }
    let length = password.chars().count();
    let min = config.min_password_len.max(1);
    let max = config.max_password_len.max(min);
    if length < min || length > max {
        return Err(render(
            &config.messages.password_length,
            &[("min", min.to_string()), ("max", max.to_string())],
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Session lifecycle
// ---------------------------------------------------------------------------------------------

/// Called from `player_logged_in`: opens the API session and prompts the player.
pub fn on_player_logged_in(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, name: &str) {
    let player = host.player(uuid);
    let address_text = player.and_then(|player| player.address(host));
    let address = address_text
        .as_deref()
        .and_then(|text| text.trim().parse().ok());
    api.sessions().open(uuid, name, address);
    state().timing_out.remove(&uuid);
    api.checks()
        .session_opened(address_text.as_deref());
    api.publish(CoreEvent::PlayerJoined {
        uuid,
        name: name.to_owned(),
        address: address_text,
    });

    let enabled = state().enabled;
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => {
            api.logger()
                .error(host, format!("auth: storage unavailable: {error}"));
            if enabled {
                let message = state().config.messages.storage_error.clone();
                kick(host, uuid, colored(message, "red"));
            } else {
                api.sessions().set_authenticated(uuid, true);
            }
            return;
        }
    };
    let registered = match db.auth_hash(uuid) {
        Ok(hash) => hash.is_some(),
        Err(error) => {
            api.logger().error(
                host,
                format!("auth: cannot read account {uuid:032x}: {error}"),
            );
            if enabled {
                let message = state().config.messages.storage_error.clone();
                kick(host, uuid, colored(message, "red"));
            } else {
                api.sessions().set_authenticated(uuid, true);
            }
            return;
        }
    };
    api.sessions().set_registered(uuid, registered);
    if !enabled {
        api.sessions().set_authenticated(uuid, true);
        restore_last_position(host, api, uuid, name);
        return;
    }

    let prompt = {
        let messages = &state().config.messages;
        if registered {
            messages.prompt_registered.clone()
        } else {
            messages.prompt_register.clone()
        }
    };
    if let Some(player) = host.player(uuid) {
        let _ = player.tell(host, colored(prompt, "yellow"));
        state().last_prompt.insert(uuid, Instant::now());
    }
}

/// Called from `player_logged_out`: closes the API session and forgets per-player state.
pub fn on_player_logged_out(api: &OverloadAPI, uuid: u128, name: &str) {
    let closed = api.sessions().close(uuid);
    api.checks().forget_player(uuid);
    {
        let mut state = state();
        state.attempts.remove(&uuid);
        state.last_prompt.remove(&uuid);
        state.timing_out.remove(&uuid);
    }
    if let Some(session) = closed {
        let address = session.address.map(|ip| ip.to_string());
        api.checks().session_closed(address.as_deref());
        api.publish(CoreEvent::PlayerLeft {
            uuid,
            name: name.to_owned(),
        });
    }
}

/// Called from `player_leaving` (before the player is removed and saved): stores the position
/// they are standing at so the next successful login can put them back there.
///
/// An unauthenticated session is still parked at the join/spawn point; saving it would erase
/// the real last position on a login timeout, a kick or a reconnect before `/login`.
pub fn on_player_leaving(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) {
    let enabled = state().enabled;
    let authenticated = api.sessions().get(uuid).is_some_and(|session| session.authenticated);
    if enabled && !authenticated {
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    let entity = player.entity();
    let (Some(position), Some(rotation), Some(dimension)) = (
        entity.position(host),
        entity.rotation(host),
        player.dimension(host).map(|dimension| dimension.to_string()),
    ) else {
        return;
    };
    let saved = LastPosition {
        dimension,
        x: position[0],
        y: position[1],
        z: position[2],
        yaw: rotation[0],
        pitch: rotation[1],
    };
    match api.storage() {
        Ok(db) => {
            if let Err(error) = db.save_last_position(uuid, &saved) {
                api.logger().warn(
                    host,
                    format!("auth: cannot save last position for {uuid:032x}: {error}"),
                );
            }
        }
        Err(error) => api.logger().warn(
            host,
            format!("auth: cannot save last position for {uuid:032x}: {error}"),
        ),
    }
}

/// Teleports an authenticated player back to the stored position and view direction, if any.
fn restore_last_position(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, name: &str) {
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => {
            api.logger().warn(
                host,
                format!("auth: cannot restore last position for {name}: {error}"),
            );
            return;
        }
    };
    let saved = match db.last_position(uuid) {
        Ok(Some(saved)) => saved,
        Ok(None) => return,
        Err(error) => {
            api.logger().warn(
                host,
                format!("auth: cannot read last position for {name}: {error}"),
            );
            return;
        }
    };
    if !saved.is_finite() || saved.dimension.is_empty() {
        api.logger().warn(
            host,
            format!("auth: ignoring invalid saved position for {name}"),
        );
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    let current_dimension = player
        .dimension(host)
        .map(|dimension| dimension.to_string());
    let restored = if current_dimension.as_deref() == Some(saved.dimension.as_str()) {
        player
            .entity()
            .teleport_to(host, saved.position(), Some(saved.rotation()))
    } else {
        player.entity().teleport_to_level(
            host,
            &saved.dimension,
            saved.position(),
            Some(saved.rotation()),
        )
    };
    if restored {
        api.logger().info(
            host,
            format!(
                "auth: {name} restored last position in {} ({:.2}, {:.2}, {:.2})",
                saved.dimension, saved.x, saved.y, saved.z
            ),
        );
    } else {
        api.logger().warn(
            host,
            format!(
                "auth: cannot restore last position for {name} in {}",
                saved.dimension
            ),
        );
    }
}

fn kick(host: &mut dyn ServerHost, uuid: u128, message: Text) {
    if let Some(player) = host.player(uuid) {
        let _ = player.disconnect(host, message);
    }
}

// ---------------------------------------------------------------------------------------------
// Protection hooks (before sign-in)
// ---------------------------------------------------------------------------------------------

/// `player_move`: freeze unauthenticated players in place.
pub fn on_move(api: &OverloadAPI, event: &mut PlayerMoveEvent) -> Flow {
    if is_guarded(api, event.player) {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// `server_chat`: unauthenticated players cannot talk.
pub fn on_chat(api: &OverloadAPI, event: &mut ServerChatEvent<'_>) -> Flow {
    if !is_guarded(api, event.player) {
        return Flow::Continue;
    }
    let message = state().config.messages.not_authenticated.clone();
    event.replies.push(colored(message, "red"));
    Flow::Cancel
}

/// `player_command`: before sign-in only the auth commands reach the dispatcher.
pub fn on_command(api: &OverloadAPI, event: &mut PlayerCommandEvent<'_>) -> Flow {
    if !is_guarded(api, event.player) {
        return Flow::Continue;
    }
    if is_auth_command(&root_of(event.command)) {
        return Flow::Continue;
    }
    let message = state().config.messages.not_authenticated.clone();
    event.replies.push(colored(message, "red"));
    Flow::Cancel
}

/// Interaction hooks: unauthenticated players cannot use blocks, items, containers or entities.
pub fn on_interaction(api: &OverloadAPI, uuid: u128) -> Flow {
    if is_guarded(api, uuid) {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

// ---------------------------------------------------------------------------------------------
// Periodic work
// ---------------------------------------------------------------------------------------------

/// `server_tick` (end of tick): disconnects timed-out players and repeats prompts.
pub fn tick(host: &mut dyn ServerHost, api: &OverloadAPI) {
    if !state().enabled {
        return;
    }
    let (timeout_secs, timeout_message, registered_prompt, register_prompt) = {
        let state = state();
        (
            state.config.login_timeout_secs.max(1),
            state.config.messages.timeout.clone(),
            state.config.messages.prompt_registered.clone(),
            state.config.messages.prompt_register.clone(),
        )
    };

    let now = Instant::now();
    let timeout = Duration::from_secs(timeout_secs);
    for session in api.sessions().timed_out(now, timeout) {
        if state().timing_out.contains(&session.uuid) {
            // Already disconnected above; the logout hook closes the session shortly.
            continue;
        }
        api.publish(CoreEvent::LoginTimedOut {
            uuid: session.uuid,
            name: session.name.clone(),
        });
        api.logger().info(
            host,
            format!(
                "auth: {} timed out without signing in",
                session.name
            ),
        );
        match host.player(session.uuid) {
            Some(player) => {
                state().timing_out.insert(session.uuid);
                state().last_prompt.remove(&session.uuid);
                let _ = player.disconnect(host, colored(timeout_message.clone(), "red"));
            }
            None => {
                // The player is already gone; make sure nothing stays registered.
                if api.sessions().close(session.uuid).is_some() {
                    let address = session.address.map(|ip| ip.to_string());
                    api.checks().session_closed(address.as_deref());
                }
            }
        }
    }

    let timing_out = state().timing_out.clone();
    let pending: Vec<(u128, bool)> = api
        .sessions()
        .all()
        .into_iter()
        .filter(|session| !session.authenticated && !timing_out.contains(&session.uuid))
        .map(|session| (session.uuid, session.registered))
        .collect();
    if pending.is_empty() {
        state().last_prompt.clear();
        return;
    }
    for (uuid, registered) in pending {
        let due = state()
            .last_prompt
            .get(&uuid)
            .is_none_or(|at| now.saturating_duration_since(*at) >= PROMPT_INTERVAL);
        if !due {
            continue;
        }
        if let Some(player) = host.player(uuid) {
            let prompt = if registered {
                registered_prompt.clone()
            } else {
                register_prompt.clone()
            };
            let _ = player.tell(host, colored(prompt, "yellow"));
            state().last_prompt.insert(uuid, now);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------------

/// `register_commands`: registers `/register`, `/login`, `/changepass` (and short aliases).
/// `secret_input` keeps typed passwords out of the server log.
pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(
        Command::new("register <password:word> <confirm:word>")
            .secret_input()
            .alias("reg"),
    );
    event.commands.push(
        Command::new("login <password:word>")
            .secret_input()
            .alias("l"),
    );
    event.commands.push(
        Command::new("changepass <old:word> <new:word>")
            .secret_input()
            .alias("cp"),
    );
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

fn lock_remaining(uuid: u128, now: Instant) -> Option<Duration> {
    let mut state = state();
    let entry = state.attempts.get_mut(&uuid)?;
    match entry.locked_until {
        Some(until) if until > now => Some(until.saturating_duration_since(now)),
        Some(_) => {
            entry.locked_until = None;
            entry.failures.clear();
            None
        }
        None => None,
    }
}

fn record_failure(uuid: u128, now: Instant, config: &AuthConfig) -> (u32, bool) {
    let mut state = state();
    let entry = state.attempts.entry(uuid).or_default();
    let window = Duration::from_secs(config.failure_window_secs.max(1));
    while entry
        .failures
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= window)
    {
        entry.failures.pop_front();
    }
    entry.failures.push_back(now);
    let attempts = entry.failures.len() as u32;
    let max = config.max_login_attempts.max(1);
    if attempts >= max && config.lockout_secs > 0 {
        entry.locked_until = Some(now + Duration::from_secs(config.lockout_secs));
        entry.failures.clear();
        (attempts, true)
    } else {
        (attempts, false)
    }
}

/// `run_mod_command`: handles the three auth commands for player sources.
pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    let op = match root.to_ascii_lowercase().as_str() {
        "register" | "reg" => Op::Register,
        "login" | "l" => Op::Login,
        "changepass" | "cp" => Op::ChangePass,
        _ => return Flow::Continue,
    };
    let Some(player) = event.command.player() else {
        let message = state().config.messages.player_only.clone();
        let _ = host.commands().feedback(colored(message, "red"));
        return Flow::Cancel;
    };
    let uuid = player.uuid();
    let lines = match op {
        Op::Register => handle_register(host, api, uuid, event.command),
        Op::Login => handle_login(host, api, uuid, event.command),
        Op::ChangePass => handle_changepass(host, api, uuid, event.command),
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

#[derive(Clone, Copy)]
enum Op {
    Register,
    Login,
    ChangePass,
}

fn storage_error(host: &mut dyn ServerHost, api: &OverloadAPI, message: String) -> Text {
    api.logger().error(host, format!("auth: {message}"));
    plain(state().config.messages.storage_error.clone())
}

fn handle_register(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let (enabled, config) = {
        let state = state();
        (state.enabled, state.config.clone())
    };
    let messages = &config.messages;
    if !enabled {
        return vec![plain(messages.already_authenticated.clone())];
    }
    let Some(session) = api.sessions().get(uuid) else {
        return vec![colored(messages.not_authenticated.clone(), "red")];
    };
    if session.authenticated {
        return vec![plain(messages.already_authenticated.clone())];
    }
    if session.registered {
        return vec![colored(messages.already_registered.clone(), "red")];
    }
    let (Some(password), Some(confirm)) = (word_arg(invocation, "password"), word_arg(invocation, "confirm"))
    else {
        return vec![plain(messages.usage.clone())];
    };
    if password != confirm {
        return vec![colored(messages.password_mismatch.clone(), "red")];
    }
    if let Err(message) = validate_password(&config, password) {
        return vec![colored(message, "red")];
    }
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![storage_error(host, api, error.to_string())],
    };
    match db.auth_hash(uuid) {
        Ok(Some(_)) => {
            api.sessions().set_registered(uuid, true);
            return vec![colored(messages.already_registered.clone(), "red")];
        }
        Ok(None) => {}
        Err(error) => return vec![storage_error(host, api, format!("read account: {error}"))],
    }
    let hash = match password::hash_password(password) {
        Ok(hash) => hash,
        Err(error) => return vec![storage_error(host, api, error)],
    };
    match db.register_auth(uuid, &session.name, &hash) {
        Ok(()) => {
            api.sessions().set_registered(uuid, true);
            api.sessions().set_authenticated(uuid, true);
            api.sessions().clear_login_failures(uuid);
            {
                let mut state = state();
                state.attempts.remove(&uuid);
                state.last_prompt.remove(&uuid);
            }
            api.publish(CoreEvent::PlayerRegistered {
                uuid,
                name: session.name.clone(),
            });
            api.logger()
                .info(host, format!("auth: {} registered", session.name));
            restore_last_position(host, api, uuid, &session.name);
            crate::modules::resync_command_tree_for(host, uuid);
            vec![colored(messages.register_ok.clone(), "green")]
        }
        Err(error) if error.to_string().contains("already registered") => {
            api.sessions().set_registered(uuid, true);
            vec![colored(messages.already_registered.clone(), "red")]
        }
        Err(error) => vec![storage_error(host, api, format!("register account: {error}"))],
    }
}

fn handle_login(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let (enabled, config) = {
        let state = state();
        (state.enabled, state.config.clone())
    };
    let messages = &config.messages;
    if !enabled {
        return vec![plain(messages.already_authenticated.clone())];
    }
    let Some(session) = api.sessions().get(uuid) else {
        return vec![colored(messages.not_authenticated.clone(), "red")];
    };
    if session.authenticated {
        return vec![plain(messages.already_authenticated.clone())];
    }
    let Some(password) = word_arg(invocation, "password") else {
        return vec![plain(messages.usage.clone())];
    };
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![storage_error(host, api, error.to_string())],
    };
    let stored = match db.auth_hash(uuid) {
        Ok(Some(hash)) => hash,
        Ok(None) => return vec![colored(messages.not_registered.clone(), "red")],
        Err(error) => return vec![storage_error(host, api, format!("read account: {error}"))],
    };
    let now = Instant::now();
    if let Some(remaining) = lock_remaining(uuid, now) {
        api.publish(CoreEvent::LoginLocked {
            uuid,
            name: session.name.clone(),
            retry_after: remaining,
        });
        let text = render(
            &messages.login_locked,
            &[("seconds", remaining.as_secs().max(1).to_string())],
        );
        return vec![colored(text, "red")];
    }
    match password::verify_password(password, &stored) {
        Ok(true) => {
            api.sessions().clear_login_failures(uuid);
            api.sessions().set_authenticated(uuid, true);
            {
                let mut state = state();
                state.attempts.remove(&uuid);
                state.last_prompt.remove(&uuid);
            }
            if let Err(error) = db.update_auth_name(uuid, &session.name) {
                api.logger().warn(
                    host,
                    format!("auth: cannot update name for {uuid:032x}: {error}"),
                );
            }
            api.publish(CoreEvent::PlayerAuthenticated {
                uuid,
                name: session.name.clone(),
            });
            api.logger().info(host, format!("auth: {} signed in", session.name));
            restore_last_position(host, api, uuid, &session.name);
            crate::modules::resync_command_tree_for(host, uuid);
            vec![colored(messages.login_ok.clone(), "green")]
        }
        Ok(false) => {
            let (attempts, locked) = record_failure(uuid, now, &config);
            api.sessions().mark_login_failure(uuid);
            api.publish(CoreEvent::LoginFailed {
                uuid,
                name: session.name.clone(),
                attempts,
                locked,
            });
            if locked {
                let text = render(
                    &messages.login_locked,
                    &[("seconds", config.lockout_secs.max(1).to_string())],
                );
                vec![colored(text, "red")]
            } else {
                let left = config.max_login_attempts.max(1).saturating_sub(attempts);
                let text = render(&messages.login_failed, &[("left", left.to_string())]);
                vec![colored(text, "red")]
            }
        }
        Err(error) => vec![storage_error(host, api, error)],
    }
}

fn handle_changepass(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let (enabled, config) = {
        let state = state();
        (state.enabled, state.config.clone())
    };
    let messages = &config.messages;
    if !enabled {
        return vec![plain(messages.not_authenticated.clone())];
    }
    let Some(session) = api.sessions().get(uuid) else {
        return vec![colored(messages.not_authenticated.clone(), "red")];
    };
    if !session.authenticated {
        return vec![colored(messages.not_authenticated.clone(), "red")];
    }
    let (Some(old), Some(new)) = (word_arg(invocation, "old"), word_arg(invocation, "new")) else {
        return vec![plain(messages.usage.clone())];
    };
    let now = Instant::now();
    if let Some(remaining) = lock_remaining(uuid, now) {
        api.publish(CoreEvent::LoginLocked {
            uuid,
            name: session.name.clone(),
            retry_after: remaining,
        });
        let text = render(
            &messages.login_locked,
            &[("seconds", remaining.as_secs().max(1).to_string())],
        );
        return vec![colored(text, "red")];
    }
    if old == new {
        return vec![colored(messages.password_same.clone(), "red")];
    }
    if let Err(message) = validate_password(&config, new) {
        return vec![colored(message, "red")];
    }
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![storage_error(host, api, error.to_string())],
    };
    let stored = match db.auth_hash(uuid) {
        Ok(Some(hash)) => hash,
        Ok(None) => return vec![colored(messages.not_registered.clone(), "red")],
        Err(error) => return vec![storage_error(host, api, format!("read account: {error}"))],
    };
    match password::verify_password(old, &stored) {
        Ok(true) => {}
        Ok(false) => {
            let (attempts, locked) = record_failure(uuid, now, &config);
            api.publish(CoreEvent::LoginFailed {
                uuid,
                name: session.name.clone(),
                attempts,
                locked,
            });
            if locked {
                let text = render(
                    &messages.login_locked,
                    &[("seconds", config.lockout_secs.max(1).to_string())],
                );
                return vec![colored(text, "red")];
            }
            return vec![colored(messages.old_password_wrong.clone(), "red")];
        }
        Err(error) => return vec![storage_error(host, api, error)],
    }
    let hash = match password::hash_password(new) {
        Ok(hash) => hash,
        Err(error) => return vec![storage_error(host, api, error)],
    };
    match db.change_auth_hash(uuid, &hash) {
        Ok(true) => {
            {
                let mut state = state();
                state.attempts.remove(&uuid);
            }
            api.publish(CoreEvent::PasswordChanged {
                uuid,
                name: session.name.clone(),
            });
            api.logger()
                .info(host, format!("auth: {} changed the password", session.name));
            vec![colored(messages.changepass_ok.clone(), "green")]
        }
        Ok(false) => vec![colored(messages.not_registered.clone(), "red")],
        Err(error) => vec![storage_error(host, api, format!("change password: {error}"))],
    }
}
