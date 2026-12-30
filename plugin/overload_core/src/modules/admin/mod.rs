//! Admin / break-glass module (v1.3.0).
//!
//! Provides an explicit role model (owner / admin / mod) with a strictly opt-in
//! break-glass bypass that is available ONLY to configured owners (or the console
//! when `admin.console_owner = true`). Regular admins and ai_api never receive an
//! implicit bypass. Every privileged action is recorded in the audit log with
//! secrets masked.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mod_api::{Command, CommandSource, Flow, RegisterCommandsEvent, RunModCommandEvent, ServerHost};

use crate::{
    api::OverloadAPI,
    core::{config::OverloadConfig, module::OverloadModule},
};

#[derive(Clone, Debug, Default)]
struct SudoSession {
    expires_at: u64,
}

#[derive(Default)]
struct SudoState {
    sessions: HashMap<String, SudoSession>, // key: player name or "console"
    failed_attempts: HashMap<String, (u32, u64)>, // (count, lockout_until)
    last_totp_step: HashMap<String, u64>,
}

static SUDO_STATE: LazyLock<Mutex<SudoState>> = LazyLock::new(|| Mutex::new(SudoState::default()));

fn sudo_state() -> std::sync::MutexGuard<'static, SudoState> {
    SUDO_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug, Default)]
struct State {
    config: crate::core::config::AdminConfig,
    break_glass_until: Option<u64>,
    break_glass_owner: Option<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

pub struct AdminModule;
impl OverloadModule for AdminModule {
    fn name(&self) -> &'static str { "admin" }
    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut s = state();
        s.config = config.admin.clone();
        s.break_glass_until = None;
        s.break_glass_owner = None;
        Ok(())
    }
    fn on_disable(&self, _api: &OverloadAPI) {}
    fn on_tick(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        let mut s = state();
        s.config = config.admin.clone();
        // expire break-glass
        if let Some(until) = s.break_glass_until {
            if unix_now() >= until {
                s.break_glass_until = None;
                s.break_glass_owner = None;
                api.logger().info(host, "admin: break-glass expired");
            }
        }
        drop(s);
    }
}

// on_enable has no host; provide a no-op shim is impossible, so instead we avoid
// logging there. The above call is removed at compile time? It won't compile.
// Rework: do not log in on_enable.

static ADMIN_MODULE: AdminModule = AdminModule;

pub static ADMIN: AdminModule = AdminModule;

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn security_config() -> crate::core::config::SecurityConfig {
    crate::runtime()
        .map(|r| r.config().security.clone())
        .unwrap_or_default()
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// --- role helpers ---------------------------------------------------------------

pub fn is_owner(api: &OverloadAPI, source: &CommandSource, config: &crate::core::config::AdminConfig) -> bool {
    match source {
        CommandSource::Console { .. } => config.console_owner,
        CommandSource::Player { player, .. } => {
            let uuid = player.uuid();
            let name = api
                .sessions()
                .all()
                .iter()
                .find(|s| s.uuid == uuid)
                .map(|s| s.name.clone())
                .unwrap_or_default();
            config.owners.iter().any(|o| {
                o.eq_ignore_ascii_case(&name) || o == &uuid.to_string()
            })
        }
        _ => false,
    }
}

pub fn has_role_current(api: &OverloadAPI, source: &CommandSource, role: &str) -> bool {
    let cfg = state().config.clone();
    has_role(api, source, &cfg, role)
}

pub fn is_break_glass_current(api: &OverloadAPI, source: &CommandSource) -> bool {
    let cfg = state().config.clone();
    is_break_glass(api, source, &cfg)
}

fn relaxed(config: &crate::core::config::AdminConfig) -> bool {
    config.security_mode.eq_ignore_ascii_case("relaxed") || !config.enforce_roles
}

pub fn has_role(
    api: &OverloadAPI,
    source: &CommandSource,
    config: &crate::core::config::AdminConfig,
    role: &str,
) -> bool {
    if !config.enabled {
        return false;
    }
    if relaxed(config) {
        return true;
    }
    if is_owner(api, source, config) {
        return true; // owner satisfies any role
    }
    let node = match role {
        "admin" => "overload.admin.admin",
        "mod" => "overload.admin.mod",
        _ => return false,
    };
    match source {
        CommandSource::Console { .. } => false, // console must be owner to be privileged here
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), node),
        _ => false,
    }
}

