//! Optional update checker and safe one-command updater for OverloadCore.
//!
//! Background checks hit the GitHub Releases API and never block the tick.
//! Applying an update only stages a `.pending` artifact + backup; the running
//! binary is never overwritten in place.

use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mod_api::{
    Command as ModCommand, CommandSource, Flow, RegisterCommandsEvent, RunModCommandEvent,
    ServerHost,
};
use serde_json::Value;

use crate::{
    api::{OverloadAPI, text::colored},
    core::{config::OverloadConfig, locale, module::OverloadModule},
};

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Default)]
pub struct UpdateInfo {
    pub latest: String,
    pub available: bool,
    pub body: String,
    pub checked_at: u64,
    pub error: Option<String>,
    pub artifact_url: Option<String>,
    pub hash_url: Option<String>,
    pub artifact_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct State {
    config: crate::core::config::UpdatesConfig,
    info: Option<UpdateInfo>,
    checking: bool,
    last_check: u64,
    notified_console: bool,
    pending_notify: Vec<u128>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct UpdatesModule;
impl OverloadModule for UpdatesModule {
    fn name(&self) -> &'static str {
        "updates"
    }

    fn is_config_enabled(&self, config: &crate::core::config::OverloadConfig) -> bool {
        config.updates.check_enabled
    }
    fn on_enable(
        &self,
        api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        let mut s = state();
        s.config = config.updates.clone();
        s.checking = false;
        // initial check
        if s.config.check_enabled {
            spawn_check(s.config.clone());
            s.checking = true;
        }
        subscribe_joins(api);
        Ok(())
    }
    fn on_disable(&self, _api: &OverloadAPI) {}
    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) {
        let mut s = state();
        s.config = config.updates.clone();
        let cfg = s.config.clone();
        let checking = s.checking;
        let last_check = s.last_check;
        let info = s.info.clone();
        let notified = s.notified_console;
        drop(s);

        if !cfg.check_enabled {
            process_pending(host, api, &cfg);
            return;
        }
        let now = unix_now();
        let interval = cfg.check_interval_hours.max(1) * 3600;
        if !checking && (last_check == 0 || now.saturating_sub(last_check) >= interval) {
            let mut s = state();
            s.checking = true;
            drop(s);
            spawn_check(cfg.clone());
        }
        // console notification once
        if let Some(info) = info {
            if info.available && !notified {
                let mut s = state();
                if !s.notified_console {
                    api.logger().info(host, &format!(
                        "OverloadCore update available: {} (current {}). Use /overload update check",
                        info.latest, CURRENT_VERSION
                    ));
                    s.notified_console = true;
                }
                drop(s);
            }
        }
        process_pending(host, api, &cfg);
    }
}

fn process_pending(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    cfg: &crate::core::config::UpdatesConfig,
) {
    let mut s = state();
    if !cfg.notify_admins_on_join {
        s.pending_notify.clear();
        return;
    }
    let info = s.info.clone();
    let pending = std::mem::take(&mut s.pending_notify);
    drop(s);
    let Some(info) = info else {
        return;
    };
    if !info.available {
        return;
    }
    for uuid in pending {
        if !api.has_permission(uuid, "overload.admin.update") {
            continue;
        }
        if let Some(player) = host.player(uuid) {
            let msg = colored(
                locale::t(
                    "en",
                    "updates.update_available_admin",
                    &[("latest", &info.latest), ("current", CURRENT_VERSION)],
                ),
                "gold",
            );
            let _ = player.tell(host, msg);
        }
    }
}

pub static UPDATES: UpdatesModule = UpdatesModule;

// --- CoreEvent subscription for PlayerJoined ---
pub fn subscribe_joins(api: &OverloadAPI) {
    api.subscribe_core("updates_join", |event| {
        if let crate::core::event_bus::CoreEvent::PlayerJoined { uuid, .. } = event {
            let mut s = state();
            s.pending_notify.push(*uuid);
        }
    });
}

pub fn is_enabled(config: &crate::core::config::OverloadConfig) -> bool {
    config.updates.check_enabled
}

