//! Anti-grief module: chat, command, packet and click rate limits.
//!
//! Each check has its own switch and thresholds in `config/overload_core/config.toml` under `[antigrief]`:
//!
//! * `[antigrief.chat]` — `max_messages` per `window_secs` (excess chat is cancelled with a reply);
//! * `[antigrief.commands]` — `max_commands` per `window_secs` (excess commands are cancelled);
//! * `[antigrief.packets]` — `max_packets_per_second` serverbound play packets, excess is dropped
//!   in `serverbound_packet`;
//! * `[antigrief.clicks]` — `max_clicks_per_second` block/item/container/entity actions, excess is
//!   cancelled.
//!
//! The counters themselves live in the API (`ProtectionChecks`), so other modules can query them.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use mod_api::{Flow, PlayerCommandEvent, ServerChatEvent};

use crate::{
    api::{
        OverloadAPI, TrafficLimit, TrafficLimits,
        text::colored,
    },
    core::{
        config::{ChatLimitConfig, CommandLimitConfig, OverloadConfig},
        event_bus::CoreEvent,
        module::OverloadModule,
    },
};

struct TextLimits {
    chat: ChatLimitConfig,
    commands: CommandLimitConfig,
}

impl Default for TextLimits {
    fn default() -> Self {
        Self {
            chat: ChatLimitConfig::default(),
            commands: CommandLimitConfig::default(),
        }
    }
}

static TEXT_LIMITS: LazyLock<Mutex<TextLimits>> = LazyLock::new(|| Mutex::new(TextLimits::default()));

fn text_limits() -> MutexGuard<'static, TextLimits> {
    TEXT_LIMITS.lock().unwrap_or_else(|e| e.into_inner())
}

fn render_seconds(template: &str, retry_after: Duration) -> String {
    let seconds = retry_after.as_secs().max(1).to_string();
    template.replace("{seconds}", &seconds)
}

/// Packet/click denials are audit events too, but a flood can deny hundreds per second; keep at
/// most one row per player and action per second.
const LIMIT_EVENT_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
enum LimitedAction {
    Packet,
    Click,
}

impl LimitedAction {
    fn key(self) -> u8 {
        match self {
            Self::Packet => 0,
            Self::Click => 1,
        }
    }
}

static LAST_LIMIT_EVENT: LazyLock<Mutex<HashMap<(u8, u128), Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn limit_event_due(action: LimitedAction, uuid: u128) -> bool {
    let now = Instant::now();
    let mut last = LAST_LIMIT_EVENT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.len() > 256 {
        last.retain(|_, at| now.saturating_duration_since(*at) < LIMIT_EVENT_INTERVAL);
    }
    match last.get(&(action.key(), uuid)) {
        Some(at) if now.saturating_duration_since(*at) < LIMIT_EVENT_INTERVAL => false,
        _ => {
            last.insert((action.key(), uuid), now);
            true
        }
    }
}

fn clear_limit_events() {
    LAST_LIMIT_EVENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn publish_limited(api: &OverloadAPI, action: LimitedAction, uuid: u128, retry_after: Duration) {
    if !limit_event_due(action, uuid) {
        return;
    }
    let name = api.sessions().get(uuid).map(|session| session.name);
    let event = match action {
        LimitedAction::Packet => CoreEvent::PacketBlocked {
            uuid,
            name,
            retry_after,
        },
        LimitedAction::Click => CoreEvent::ClickBlocked {
            uuid,
            name,
            retry_after,
        },
    };
    api.publish(event);
}

pub struct AntiGriefModule;

pub static ANTIGRIEF: AntiGriefModule = AntiGriefModule;

impl OverloadModule for AntiGriefModule {
    fn name(&self) -> &'static str {
        "antigrief"
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let cfg = &config.antigrief;
        {
            let mut limits = text_limits();
            limits.chat = cfg.chat.clone();
            limits.commands = cfg.commands.clone();
        }
        clear_limit_events();
        if !cfg.enabled {
            api.checks().configure_traffic(TrafficLimits::disabled());
            return Ok(());
        }
        api.checks().configure_traffic(TrafficLimits {
            chat: TrafficLimit {
                enabled: cfg.chat.enabled,
                max: cfg.chat.max_messages,
                window: Duration::from_secs(cfg.chat.window_secs.max(1)),
            },
            commands: TrafficLimit {
                enabled: cfg.commands.enabled,
                max: cfg.commands.max_commands,
                window: Duration::from_secs(cfg.commands.window_secs.max(1)),
            },
            packets: TrafficLimit {
                enabled: cfg.packets.enabled,
                max: cfg.packets.max_packets_per_second,
                window: Duration::from_secs(1),
            },
            clicks: TrafficLimit {
                enabled: cfg.clicks.enabled,
                max: cfg.clicks.max_clicks_per_second,
                window: Duration::from_secs(1),
            },
        });
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        clear_limit_events();
        api.checks().configure_traffic(TrafficLimits::disabled());
    }
}

/// `server_chat`: cancels messages above the chat rate limit and tells the player why.
pub fn on_chat(api: &OverloadAPI, event: &mut ServerChatEvent<'_>) -> Flow {
    let result = api.checks().check_chat(event.player);
    match result.retry_after() {
        None => Flow::Continue,
        Some(retry_after) => {
            let message = render_seconds(&text_limits().chat.message, retry_after);
            event.replies.push(colored(message, "red"));
            api.publish(CoreEvent::ChatBlocked {
                uuid: event.player,
                name: event.username.to_owned(),
                retry_after,
            });
            Flow::Cancel
        }
    }
}

/// `player_command`: cancels commands above the command rate limit.
pub fn on_command(api: &OverloadAPI, event: &mut PlayerCommandEvent<'_>) -> Flow {
    let result = api.checks().check_command(event.player);
    match result.retry_after() {
        None => Flow::Continue,
        Some(retry_after) => {
            let message = render_seconds(&text_limits().commands.message, retry_after);
            event.replies.push(colored(message, "red"));
            api.publish(CoreEvent::CommandBlocked {
                uuid: event.player,
                name: event.name.to_owned(),
                retry_after,
            });
            Flow::Cancel
        }
    }
}

/// `serverbound_packet`: drops packets above the per-second packet budget.
pub fn on_packet(api: &OverloadAPI, uuid: u128) -> Flow {
    match api.checks().check_packet(uuid).retry_after() {
        None => Flow::Continue,
        Some(retry_after) => {
            publish_limited(api, LimitedAction::Packet, uuid, retry_after);
            Flow::Cancel
        }
    }
}

/// Interaction hooks: cancels clicks/actions above the per-second click budget.
pub fn on_click(api: &OverloadAPI, uuid: u128) -> Flow {
    match api.checks().check_click(uuid).retry_after() {
        None => Flow::Continue,
        Some(retry_after) => {
            publish_limited(api, LimitedAction::Click, uuid, retry_after);
            Flow::Cancel
        }
    }
}
