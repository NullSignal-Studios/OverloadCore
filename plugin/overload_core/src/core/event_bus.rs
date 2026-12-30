//! Internal synchronous event bus. The runtime publishes high-level [`CoreEvent`]s; subscribers
//! (currently the SQLite audit writer, and future modules) are called in registration order.

use std::{sync::{Arc, RwLock, atomic::{AtomicBool, Ordering}}, time::Duration};

/// Why a connection or login was refused by the anti-bot guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    Flood,
    TooManySessions,
}

impl BlockReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flood => "flood",
            Self::TooManySessions => "too_many_sessions",
        }
    }
}

/// Global toggle for IP redaction in audit (updated from SecurityConfig on config load).
pub static REDACT_IP_IN_AUDIT: AtomicBool = AtomicBool::new(false);

pub fn set_redact_ip_in_audit(value: bool) {
    REDACT_IP_IN_AUDIT.store(value, Ordering::Relaxed);
}
#[derive(Clone, Debug)]
pub enum CoreEvent {
    ServerStarted { dedicated: bool },
    ServerStopping,
    PlayerJoined { uuid: u128, name: String, address: Option<String> },
    PlayerLeft { uuid: u128, name: String },
    PlayerRegistered { uuid: u128, name: String },
    PlayerAuthenticated { uuid: u128, name: String },
    LoginFailed { uuid: u128, name: String, attempts: u32, locked: bool },
    LoginLocked { uuid: u128, name: String, retry_after: Duration },
    LoginTimedOut { uuid: u128, name: String },
    PasswordChanged { uuid: u128, name: String },
    ChatBlocked { uuid: u128, name: String, retry_after: Duration },
    CommandBlocked { uuid: u128, name: String, retry_after: Duration },
    PacketBlocked { uuid: u128, name: Option<String>, retry_after: Duration },
    ClickBlocked { uuid: u128, name: Option<String>, retry_after: Duration },
    ConnectionBlocked { address: String, reason: BlockReason },
    SessionsKicked { address: String, count: usize },
}

impl CoreEvent {
    /// `(kind, player, detail)` for the audit log, or `None` for events not worth a row.
    pub fn audit(&self) -> Option<(&'static str, Option<String>, String)> {
        let uuid_hex = |uuid: u128| format!("{uuid:032x}");
        let retry_secs = |duration: Duration| duration.as_secs().max(1);
        Some(match self {
            Self::ServerStarted { dedicated } => (
                "server_started",
                None,
                format!("dedicated={dedicated}"),
            ),
            Self::ServerStopping => ("server_stopping", None, String::new()),
            Self::PlayerJoined { uuid, name, address } => {
                let detail = if REDACT_IP_IN_AUDIT.load(Ordering::Relaxed) {
                    format!("uuid={}", uuid_hex(*uuid))
                } else {
                    format!("uuid={} address={}", uuid_hex(*uuid), address.as_deref().unwrap_or("-"))
                };
                ("player_joined", Some(name.clone()), detail)
            },
            Self::PlayerLeft { uuid, name } => (
                "player_left",
                Some(name.clone()),
                format!("uuid={}", uuid_hex(*uuid)),
            ),
            Self::PlayerRegistered { uuid, name } => (
                "auth_register",
                Some(name.clone()),
                format!("uuid={}", uuid_hex(*uuid)),
            ),
            Self::PlayerAuthenticated { uuid, name } => (
                "auth_login",
                Some(name.clone()),
                format!("uuid={}", uuid_hex(*uuid)),
            ),
            Self::LoginFailed { uuid, name, attempts, locked } => (
                "auth_login_failed",
                Some(name.clone()),
                format!("uuid={} attempts={attempts} locked={locked}", uuid_hex(*uuid)),
            ),
            Self::LoginLocked { uuid, name, retry_after } => (
                "auth_login_locked",
                Some(name.clone()),
                format!("uuid={} retry_after={}s", uuid_hex(*uuid), retry_secs(*retry_after)),
            ),
            Self::LoginTimedOut { uuid, name } => (
                "auth_timeout",
                Some(name.clone()),
                format!("uuid={}", uuid_hex(*uuid)),
            ),
            Self::PasswordChanged { uuid, name } => (
                "auth_changepass",
                Some(name.clone()),
                format!("uuid={}", uuid_hex(*uuid)),
            ),
            Self::ChatBlocked { uuid, name, retry_after } => (
                "chat_rate_limited",
                Some(name.clone()),
                format!("uuid={} retry_after={}s", uuid_hex(*uuid), retry_secs(*retry_after)),
            ),
            Self::CommandBlocked { uuid, name, retry_after } => (
                "command_rate_limited",
                Some(name.clone()),
                format!("uuid={} retry_after={}s", uuid_hex(*uuid), retry_secs(*retry_after)),
            ),
            Self::PacketBlocked { uuid, name, retry_after } => (
                "packet_rate_limited",
                name.clone(),
                format!("uuid={} retry_after={}s", uuid_hex(*uuid), retry_secs(*retry_after)),
            ),
            Self::ClickBlocked { uuid, name, retry_after } => (
                "click_rate_limited",
                name.clone(),
                format!("uuid={} retry_after={}s", uuid_hex(*uuid), retry_secs(*retry_after)),
            ),
            Self::ConnectionBlocked { address, reason } => {
                let detail = if REDACT_IP_IN_AUDIT.load(Ordering::Relaxed) {
                    format!("reason={}", reason.as_str())
                } else {
                    format!("address={address} reason={}", reason.as_str())
                };
                ("connection_blocked", None, detail)
            },
            Self::SessionsKicked { address, count } => {
                let detail = if REDACT_IP_IN_AUDIT.load(Ordering::Relaxed) {
                    format!("count={count}")
                } else {
                    format!("address={address} count={count}")
                };
                ("sessions_kicked", None, detail)
            },
        })
    }
}