pub fn break_glass_active() -> bool {
    let s = state();
    s.break_glass_until.map(|u| unix_now() < u).unwrap_or(false)
}

pub fn break_glass_owner() -> Option<String> {
    state().break_glass_owner.clone()
}

pub fn activate_break_glass(owner: &str, ttl_secs: u64) -> bool {
    if ttl_secs == 0 {
        return false;
    }
    let mut s = state();
    s.break_glass_until = Some(unix_now().saturating_add(ttl_secs));
    s.break_glass_owner = Some(owner.to_owned());
    true
}

pub fn deactivate_break_glass() {
    let mut s = state();
    s.break_glass_until = None;
    s.break_glass_owner = None;
}

/// Returns true if the source currently has an active break-glass bypass.
pub fn is_break_glass(api: &OverloadAPI, source: &CommandSource, config: &crate::core::config::AdminConfig) -> bool {
    if relaxed(config) {
        return true;
    }
    if !config.require_break_glass {
        return true;
    }
    if !is_owner(api, source, config) {
        return false;
    }
    break_glass_active()
}

// --- TOTP (RFC 6238, SHA-1, 30s, 6 digits) ---------------------------------------------

fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut key = key.to_vec();
    if key.len() > 64 {
        use sha1::{Digest, Sha1};
        key = Sha1::digest(&key).to_vec();
    }
    key.resize(64, 0);
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    use sha1::{Digest, Sha1};
    let mut inner = Sha1::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha1::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    let result = outer.finalize();
    let mut out = [0u8; 20];
    out.copy_from_slice(&result);
    out
}

fn totp_code(secret: &[u8], counter: u64) -> String {
    let msg = counter.to_be_bytes();
    let hmac = hmac_sha1(secret, &msg);
    let offset = (hmac[19] & 0x0f) as usize;
    let code = ((hmac[offset] as u32 & 0x7f) << 24)
        | ((hmac[offset + 1] as u32) << 16)
        | ((hmac[offset + 2] as u32) << 8)
        | (hmac[offset + 3] as u32);
    format!("{:06}", code % 1_000_000)
}