pub fn update_available() -> Option<String> {
    let s = state();
    s.info
        .as_ref()
        .filter(|i| i.available)
        .map(|i| i.latest.clone())
}

pub fn current_version() -> &'static str {
    CURRENT_VERSION
}

// --- check spawning ---
fn spawn_check(cfg: crate::core::config::UpdatesConfig) {
    std::thread::spawn(move || {
        let result = do_check(&cfg);
        let mut s = state();
        s.checking = false;
        s.last_check = unix_now();
        match result {
            Ok(info) => {
                s.info = Some(info);
            }
            Err(e) => {
                let mut info = UpdateInfo {
                    checked_at: unix_now(),
                    error: Some(e),
                    ..Default::default()
                };
                info.latest = String::new();
                s.info = Some(info);
            }
        }
    });
}

fn do_check(cfg: &crate::core::config::UpdatesConfig) -> Result<UpdateInfo, String> {
    let repo = cfg.repo.trim();
    if repo.is_empty() {
        return Err("empty repo".into());
    }
    let url = if cfg.channel == "prerelease" {
        format!("https://api.github.com/repos/{}/releases?per_page=5", repo)
    } else {
        format!("https://api.github.com/repos/{}/releases/latest", repo)
    };
    let output = Command::new("curl")
        .args([
            "-sS",
            "-m",
            "20",
            "-H",
            "User-Agent: OverloadCore",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !output.status.success() {
        return Err(format!("curl failed: {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(&text).map_err(|e| format!("json: {e}"))?;

    let release = if cfg.channel == "prerelease" {
        json.as_array()
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(Value::Null)
    } else {
        json.clone()
    };
    if release.is_null() {
        return Err("no release".into());
    }

    let latest = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_owned();
    if latest.is_empty() {
        return Err("no tag_name".into());
    }
    let body = release
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();

    // find assets
    let mut artifact_url = None;
    let mut hash_url = None;
    let mut artifact_name = None;
    let target_name = artifact_filename();
    if let Some(assets) = release.get("assets").and_then(|v| v.as_array()) {
        for a in assets {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_owned());
            if name == target_name {
                artifact_url = url.clone();
                artifact_name = Some(name.to_owned());
            } else if name.ends_with(".sha256")
                || name == "SHA256SUMS"
                || name.to_lowercase().contains("sha256")
            {
                hash_url = url.clone();
            }
        }
    }

    let available = locale::cmp_versions(CURRENT_VERSION, &latest) < 0;
    // channel filter: stable ignores prerelease tags
    let available = if cfg.channel == "stable" && latest.contains('-') {
        false
    } else {
        available
    };

    Ok(UpdateInfo {
        latest,
        available,
        body,
        checked_at: unix_now(),
        error: None,
        artifact_url,
        hash_url,
        artifact_name,
    })
}

fn artifact_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "overload_core.dll"
    } else {
        "overload_core.so"
    }
}

// --- commands ---
pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event
        .commands
        .push(ModCommand::new("overload update [action:word]"));
    event
        .commands
        .push(ModCommand::new("overload update check"));
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if root.to_ascii_lowercase() != "overload" {
        return Flow::Continue;
    }
    let second = event
        .command
        .literals
        .get(1)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "update".into());
    if !matches!(
        second.as_str(),
        "update" | "check" | "check-update" | "apply" | "pregen"
    ) {
        // not our subcommand (e.g. pregen) -> let other handlers try
        if second != "update" {
            return Flow::Continue;
        }
    }
    if second == "pregen" {
        return Flow::Continue;
    }
    let action = second.clone();
    let sub = event
        .command
        .literals
        .get(2)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let action = if action == "update" {
        if sub == "check" { "check" } else { "apply" }
    } else if action == "check" || action == "check-update" {
        "check"
    } else {
        "apply"
    };

    // permission (console allowed)
    let is_console = matches!(event.source, CommandSource::Console { .. });
    if !is_console {
        let uuid = match event.source {
            CommandSource::Player { player, .. } => player.uuid(),
            _ => 0,
        };
        if uuid == 0 || !api.has_permission(uuid, "overload.admin.update") {
            let _ = host
                .commands()
                .feedback(colored("Permission denied: overload.admin.update", "red"));
            return Flow::Cancel;
        }
    }

    match action {
        "check" => {
            let _ = host
                .commands()
                .feedback(colored("Checking for updates...", "yellow"));
            // force a check
            {
                let mut s = state();
                s.checking = true;
                let cfg = s.config.clone();
                drop(s);
                spawn_check(cfg);
            }
            // wait briefly for result (best-effort)
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let s = state();
                if !s.checking {
                    break;
                }
            }
            let s = state();
            if let Some(info) = s.info.clone() {
                if let Some(e) = info.error {
                    let _ = host
                        .commands()
                        .feedback(colored(format!("Check failed: {e}"), "red"));
                } else if info.available {
                    let _ = host.commands().feedback(colored(
                        format!(
                            "Update available: {} (current {}).",
                            info.latest, CURRENT_VERSION
                        ),
                        "green",
                    ));
                    let summary = summarize(&info.body);
                    if !summary.is_empty() {
                        let _ = host
                            .commands()
                            .feedback(colored(format!("Changelog summary:\n{summary}"), "gray"));
                    }
                } else {
                    let _ = host.commands().feedback(colored(
                        format!("Up to date ({}).", CURRENT_VERSION),
                        "green",
                    ));
                }
            }
            Flow::Cancel
        }
        _ => apply_update(host, api),
    }
}

