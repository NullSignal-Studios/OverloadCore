//! Public facade for OverloadCore modules and future modules.
//!
//! [`OverloadAPI`] gives access to player sessions, authorization state, anti-bot/anti-spam checks,
//! the console logger and the shared SQLite database.

pub mod checks;
pub mod logger;
pub mod sessions;
pub mod storage;
pub mod text;

use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

#[allow(unused_imports)]
pub use checks::{
    BlockStats, CheckResult, ConnectionLimits, IpNet, LoginVerdict, ProtectionChecks, TrafficLimit,
    TrafficLimits,
};
pub use logger::Logger;
#[allow(unused_imports)]
pub use sessions::{AuthStatus, PlayerSession, SessionRegistry};
#[allow(unused_imports)]
pub use storage::{AuditEntry, AuthUser, Database, LastPosition, StorageError, uuid_key};

use crate::core::event_bus::{CoreEvent, EventBus};

/// Horizon mod id / package id. Also names the data folder `horizon-mod-data/overload_core/`.
pub const MOD_ID: &str = "overload_core";

/// Shared services for every OverloadCore module.
pub struct OverloadAPI {
    sessions: Arc<SessionRegistry>,
    checks: Arc<ProtectionChecks>,
    logger: Logger,
    events: EventBus,
    storage: OnceLock<Arc<Database>>,
}

impl Default for OverloadAPI {
    fn default() -> Self {
        Self::new()
    }
}

impl OverloadAPI {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(SessionRegistry::new()),
            checks: Arc::new(ProtectionChecks::new()),
            logger: Logger::new(),
            events: EventBus::new(),
            storage: OnceLock::new(),
        }
    }

    pub fn sessions(&self) -> &SessionRegistry {
        &self.sessions
    }

    pub fn checks(&self) -> &ProtectionChecks {
        &self.checks
    }

    pub fn logger(&self) -> &Logger {
        &self.logger
    }

    /// Internal event bus (audit writer and future module subscribers).
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Publishes an event on the internal bus.
    pub fn publish(&self, event: CoreEvent) {
        self.events.publish(&event);
    }

    /// Opens `<instance>/horizon-mod-data/overload_core/overload_core.db` once per process.
    pub fn init_storage(&self, instance_dir: &Path) -> Result<Arc<Database>, StorageError> {
        if let Some(db) = self.storage.get() {
            return Ok(db.clone());
        }
        let data_dir = instance_dir.join("horizon-mod-data").join(MOD_ID);
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| StorageError::new(format!("{}: {e}", data_dir.display())))?;
        let db_path = data_dir.join("overload_core.db");
        let db = Arc::new(Database::open(&db_path)?);
        match self.storage.set(db) {
            Ok(()) => Ok(self.storage.get().expect("storage just set").clone()),
            Err(_) => Ok(self.storage.get().expect("storage set concurrently").clone()),
        }
    }

    /// The shared SQLite database. Fails when [`Self::init_storage`] has not run yet.
    pub fn storage(&self) -> Result<Arc<Database>, StorageError> {
        self.storage
            .get()
            .cloned()
            .ok_or_else(|| StorageError::new("SQLite storage is not initialized"))
    }

    /// Current authorization state of a player.
    pub fn auth_status(&self, uuid: u128) -> AuthStatus {
        self.sessions.status(uuid)
    }

    /// True only for an online, logged-in player when the auth module is enabled.
    pub fn is_authenticated(&self, uuid: u128) -> bool {
        self.sessions.is_authenticated(uuid)
    }

    /// Snapshot of a player's session, if online.
    pub fn session(&self, uuid: u128) -> Option<PlayerSession> {
        self.sessions.get(uuid)
    }

    /// Writes one audit record to SQLite; errors are ignored (the caller may also log to console).
    pub fn audit(&self, kind: &str, player: Option<&str>, detail: &str) {
        if let Ok(db) = self.storage() {
            let _ = db.audit(kind, player, detail);
        }
    }

    /// Snapshot of blocked-action counters.
    pub fn stats(&self) -> BlockStats {
        self.checks.stats()
    }
}