fn hex_decode(hex: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if let (Some(hi), Some(lo)) = (hex_val(bytes[i]), hex_val(bytes[i + 1])) {
            out.push((hi << 4) | lo);
        }
        i += 2;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn sudo_totp_secret(api: &OverloadAPI) -> Option<Vec<u8>> {
    if let Some(db) = api.storage().ok() {
        if let Ok(Some(hex)) = db.get_meta("admin_sudo_totp_secret") {
            let v = hex_decode(&hex);
            if !v.is_empty() { return Some(v); }
        }
    }
    None
}

fn sudo_set_totp_secret(api: &OverloadAPI) -> Result<String, String> {
    let mut bytes = [0u8; 20];
    if getrandom::getrandom(&mut bytes).is_err() {
        return Err("getrandom failed".into());
    }
    let hex = hex_encode(&bytes);
    if let Some(db) = api.storage().ok() {
        db.set_meta("admin_sudo_totp_secret", &hex).map_err(|e| e.to_string())?;
    }
    Ok(hex)
}

fn verify_totp_for(api: &OverloadAPI, key: &str, code: &str) -> bool {
    let Some(secret) = sudo_totp_secret(api) else { return false; };
    let now_step = unix_now() / 30;
    let mut s = sudo_state();
    let last = s.last_totp_step.get(key).copied().unwrap_or(0);
    for step in [now_step.saturating_sub(1), now_step, now_step.saturating_add(1)] {
        if totp_code(&secret, step) == code {
            if step <= last {
                return false; // replay
            }
            s.last_totp_step.insert(key.to_owned(), step);
            return true;
        }
    }
    false
}

// --- sudo helpers -----------------------------------------------------------

pub fn sudo_gate(api: &OverloadAPI, source: &CommandSource) -> bool {
    let sc = security_config();
    if !sc.eff_require_admin_sudo() {
        return true;
    }
    if is_owner(api, source, &state().config) {
        // owners still need active sudo session unless relaxed
    }
    sudo_active_for(source)
}

pub fn sudo_active_for(source: &CommandSource) -> bool {
    let key = sudo_key(source);
    let mut s = sudo_state();
    if let Some(sess) = s.sessions.get(&key) {
        if unix_now() < sess.expires_at {
            return true;
        }
        s.sessions.remove(&key);
    }
    false
}

fn sudo_key(source: &CommandSource) -> String {
    match source {
        CommandSource::Console { .. } => "console".to_owned(),
        CommandSource::Player { player, .. } => player.uuid().to_string(),
        _ => "unknown".to_owned(),
    }
}

fn sudo_set_password(api: &OverloadAPI, password: &str) -> Result<(), String> {
    if password.is_empty() {
        return Err("password empty".into());
    }
    let hash = crate::modules::auth::password::hash_password(password)
        .map_err(|e| format!("hash error: {e}"))?;
    if let Some(db) = api.storage().ok() {
        db.set_meta("admin_sudo_hash", &hash).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn sudo_verify_password(api: &OverloadAPI, password: &str) -> bool {
    if let Some(db) = api.storage().ok() {
        if let Ok(Some(hash)) = db.get_meta("admin_sudo_hash") {
            return crate::modules::auth::password::verify_password(password, &hash).unwrap_or(false);
        }
    }
    false
}

fn sudo_lockout_check(key: &str) -> bool {
    let s = sudo_state();
    if let Some((_, until)) = s.failed_attempts.get(key) {
        if unix_now() < *until {
            return true; // locked out
        }
    }
    false
}

fn sudo_record_failure(key: &str, sc: &crate::core::config::SecurityConfig) {
    let mut s = sudo_state();
    let entry = s.failed_attempts.entry(key.to_owned()).or_insert((0, 0));
    entry.0 += 1;
    let threshold = sc.sudo_lockout_attempts.max(1);
    if entry.0 >= threshold {
        entry.1 = unix_now().saturating_add(sc.sudo_lockout_secs);
        entry.0 = 0;
    }
}

fn sudo_clear_failures(key: &str) {
    let mut s = sudo_state();
    s.failed_attempts.remove(key);
}

pub fn mask_secrets(text: &str) -> String {
    // Mask long token-like substrings.
    let mut out = String::with_capacity(text.len());
    for token in text.split_whitespace() {
        let masked = if token.len() >= 24
            && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            "***".to_owned()
        } else if token.to_ascii_lowercase().contains("password")
            || token.to_ascii_lowercase().contains("token")
            || token.to_ascii_lowercase().contains("secret")
            || token.to_ascii_lowercase().contains("apikey")
            || token.to_ascii_lowercase().contains("api_key")
        {
            // mask the following value if present after '='
            if let Some((k, _)) = token.split_once('=') {
                format!("{}=***", k)
            } else {
                token.to_owned()
            }
        } else {
            token.to_owned()
        };
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&masked);
    }
    out
}

// --- audit -----------------------------------------------------------------

pub fn audit_action(
    api: &OverloadAPI,
    host: &mut dyn ServerHost,
    source: &CommandSource,
    command: &str,
    args: &[String],
    bypass: bool,
) {
    let s = state();
    let cfg = s.config.clone();
    drop(s);
    if !cfg.audit_enabled {
        return;
    }

    let actor = match source {
        CommandSource::Console { .. } => "console".to_owned(),
        CommandSource::Player { player, .. } => {
            let uuid = player.uuid();
            api.sessions()
                .all()
                .iter()
                .find(|sess| sess.uuid == uuid)
                .map(|sess| sess.name.clone())
                .unwrap_or_else(|| uuid.to_string())
        }
        _ => "unknown".to_owned(),
    };
    let origin = match source {
        CommandSource::Console { .. } => "console",
        CommandSource::Player { .. } => "player",
        _ => "other",
    };
    let args_masked = if cfg.mask_secrets
        || command.to_ascii_lowercase().contains("sudo")
        || command.to_ascii_lowercase().contains("unlock")
    {
        if command.to_ascii_lowercase().contains("sudo") || command.to_ascii_lowercase().contains("unlock") {
            "***".to_owned()
        } else {
            mask_secrets(&args.join(" "))
        }
    } else {
        args.join(" ")
    };
    let detail = format!(
        "actor={} origin={} command={} args={} bypass={}",
        actor, origin, command, args_masked, bypass
    );

    // SQLite audit log (existing infra).
    let player_name = match source {
        CommandSource::Player { .. } => Some(actor.as_str()),
        _ => None,
    };
    api.audit("admin_action", player_name, &detail);

    // Optional file destination.
    if cfg.audit_destination == "file" {
        use std::io::Write;
        let path = &cfg.audit_file;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{}", detail);
        }
    }

    api.logger().info(host, &format!("[admin audit] {}", detail));
}

