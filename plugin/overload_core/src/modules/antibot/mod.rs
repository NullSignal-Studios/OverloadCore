//! Connection limiter module (anti-bot).
//!
//! * `connection_accepted`: per-IP sliding window for accepted TCP connections; the first
//!   connection over the limit puts the IP on a temporary block list and cancels it.
//! * `player_login_start`: IPs serving a flood block are refused; per-IP simultaneous sessions
//!   are capped as well.
//! * `server_tick`: logs new blocks to the event bus and disconnects sessions that already
//!   belong to a freshly blocked IP (temporary auto-kick).
//!
//! Whitelisted addresses and CIDR ranges (loopback and private LAN networks by default) bypass
//! every check.

use std::{
    sync::{LazyLock, Mutex},
    time::Duration,
};

use mod_api::{ConnectionAcceptedEvent, Flow, PlayerLoginStartEvent, ServerHost};

use crate::{
    api::{
        ConnectionLimits, IpNet, LoginVerdict, OverloadAPI,
        text::colored,
    },
    core::{
        config::{AntiBotMessages, OverloadConfig},
        event_bus::{BlockReason, CoreEvent},
        module::OverloadModule,
    },
};

static MESSAGES: LazyLock<Mutex<AntiBotMessages>> =
    LazyLock::new(|| Mutex::new(AntiBotMessages::default()));

fn messages() -> AntiBotMessages {
    MESSAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn render(template: &str, key: &str, value: &str) -> String {
    template.replace(&format!("{{{key}}}"), value)
}

pub struct AntiBotModule;

pub static ANTIBOT: AntiBotModule = AntiBotModule;

impl OverloadModule for AntiBotModule {
    fn name(&self) -> &'static str {
        "antibot"
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let cfg = &config.antibot;
        *MESSAGES.lock().unwrap_or_else(|e| e.into_inner()) = cfg.messages.clone();
        if !cfg.enabled {
            api.checks().configure_connection(ConnectionLimits::disabled());
            return Ok(());
        }
        let whitelist: Vec<IpNet> = cfg
            .whitelist
            .iter()
            .filter_map(|entry| entry.trim().parse::<IpNet>().ok())
            .collect();
        api.checks().configure_connection(ConnectionLimits {
            enabled: true,
            window: Duration::from_secs(cfg.window_secs.max(1)),
            max_connections_per_minute: cfg.max_connections_per_minute,
            max_sessions_per_ip: cfg.max_sessions_per_ip,
            block_duration: Duration::from_secs(cfg.block_duration_secs.max(1)),
            whitelist,
        });
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        api.checks().configure_connection(ConnectionLimits::disabled());
    }

    fn on_tick(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        tick(host, api, config);
    }
}

/// `connection_accepted`: counts the connection and refuses it once the IP is blocked.
pub fn on_connection_accepted(api: &OverloadAPI, event: &mut ConnectionAcceptedEvent<'_>) -> Flow {
    if api.checks().check_connection(event.address) {
        Flow::Continue
    } else {
        Flow::Cancel
    }
}

/// `player_login_start`: refuses logins from blocked IPs and above the simultaneous-session cap.
pub fn on_login_start(api: &OverloadAPI, event: &mut PlayerLoginStartEvent<'_>) -> Flow {
    match api.checks().check_login(event.address) {
        LoginVerdict::Allowed => Flow::Continue,
        LoginVerdict::Blocked { retry_after } => {
            let seconds = retry_after.as_secs().max(1).to_string();
            let message = render(&messages().ip_blocked, "seconds", &seconds);
            *event.reason = Some(colored(message, "red"));
            Flow::Cancel
        }
        LoginVerdict::TooManySessions { max } => {
            let message = render(&messages().too_many_sessions, "max", &max.to_string());
            *event.reason = Some(colored(message, "red"));
            Flow::Cancel
        }
    }
}

/// `server_tick` (end of tick): announces freshly blocked IPs and kicks their online sessions.
pub fn tick(host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
    let blocked = api.checks().take_newly_blocked();
    if blocked.is_empty() {
        return;
    }
    let messages = messages();
    let block_secs = config.antibot.block_duration_secs.max(1);
    let sessions = api.sessions().all();
    for ip in blocked {
        let address = ip.to_string();
        api.publish(CoreEvent::ConnectionBlocked {
            address: address.clone(),
            reason: BlockReason::Flood,
        });
        api.logger().warn(
            host,
            format!("antibot: {address} blocked for {block_secs}s (connection flood)"),
        );
        let mut kicked = 0usize;
        for session in sessions
            .iter()
            .filter(|session| session.address == Some(ip))
        {
            if let Some(player) = host.player(session.uuid) {
                let _ = player.disconnect(host, colored(messages.flood_kick.clone(), "red"));
                kicked += 1;
            }
        }
        if kicked > 0 {
            api.logger().warn(
                host,
                format!("antibot: disconnected {kicked} session(s) from {address}"),
            );
            api.publish(CoreEvent::SessionsKicked {
                address,
                count: kicked,
            });
        }
    }
}