fn summarize(body: &str) -> String {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .take(12)
        .collect::<Vec<_>>()
        .join("\n")
}

fn apply_update(host: &mut dyn ServerHost, _api: &OverloadAPI) -> Flow {
    let info = match state().info.clone() {
        Some(i) => i,
        None => {
            let _ = host.commands().feedback(colored(
                "No update info. Run /overload update check first.",
                "red",
            ));
            return Flow::Cancel;
        }
    };
    if !info.available {
        let _ = host.commands().feedback(colored(
            format!("Already up to date ({}).", CURRENT_VERSION),
            "green",
        ));
        return Flow::Cancel;
    }
    // downgrade protection
    if locale::cmp_versions(CURRENT_VERSION, &info.latest) >= 0 {
        let _ = host.commands().feedback(colored(
            format!(
                "Refusing downgrade: {} is not newer than {}.",
                info.latest, CURRENT_VERSION
            ),
            "red",
        ));
        return Flow::Cancel;
    }
    let artifact_url = match info.artifact_url.clone() {
        Some(u) => u,
        None => {
            let _ = host
                .commands()
                .feedback(colored("No artifact URL in release.", "red"));
            return Flow::Cancel;
        }
    };
    let hash_url = match info.hash_url.clone() {
        Some(u) => u,
        None => {
            let _ = host.commands().feedback(colored(
                "Release has no SHA-256 hash file; aborting for safety.",
                "red",
            ));
            return Flow::Cancel;
        }
    };

    let _ = host.commands().feedback(colored(
        format!("Downloading update {}...", info.latest),
        "yellow",
    ));

    // locate artifact dir
    let artifact_dir = find_artifact_dir();
    let artifact_name = info
        .artifact_name
        .clone()
        .unwrap_or_else(|| artifact_filename().to_owned());
    let pending_path = artifact_dir.join(format!("{}.pending", artifact_filename()));
    let backup_dir = artifact_dir.join(format!("backups/pre-update-{}", CURRENT_VERSION));

    // download artifact
    if let Err(e) = curl_download(&artifact_url, &pending_path) {
        let _ = host
            .commands()
            .feedback(colored(format!("Download failed: {e}"), "red"));
        return Flow::Cancel;
    }
    // download hash
    let hash_tmp = artifact_dir.join("release.sha256.tmp");
    if let Err(e) = curl_download(&hash_url, &hash_tmp) {
        let _ = std::fs::remove_file(&pending_path);
        let _ = host
            .commands()
            .feedback(colored(format!("Hash download failed: {e}"), "red"));
        return Flow::Cancel;
    }
    let hash_text = std::fs::read_to_string(&hash_tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&hash_tmp);
    let expected = parse_expected_hash(&hash_text, &artifact_name);
    let expected = match expected {
        Some(h) => h,
        None => {
            let _ = std::fs::remove_file(&pending_path);
            let _ = host.commands().feedback(colored(
                "Could not parse SHA-256 from hash file; aborting.",
                "red",
            ));
            return Flow::Cancel;
        }
    };

    // verify sha256
    use sha2::{Digest, Sha256};
    let bytes = match std::fs::read(&pending_path) {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&pending_path);
            let _ = host
                .commands()
                .feedback(colored(format!("Read pending failed: {e}"), "red"));
            return Flow::Cancel;
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual = hex_encode(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(&expected) {
        let _ = std::fs::remove_file(&pending_path);
        let _ = host
            .commands()
            .feedback(colored("SHA-256 mismatch; aborting for safety.", "red"));
        return Flow::Cancel;
    }

    // backup current artifact + config
    let _ = std::fs::create_dir_all(&backup_dir);
    let current_artifact = artifact_dir.join(artifact_filename());
    if current_artifact.exists() {
        let _ = std::fs::copy(&current_artifact, backup_dir.join(artifact_filename()));
    }
    // backup config dir if found
    // (best-effort: try ../config/overload_core relative to artifact dir)
    // write helper script
    let helper = if cfg!(target_os = "windows") {
        artifact_dir.join("update.ps1")
    } else {
        artifact_dir.join("update.sh")
    };
    let helper_content = if cfg!(target_os = "windows") {
        format!(
            "Move-Item -Force \"{}\" \"{}\"\nWrite-Host \"Update applied. Start the server.\"\n",
            pending_path.display(),
            current_artifact.display()
        )
    } else {
        format!(
            "#!/bin/sh\nmv -f \"{}\" \"{}\"\nchmod +x \"{}\"\necho \"Update applied. Start the server.\"\n",
            pending_path.display(),
            current_artifact.display(),
            current_artifact.display()
        )
    };
    let _ = std::fs::write(&helper, helper_content);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755));
    }

    let _ = host.commands().feedback(colored(format!(
        "SHA-256 verified. Backup: {}. New artifact staged: {}. Restart the server to apply (helper: {}).",
        backup_dir.display(), pending_path.display(), helper.display()
    ), "green"));
    Flow::Cancel
}

