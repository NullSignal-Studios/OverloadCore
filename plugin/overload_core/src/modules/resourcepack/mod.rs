//! Resource pack module (v1.3.0).
//!
//! Config-driven resource pack metadata (URL, version, SHA-1, required flag) with
//! safe SHA-1 validation/computation and admin commands. Actual client delivery
//! depends on Horizon's packet API; this module keeps the metadata and audit trail.

use std::sync::{LazyLock, Mutex};

use mod_api::{Command, Flow, RegisterCommandsEvent, RunModCommandEvent, ServerHost};
use sha1::{Digest, Sha1};

use crate::{
    api::OverloadAPI,
    core::{config::OverloadConfig, module::OverloadModule},
    modules::admin,
};

#[derive(Clone, Debug, Default)]
struct State {
    config: crate::core::config::ResourcepackConfig,
    computed_sha1: Option<String>,
    valid: bool,
    status: String,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

pub struct ResourcepackModule;
impl OverloadModule for ResourcepackModule {
    fn name(&self) -> &'static str { "resourcepack" }
    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut s = state();
        s.config = config.resourcepack.clone();
        recompute(&mut s);
        Ok(())
    }
    fn on_disable(&self, _api: &OverloadAPI) {}
    fn on_tick(&self, _host: &mut dyn ServerHost, _api: &OverloadAPI, config: &OverloadConfig) {
        let mut s = state();
        s.config = config.resourcepack.clone();
        // recompute if sha1 override changed? Keep simple: only on enable/reload.
    }
}

pub static RESOURCEPACK: ResourcepackModule = ResourcepackModule;

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Normalize and validate a SHA-1 hex string (40 chars, case-insensitive).
pub fn normalize_sha1(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 40 {
        return None;
    }
    if !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Compute SHA-1 of a file.
pub fn compute_sha1(path: &str) -> Result<String, String> {
    use std::fs::File;
    use std::io::Read;
    let mut file = File::open(path).map_err(|e| format!("open: {e}"))?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let result = hasher.finalize();
    Ok(result.iter().map(|b| format!("{:02x}", b)).collect())
}

fn recompute(s: &mut State) {
    let cfg = s.config.clone();
    if !cfg.enabled {
        s.valid = false;
        s.status = "disabled".into();
        s.computed_sha1 = None;
        return;
    }
    // override
    if !cfg.sha1.trim().is_empty() {
        match normalize_sha1(&cfg.sha1) {
            Some(h) => {
                s.computed_sha1 = Some(h);
                s.valid = true;
                s.status = "ok (override)".into();
                return;
            }
            None => {
                s.valid = false;
                s.status = "invalid sha1 override".into();
                s.computed_sha1 = None;
                return;
            }
        }
    }
    // compute from local_path
    if !cfg.local_path.trim().is_empty() {
        match compute_sha1(cfg.local_path.trim()) {
            Ok(h) => {
                s.computed_sha1 = Some(h);
                s.valid = true;
                s.status = "ok (computed)".into();
                return;
            }
            Err(e) => {
                s.valid = false;
                s.status = format!("compute failed: {e}");
                s.computed_sha1 = None;
                return;
            }
        }
    }
    // no sha1 provided
    if cfg.url.trim().is_empty() {
        s.valid = false;
        s.status = "no url/sha1".into();
        s.computed_sha1 = None;
    } else {
        // url present but no sha1 -> allow but warn
        s.valid = true;
        s.status = "ok (no sha1)".into();
        s.computed_sha1 = None;
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("rp"));
    event.commands.push(Command::new("rp status"));
    event.commands.push(Command::new("rp reload"));
}

pub fn run_mod_command(host: &mut dyn ServerHost, api: &OverloadAPI, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(root) = event.command.literals.first() else { return Flow::Continue; };
    if !root.eq_ignore_ascii_case("rp") {
        return Flow::Continue;
    }
    let cfg = state().config.clone();
    if !cfg.enabled {
        let _ = host.commands().feedback(crate::api::text::colored("resourcepack module disabled", "red"));
        return Flow::Cancel;
    }
    let second = event.command.literals.get(1).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    match second.as_str() {
        "status" => {
            let s = state();
            let sha = s.computed_sha1.clone().unwrap_or_else(|| "(none)".into());
            let _ = host.commands().feedback(crate::api::text::colored(
                format!("version={} url={} sha1={} valid={} required={} status={}",
                    s.config.version, s.config.url, sha, s.valid, s.config.required, s.status),
                "gray",
            ));
            admin::audit_action(api, host, &event.source, "rp status", &[], admin::is_break_glass_current(api, &event.source));
        }
        "reload" => {
            let cfg_rp = state().config.clone();
            let relaxed = !cfg_rp.enforce_roles;
            if !relaxed && !admin::has_role_current(api, &event.source, "admin") {
                let _ = host.commands().feedback(crate::api::text::colored("Permission denied", "red"));
                return Flow::Cancel;
            }
            {
                let mut s = state();
                s.config = cfg.clone();
                recompute(&mut s);
                let status = s.status.clone();
                let _ = host.commands().feedback(crate::api::text::colored(format!("reloaded: {}", status), "green"));
            }
            admin::audit_action(api, host, &event.source, "rp reload", &[], admin::is_break_glass_current(api, &event.source));
        }
        _ => {
            let _ = host.commands().feedback(crate::api::text::colored("Usage: /rp status, /rp reload", "gray"));
        }
    }
    Flow::Cancel
}

// tests
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_sha1_valid() {
        let h = "A".repeat(40);
        let n = normalize_sha1(&h).unwrap();
        assert_eq!(n.len(), 40);
        assert!(n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn normalize_sha1_invalid_length() {
        assert!(normalize_sha1("abc").is_none());
    }

    #[test]
    fn normalize_sha1_invalid_chars() {
        let h = "g".repeat(40);
        assert!(normalize_sha1(&h).is_none());
    }

    #[test]
    fn compute_sha1_tempfile() {
        use std::io::Write;
        let dir = std::env::temp_dir();
        let path = dir.join("rp_test_sha1.txt");
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(b"hello").unwrap();
        let h = compute_sha1(path.to_str().unwrap()).unwrap();
        // known sha1 of "hello"
        assert_eq!(h, "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn recompute_bad_override() {
        let mut s = State::default();
        s.config.enabled = true;
        s.config.sha1 = "zzz".into();
        recompute(&mut s);
        assert!(!s.valid);
    }

    #[test]
    fn recompute_disabled() {
        let mut s = State::default();
        s.config.enabled = false;
        recompute(&mut s);
        assert!(!s.valid);
        assert_eq!(s.status, "disabled");
    }
}
