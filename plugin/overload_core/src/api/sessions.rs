//! Live player sessions shared by the auth, anti-bot and anti-grief modules.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::RwLock,
    time::{Duration, Instant},
};

/// Immutable snapshot of an online player's session.
#[derive(Clone, Debug)]
pub struct PlayerSession {
    pub uuid: u128,
    pub name: String,
    /// Internal network metadata (not part of the public SDK contract; never log/expose it to
    /// addons or map/chat output).
    pub(crate) address: Option<IpAddr>,
    pub(crate) joined_at: Instant,
    pub authenticated: bool,
    pub registered: bool,
    pub(crate) failed_attempts: u32,
    pub(crate) last_attempt_at: Option<Instant>,
}

/// Authorization state exposed to future modules through [`crate::api::OverloadAPI`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthStatus {
    /// The player is not online.
    Offline,
    /// The player is online, but has not completed `/login` yet.
    Unauthenticated { registered: bool },
    /// The player is online and authenticated.
    Authenticated { registered: bool },
}

impl AuthStatus {
    pub fn is_authenticated(self) -> bool {
        matches!(self, Self::Authenticated { .. })
    }
}

#[derive(Debug, Default)]
pub struct SessionRegistry {
    inner: RwLock<HashMap<u128, PlayerSession>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<u128, PlayerSession>> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<u128, PlayerSession>> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens a fresh unauthenticated session for a player who just joined.
    pub fn open(&self, uuid: u128, name: &str, address: Option<IpAddr>) -> PlayerSession {
        let session = PlayerSession {
            uuid,
            name: name.to_owned(),
            address,
            joined_at: Instant::now(),
            authenticated: false,
            registered: false,
            failed_attempts: 0,
            last_attempt_at: None,
        };
        self.write().insert(uuid, session.clone());
        session
    }

    /// Removes the session when the player leaves; returns the removed snapshot.
    pub fn close(&self, uuid: u128) -> Option<PlayerSession> {
        self.write().remove(&uuid)
    }

    pub fn get(&self, uuid: u128) -> Option<PlayerSession> {
        self.read().get(&uuid).cloned()
    }

    pub fn is_open(&self, uuid: u128) -> bool {
        self.read().contains_key(&uuid)
    }

    pub fn is_authenticated(&self, uuid: u128) -> bool {
        self.read()
            .get(&uuid)
            .is_some_and(|session| session.authenticated)
    }

    pub fn set_authenticated(&self, uuid: u128, authenticated: bool) -> bool {
        let mut inner = self.write();
        match inner.get_mut(&uuid) {
            Some(session) => {
                session.authenticated = authenticated;
                true
            }
            None => false,
        }
    }

    pub fn set_registered(&self, uuid: u128, registered: bool) -> bool {
        let mut inner = self.write();
        match inner.get_mut(&uuid) {
            Some(session) => {
                session.registered = registered;
                true
            }
            None => false,
        }
    }

    /// Counts a failed login attempt and returns the new total.
    pub fn mark_login_failure(&self, uuid: u128) -> u32 {
        let mut inner = self.write();
        match inner.get_mut(&uuid) {
            Some(session) => {
                session.failed_attempts = session.failed_attempts.saturating_add(1);
                session.last_attempt_at = Some(Instant::now());
                session.failed_attempts
            }
            None => 0,
        }
    }

    pub fn clear_login_failures(&self, uuid: u128) {
        if let Some(session) = self.write().get_mut(&uuid) {
            session.failed_attempts = 0;
            session.last_attempt_at = None;
        }
    }

    pub fn status(&self, uuid: u128) -> AuthStatus {
        match self.read().get(&uuid) {
            None => AuthStatus::Offline,
            Some(session) if session.authenticated => AuthStatus::Authenticated {
                registered: session.registered,
            },
            Some(session) => AuthStatus::Unauthenticated {
                registered: session.registered,
            },
        }
    }

    /// Unauthenticated sessions whose login timeout has elapsed.
    pub fn timed_out(&self, now: Instant, timeout: Duration) -> Vec<PlayerSession> {
        let mut found: Vec<PlayerSession> = self
            .read()
            .values()
            .filter(|session| {
                !session.authenticated
                    && now.saturating_duration_since(session.joined_at) >= timeout
            })
            .cloned()
            .collect();
        found.sort_by_key(|session| session.joined_at);
        found
    }

    pub fn all(&self) -> Vec<PlayerSession> {
        self.read().values().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }

    pub fn active_count_for_address(&self, address: Option<IpAddr>) -> usize {
        let Some(address) = address else {
            return 0;
        };
        self.read()
            .values()
            .filter(|session| session.address == Some(address))
            .count()
    }
}