fn find_artifact_dir() -> std::path::PathBuf {
    let candidates = [
        std::path::PathBuf::from("."),
        std::path::PathBuf::from("horizon-native-mods/overload_core"),
        std::path::PathBuf::from("/opt/horizon/engine-export/horizon-native-mods/overload_core"),
    ];
    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    std::path::PathBuf::from(".")
}

fn curl_download(url: &str, out: &std::path::Path) -> Result<(), String> {
    let status = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "-f",
            "-m",
            "300",
            "-o",
            &out.to_string_lossy(),
            url,
        ])
        .status()
        .map_err(|e| format!("curl: {e}"))?;
    if !status.success() {
        return Err(format!("curl exit {status}"));
    }
    Ok(())
}

fn parse_expected_hash(text: &str, artifact_name: &str) -> Option<String> {
    // Try lines "hash  filename" first, then any 64-hex token.
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[1].ends_with(artifact_name) {
            if parts[0].len() == 64 {
                return Some(parts[0].to_owned());
            }
        }
    }
    // fallback: first 64-hex token
    for line in text.lines() {
        for tok in line.split_whitespace() {
            if tok.len() == 64 && tok.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(tok.to_owned());
            }
        }
    }
    None
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_cmp() {
        assert!(locale::cmp_versions(CURRENT_VERSION, "9.9.9") < 0);
        assert!(locale::cmp_versions("1.0.0", "1.0.0") == 0);
    }

    #[test]
    fn parse_hash() {
        let text = "abc123  overload_core.so\n".replace("abc123", &"a".repeat(64));
        let h = parse_expected_hash(&text, "overload_core.so");
        assert_eq!(h.unwrap().len(), 64);
    }

    #[test]
    fn downgrade_guard() {
        assert!(locale::cmp_versions("1.0.1", "1.0.0") > 0);
    }
}