type Handler = Arc<dyn Fn(&CoreEvent) + Send + Sync>;

struct Subscriber {
    name: &'static str,
    handler: Handler,
}

/// Synchronous publish/subscribe bus. Handlers must stay short; the audit handler only writes one row.
#[derive(Default)]
pub struct EventBus {
    subscribers: RwLock<Vec<Subscriber>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe<F>(&self, name: &'static str, handler: F)
    where
        F: Fn(&CoreEvent) + Send + Sync + 'static,
    {
        let mut subscribers = self.subscribers.write().unwrap_or_else(|e| e.into_inner());
        if subscribers.iter().any(|existing| existing.name == name) {
            return;
        }
        subscribers.push(Subscriber {
            name,
            handler: Arc::new(handler),
        });
    }

    pub fn publish(&self, event: &CoreEvent) {
        let handlers: Vec<Handler> = {
            let subscribers = self.subscribers.read().unwrap_or_else(|e| e.into_inner());
            subscribers
                .iter()
                .map(|subscriber| subscriber.handler.clone())
                .collect()
        };
        for handler in handlers {
            handler(event);
        }
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_excludes_ip_addresses() {
        crate::core::event_bus::set_redact_ip_in_audit(true);
        let event = CoreEvent::PlayerJoined {
            uuid: 1,
            name: "alice".into(),
            address: Some("10.0.0.5".into()),
        };
        let (_, _, detail) = event.audit().unwrap();
        assert!(!detail.contains("10.0.0.5"));
        assert!(!detail.contains("address"));

        let event = CoreEvent::ConnectionBlocked {
            address: "192.168.1.1".into(),
            reason: BlockReason::Flood,
        };
        let (_, _, detail) = event.audit().unwrap();
        assert!(!detail.contains("192.168.1.1"));
        assert!(!detail.contains("address"));

        let event = CoreEvent::SessionsKicked {
            address: "172.16.0.1".into(),
            count: 3,
        };
        let (_, _, detail) = event.audit().unwrap();
        assert!(!detail.contains("172.16.0.1"));
        assert!(!detail.contains("address"));
    }
}