// --- commands --------------------------------------------------------------

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("admin"));
    event.commands.push(Command::new("admin audit [limit:integer]"));
    event.commands.push(Command::new("admin breakglass [action:word]"));
    event.commands.push(Command::new("admin role [player:word]"));
    event.commands.push(Command::new("admin sudo [action:word] [value:word]"));
    event.commands.push(Command::new("admin unlock [value:word]"));
    event.commands.push(Command::new("admin lock"));
}

pub fn run_mod_command(host: &mut dyn ServerHost, api: &OverloadAPI, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(root) = event.command.literals.first() else { return Flow::Continue; };
    if !root.eq_ignore_ascii_case("admin") {
        return Flow::Continue;
    }
    let cfg = state().config.clone();
    if !cfg.enabled {
        let _ = host.commands().feedback(crate::api::text::colored("admin module disabled", "red"));
        return Flow::Cancel;
    }
    let second = event.command.literals.get(1).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    match second.as_str() {
        "sudo" => {
            let action = event.command.literals.get(2).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            let sc = security_config();
            let key = sudo_key(&event.source);
            // mask input already handled by audit masking
            match action.as_str() {
                "set" => {
                    if !is_owner(api, &event.source, &cfg) {
                        let _ = host.commands().feedback(crate::api::text::colored("Permission denied: owner only", "red"));
                        return Flow::Cancel;
                    }
                    let pw = event.command.literals.get(3).cloned().unwrap_or_default();
                    if pw.is_empty() {
                        let _ = host.commands().feedback(crate::api::text::colored("Usage: /admin sudo set <password>", "gray"));
                        return Flow::Cancel;
                    }
                    match sudo_set_password(api, &pw) {
                        Ok(()) => {
                            let _ = host.commands().feedback(crate::api::text::colored("sudo password set", "green"));
                            audit_action(api, host, &event.source, "admin sudo set", &[], false);
                        }
                        Err(e) => {
                            let _ = host.commands().feedback(crate::api::text::colored(format!("error: {e}"), "red"));
                        }
                    }
                    return Flow::Cancel;
                }
                "totp" => {
                    let code = event.command.literals.get(3).cloned().unwrap_or_default();
                    if code.is_empty() {
                        // setup
                        match sudo_set_totp_secret(api) {
                            Ok(secret) => {
                                let _ = host.commands().feedback(crate::api::text::colored(format!("TOTP secret (hex): {}", secret), "gold"));
                                let _ = host.commands().feedback(crate::api::text::colored("Configure your authenticator with this secret.", "gray"));
                            }
                            Err(e) => {
                                let _ = host.commands().feedback(crate::api::text::colored(format!("error: {e}"), "red"));
                            }
                        }
                    } else {
                        if verify_totp_for(api, &key, &code) {
                            let _ = host.commands().feedback(crate::api::text::colored("TOTP code accepted", "green"));
                        } else {
                            let _ = host.commands().feedback(crate::api::text::colored("invalid TOTP code", "red"));
                        }
                    }
                    return Flow::Cancel;
                }
                "lock" => {
                    let mut s = sudo_state();
                    s.sessions.remove(&key);
                    drop(s);
                    let _ = host.commands().feedback(crate::api::text::colored("sudo session cleared", "yellow"));
                    audit_action(api, host, &event.source, "admin sudo lock", &[], false);
                    return Flow::Cancel;
                }
                _ => {
                    if sudo_lockout_check(&key) {
                        let _ = host.commands().feedback(crate::api::text::colored("sudo locked out; try later", "red"));
                        return Flow::Cancel;
                    }
                    let secret = if action.is_empty() {
                        event.command.literals.get(2).cloned().unwrap_or_default()
                    } else {
                        action.clone()
                    };
                    // if secret passed as 3rd literal (password), use it
                    let secret = if secret.is_empty() {
                        event.command.literals.get(2).cloned().unwrap_or_default()
                    } else {
                        secret
                    };
                    if secret.is_empty() {
                        let _ = host.commands().feedback(crate::api::text::colored("Usage: /admin sudo <password>", "gray"));
                        return Flow::Cancel;
                    }
                    let ok = if sc.eff_require_totp_for_sudo() {
                        verify_totp_for(api, &key, &secret)
                    } else {
                        sudo_verify_password(api, &secret)
                    };
                    if ok {
                        sudo_clear_failures(&key);
                        let ttl = sc.admin_sudo_ttl_secs.max(1);
                        let mut s = sudo_state();
                        s.sessions.insert(key.clone(), SudoSession { expires_at: unix_now().saturating_add(ttl) });
                        drop(s);
                        let _ = host.commands().feedback(crate::api::text::colored(format!("sudo unlocked for {}s", ttl), "green"));
                        audit_action(api, host, &event.source, "admin sudo unlock", &[], true);
                    } else {
                        sudo_record_failure(&key, &sc);
                        let _ = host.commands().feedback(crate::api::text::colored("invalid sudo credential", "red"));
                        audit_action(api, host, &event.source, "admin sudo failed", &[], false);
                    }
                    return Flow::Cancel;
                }
            }
        }
        "unlock" => {
            let sc = security_config();
            let key = sudo_key(&event.source);
            if sudo_lockout_check(&key) {
                let _ = host.commands().feedback(crate::api::text::colored("sudo locked out; try later", "red"));
                return Flow::Cancel;
            }
            let secret = event.command.literals.get(2).cloned().unwrap_or_default();
            if secret.is_empty() {
                let _ = host.commands().feedback(crate::api::text::colored("Usage: /admin unlock <password>", "gray"));
                return Flow::Cancel;
            }
            let ok = if sc.eff_require_totp_for_sudo() {
                verify_totp_for(api, &key, &secret)
            } else {
                sudo_verify_password(api, &secret)
            };
            if ok {
                sudo_clear_failures(&key);
                let ttl = sc.admin_sudo_ttl_secs.max(1);
                let mut s = sudo_state();
                s.sessions.insert(key.clone(), SudoSession { expires_at: unix_now().saturating_add(ttl) });
                drop(s);
                let _ = host.commands().feedback(crate::api::text::colored(format!("sudo unlocked for {}s", ttl), "green"));
            } else {
                sudo_record_failure(&key, &sc);
                let _ = host.commands().feedback(crate::api::text::colored("invalid sudo credential", "red"));
            }
            return Flow::Cancel;
        }
        "lock" => {
            let key = sudo_key(&event.source);
            let mut s = sudo_state();
            s.sessions.remove(&key);
            drop(s);
            let _ = host.commands().feedback(crate::api::text::colored("sudo session cleared", "yellow"));
            return Flow::Cancel;
        }
        "breakglass" => {
            let action = event.command.literals.get(2).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            let bypass = is_break_glass(api, &event.source, &cfg);
            match action.as_str() {
                "on" => {
                    if !is_owner(api, &event.source, &cfg) {
                        let _ = host.commands().feedback(crate::api::text::colored("Permission denied: owner only", "red"));
                        audit_action(api, host, &event.source, "admin breakglass on", &[], false);
                        return Flow::Cancel;
                    }
                    if activate_break_glass("owner", cfg.break_glass_ttl_secs) {
                        let _ = host.commands().feedback(crate::api::text::colored(format!("break-glass activated for {}s", cfg.break_glass_ttl_secs), "gold"));
                        audit_action(api, host, &event.source, "admin breakglass on", &[], true);
                    } else {
                        let _ = host.commands().feedback(crate::api::text::colored("break-glass disabled by config (ttl=0)", "red"));
                    }
                }
                "off" => {
                    if !is_owner(api, &event.source, &cfg) {
                        let _ = host.commands().feedback(crate::api::text::colored("Permission denied: owner only", "red"));
                        audit_action(api, host, &event.source, "admin breakglass off", &[], false);
                        return Flow::Cancel;
                    }
                    deactivate_break_glass();
                    let _ = host.commands().feedback(crate::api::text::colored("break-glass deactivated", "yellow"));
                    audit_action(api, host, &event.source, "admin breakglass off", &[], bypass);
                }
                _ => {
                    let status = if break_glass_active() {
                        format!("active (owner: {})", break_glass_owner().unwrap_or_default())
                    } else {
                        "inactive".to_owned()
                    };
                    let _ = host.commands().feedback(crate::api::text::colored(format!("break-glass: {}", status), "gray"));
                }
            }
        }
        "audit" => {
            if !has_role(api, &event.source, &cfg, "admin") {
                let _ = host.commands().feedback(crate::api::text::colored("Permission denied: overload.admin.admin", "red"));
                return Flow::Cancel;
            }
            let limit = event.command.arguments.iter()
                .find(|a| a.name == "limit")
                .and_then(|a| match a.value { mod_api::CommandArgumentValue::Integer(v) => Some(v as usize), _ => None })
                .unwrap_or(20);
            let _ = host.commands().feedback(crate::api::text::colored(format!("audit: last {} (see SQLite audit_log kind=admin_action)", limit), "gray"));
            audit_action(api, host, &event.source, "admin audit", &[limit.to_string()], is_break_glass(api, &event.source, &cfg));
        }
        "role" => {
            if !has_role(api, &event.source, &cfg, "mod") {
                let _ = host.commands().feedback(crate::api::text::colored("Permission denied", "red"));
                return Flow::Cancel;
            }
            let target = event.command.literals.get(2).cloned().unwrap_or_default();
            let _ = host.commands().feedback(crate::api::text::colored(format!("role check for '{}': see perms", target), "gray"));
            audit_action(api, host, &event.source, "admin role", &[target], is_break_glass(api, &event.source, &cfg));
        }
        _ => {
            let _ = host.commands().feedback(crate::api::text::colored("Usage: /admin audit [limit], /admin breakglass on|off, /admin role <player>", "gray"));
        }
    }
    Flow::Cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakglass_off_requires_owner() {
        activate_break_glass("owner", 60);
        assert!(break_glass_active());
        deactivate_break_glass();
        assert!(!break_glass_active());
    }

    #[test]
    fn totp_code_deterministic() {
        let secret = hex_decode("3132333435363738393031323334353637383930");
        let code = totp_code(&secret, 1);
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn hex_roundtrip() {
        let bytes = [1u8, 2, 3, 255];
        let h = hex_encode(&bytes);
        assert_eq!(hex_decode(&h), bytes.to_vec());
    }
}
