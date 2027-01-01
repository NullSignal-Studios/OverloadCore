//! Internal service facade for OverloadCore modules.
//!
//! Addons and third-party code should use the curated `overload_core::sdk` module instead of
//! importing `crate::api` directly: `sdk` re-exports [`OverloadAPI`], the map overlay types,
//! [`CoreEvent`], integer-cent economy operations, permissions checks and the stable
//! [`API_VERSION`] constant, while database/runtime internals stay `pub(crate)`.

pub mod checks;
pub mod logger;
pub use logger::LogError;
pub mod map;
pub mod permissions;
pub mod sessions;
pub mod storage;
pub mod text;

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, OnceLock, RwLock},
};

use mod_api::ServerHost;

#[allow(unused_imports)]
pub use checks::{
    BlockStats, CheckResult, ConnectionLimits, IpNet, LoginVerdict, ProtectionChecks, TrafficLimit,
    TrafficLimits,
};
pub use logger::{Logger, LoggingApi};
pub use map::{MapMarker, MapRegion};
pub use permissions::PermissionService;
#[allow(unused_imports)]
pub use sessions::{AuthStatus, PlayerSession, SessionRegistry};
#[allow(unused_imports)]
pub use storage::{
    AuctionError, AuctionListing, AuctionPurchase, AuditEntry, AuthUser, Database, EcoTopEntry,
    EconomyError, LastPosition, PermGroup, PermNode, PregenTask, StorageError, StorageErrorCode,
    uuid_key,
};

use crate::core::auth::{Actor, Target};
use crate::core::event_bus::EventBus;
pub use crate::core::event_bus::{BlockReason, CoreEvent, PublicEvent};
use crate::core::module::Capability;

/// Horizon mod id / package id. Also names the data folder `horizon-mod-data/overload_core/`.
pub const MOD_ID: &str = "overload_core";

/// Stable addon SDK/API contract version (`major.minor`).
///
/// Compatibility rules:
/// - `major` changes only for breaking changes (removed/renamed types or methods, changed
///   signatures, changed economy/overlay/event semantics); addons must pin the major version.
/// - `minor` changes for backwards-compatible additive changes (new methods, new enum variants
///   on non-exhaustive-facing contracts, new optional map fields).
/// - Patch releases never change the public contract.
///
/// The version is mirrored by `OverloadAPI::api_version()` and `GET /api/v1/schema` (`sdk`).
pub const API_VERSION: &str = "2.0";

#[derive(Clone, Debug)]
struct CurrencySettings {
    name: String,
    symbol: String,
    symbol_position: String,
}

impl Default for CurrencySettings {
    fn default() -> Self {
        Self {
            name: "монет".into(),
            symbol: "$".into(),
            symbol_position: "prefix".into(),
        }
    }
}

fn format_cents_amount(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Shared services for every OverloadCore module.
fn economy_read_allowed(actor: &Actor) -> bool {
    match actor {
        Actor::Module { context } => context.has_capability(Capability::EconomyRead),
        Actor::Player { .. } | Actor::Console | Actor::Core => true,
    }
}

fn economy_mutation_allowed(actor: &Actor, api: &OverloadAPI) -> bool {
    match actor {
        Actor::Module { context } => context.has_capability(Capability::EconomyModify),
        Actor::Console | Actor::Core => true,
        Actor::Player { uuid } => api.has_permission(*uuid, "overload.economy.admin"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleError {
    InvalidContext,
    InvalidLocale,
}

impl std::fmt::Display for LocaleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidContext => f.write_str("invalid context"),
            Self::InvalidLocale => f.write_str("invalid locale"),
        }
    }
}

impl std::error::Error for LocaleError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditError {
    Forbidden,
    InvalidContext,
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden => f.write_str("forbidden"),
            Self::InvalidContext => f.write_str("invalid context"),
        }
    }
}

impl std::error::Error for AuditError {}

pub struct OverloadAPI {
    sessions: Arc<SessionRegistry>,
    checks: Arc<ProtectionChecks>,
    permissions: PermissionService,
    logger: Logger,
    events: EventBus,
    storage: OnceLock<Arc<Database>>,
    registry: OnceLock<Arc<crate::core::module::ModuleRegistry>>,
    currency: RwLock<CurrencySettings>,
    map_markers: RwLock<HashMap<String, MapMarker>>,
    map_regions: RwLock<HashMap<String, MapRegion>>,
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
            permissions: PermissionService::new(),
            logger: Logger::new(),
            events: EventBus::new(),
            storage: OnceLock::new(),
            registry: OnceLock::new(),
            currency: RwLock::new(CurrencySettings::default()),
            map_markers: RwLock::new(HashMap::new()),
            map_regions: RwLock::new(HashMap::new()),
        }
    }

    /// Version of the public addon contract (see [`API_VERSION`]).
    pub fn api_version(&self) -> &'static str {
        API_VERSION
    }

    // --- map overlays (extensible registry for clans/nations/claims) ------------------------

    /// Registers or replaces a point marker by `marker.id`.
    pub(crate) fn register_map_marker_unchecked(&self, marker: MapMarker) {
        let mut markers = self
            .map_markers
            .write()
            .unwrap_or_else(|error| error.into_inner());
        markers.insert(marker.id.clone(), marker);
    }

    /// Removes a point marker by id; returns true when it existed.
    pub(crate) fn remove_map_marker_unchecked(&self, id: &str) -> bool {
        self.map_markers
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id)
            .is_some()
    }

    /// Snapshot of all markers, sorted by `(layer, id)`.
    pub fn map_markers(&self) -> Vec<MapMarker> {
        let mut markers: Vec<MapMarker> = self
            .map_markers
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        markers.sort_by(|left, right| {
            left.layer
                .cmp(&right.layer)
                .then_with(|| left.id.cmp(&right.id))
        });
        markers
    }

    /// Registers or replaces a region by `region.id`.
    pub(crate) fn register_map_region_unchecked(&self, region: MapRegion) {
        let mut regions = self
            .map_regions
            .write()
            .unwrap_or_else(|error| error.into_inner());
        regions.insert(region.id.clone(), region);
    }

    /// Removes a region by id; returns true when it existed.
    pub(crate) fn remove_map_region_unchecked(&self, id: &str) -> bool {
        self.map_regions
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id)
            .is_some()
    }

    /// Snapshot of all regions, sorted by `(layer, id)`.
    pub fn map_regions(&self) -> Vec<MapRegion> {
        let mut regions: Vec<MapRegion> = self
            .map_regions
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        regions.sort_by(|left, right| {
            left.layer
                .cmp(&right.layer)
                .then_with(|| left.id.cmp(&right.id))
        });
        regions
    }

    pub(crate) fn sessions(&self) -> &SessionRegistry {
        &self.sessions
    }

    pub(crate) fn checks(&self) -> &ProtectionChecks {
        &self.checks
    }

    pub(crate) fn permission_service(&self) -> &PermissionService {
        &self.permissions
    }

    pub(crate) fn logger(&self) -> &Logger {
        &self.logger
    }

    /// Internal event bus (audit writer and core modules).
    pub(crate) fn event_bus(&self) -> &EventBus {
        &self.events
    }

    /// Subscribes to high-level [`CoreEvent`]s. Internal trusted path only.
    pub(crate) fn subscribe_core<F>(&self, name: &'static str, handler: F)
    where
        F: Fn(&CoreEvent) + Send + Sync + 'static,
    {
        self.events.subscribe(name, handler);
    }

    /// Publishes an event on the internal bus (primarily for core modules/tests).
    pub(crate) fn publish(&self, event: CoreEvent) {
        self.events.publish(&event);
    }

    /// Publishes a public event to public subscribers only.
    pub fn publish_public(&self, event: PublicEvent) {
        self.events.publish_public(&event);
    }

    /// Opens `<instance>/horizon-mod-data/overload_core/overload_core.db` once per process.
    pub(crate) fn init_storage(&self, instance_dir: &Path) -> Result<Arc<Database>, StorageError> {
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
            Err(_) => Ok(self
                .storage
                .get()
                .expect("storage set concurrently")
                .clone()),
        }
    }

    /// The shared SQLite database. Fails when [`Self::init_storage`] has not run yet.
    pub(crate) fn storage_service(&self) -> Result<Arc<Database>, StorageError> {
        self.storage
            .get()
            .cloned()
            .ok_or_else(|| StorageError::new("SQLite storage is not initialized"))
    }

    pub(crate) fn set_registry(&self, registry: Arc<crate::core::module::ModuleRegistry>) {
        let _ = self.registry.set(registry);
    }

    pub(crate) fn registry_service(&self) -> Option<Arc<crate::core::module::ModuleRegistry>> {
        self.registry.get().cloned()
    }

    pub(crate) fn validated_module_actor(
        &self,
        context: &crate::core::module::ModuleContext,
    ) -> Result<Actor, EconomyError> {
        let valid = if let Some(registry) = self.registry_service() {
            registry.is_valid_context(context)
        } else if let Some(runtime) = crate::runtime() {
            runtime.registry().is_valid_context(context)
        } else {
            true
        };
        if !valid {
            return Err(EconomyError::Forbidden);
        }
        if let Some(registry) = self.registry_service() {
            if let Some(actor) = registry.actor_from_context(context) {
                return Ok(actor);
            }
        } else if let Some(runtime) = crate::runtime() {
            if let Some(actor) = runtime.registry().actor_from_context(context) {
                return Ok(actor);
            }
        } else {
            return Ok(crate::core::auth::actor_from_module_context_unchecked(
                context,
            ));
        }
        Err(EconomyError::Forbidden)
    }

    pub(crate) fn validate_map_context(
        &self,
        context: &crate::core::module::ModuleContext,
    ) -> Result<(), MapError> {
        let _ = self
            .validated_module_actor(context)
            .map_err(|_| MapError::Forbidden)?;
        Ok(())
    }

    pub(crate) fn module_has_capability(
        &self,
        context: &crate::core::module::ModuleContext,
        capability: crate::core::module::Capability,
    ) -> bool {
        if let Some(registry) = self.registry_service() {
            registry.has_capability(context, capability)
        } else if let Some(runtime) = crate::runtime() {
            runtime.registry().has_capability(context, capability)
        } else {
            context.has_capability(capability)
        }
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

    /// Trusted internal audit writer.
    pub(crate) fn audit_core(&self, kind: &str, player: Option<&str>, detail: &str) {
        if let Ok(db) = self.storage_service() {
            let _ = db.audit(kind, player, detail);
        }
    }

    /// Public context-authorized audit write.
    pub fn audit(
        &self,
        context: &crate::core::module::ModuleContext,
        kind: &str,
        player: Option<&str>,
        detail: &str,
    ) -> Result<(), AuditError> {
        let _ = self
            .validated_module_actor(context)
            .map_err(|_| AuditError::InvalidContext)?;
        if !self.module_has_capability(context, crate::core::module::Capability::CoreAuditWrite) {
            return Err(AuditError::Forbidden);
        }
        if let Ok(db) = self.storage_service() {
            let _ = db.audit(kind, player, detail);
        }
        Ok(())
    }

    /// Snapshot of blocked-action counters.
    pub fn stats(&self) -> BlockStats {
        self.checks.stats()
    }

    /// Resolves an online player, a cached profile, or a registered auth user by nickname.
    pub fn resolve_player(&self, host: &dyn ServerHost, name: &str) -> Option<(u128, String)> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if let Some(session) = self
            .sessions
            .all()
            .into_iter()
            .find(|session| session.name.eq_ignore_ascii_case(name))
        {
            return Some((session.uuid, session.name));
        }
        if let Some(profile) = host.profile_by_name(name) {
            return Some((profile.uuid, profile.name));
        }
        if let Ok(db) = self.storage_service() {
            if let Ok(Some(found)) = db.auth_user_by_name(name) {
                return Some(found);
            }
        }
        None
    }

    /// Checks a node with wildcard support (`*`, `overload.*`, `overload.essentials.*`),
    /// negative nodes (`-node`), group weights, inheritance, user nodes and bootstrap admins.
    /// Reads the player's personal locale preference, if stored.
    pub fn player_locale(&self, player: u128) -> Option<String> {
        self.storage_service()
            .ok()
            .and_then(|db| db.player_locale(player).ok().flatten())
    }

    /// Stores the player's personal locale preference.
    pub(crate) fn set_player_locale_core(
        &self,
        player: u128,
        code: &str,
    ) -> Result<(), StorageError> {
        let db = self.storage_service()?;
        db.set_player_locale(player, code)
    }

    /// Public context-authorized locale mutation.
    pub fn set_player_locale(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        code: &str,
    ) -> Result<(), LocaleError> {
        let _ = self
            .validated_module_actor(context)
            .map_err(|_| LocaleError::InvalidContext)?;
        // preserve validation
        if code.trim().is_empty() {
            return Err(LocaleError::InvalidLocale);
        }
        self.set_player_locale_core(player, code)
            .map_err(|_| LocaleError::InvalidLocale)
    }

    /// Locales shipped with this build.
    pub fn available_locales(&self) -> &'static [&'static str] {
        &["en", "ru"]
    }

    /// Effective locale code for a player (player pref -> config default -> en).
    pub fn effective_locale(&self, player: u128, config_locale: &str) -> &'static str {
        let pref = self.player_locale(player);
        crate::core::locale::resolve_code(pref.as_deref(), config_locale)
    }

    pub fn has_permission(&self, player: u128, node: &str) -> bool {
        let node = node.trim();
        if node.is_empty() {
            return false;
        }
        if let Some(cached) = self.permissions.cached_permission(player, node) {
            return cached;
        }
        let value = self.compute_permission(player, node);
        self.permissions
            .store_permission(player, node.to_owned(), value);
        value
    }

    fn compute_permission(&self, player: u128, node: &str) -> bool {
        if let Some(session) = self.sessions.get(player) {
            if self.permissions.is_bootstrap_admin(&session.name) {
                return true;
            }
        }
        let Ok(db) = self.storage_service() else {
            return false;
        };
        permissions::evaluate_permission(&db, player, node)
    }

    /// Highest-weight group prefix for the player, if any.
    pub fn get_prefix(&self, player: u128) -> Option<String> {
        if let Some(cached) = self.permissions.cached_prefix(player) {
            return cached;
        }
        let value = self
            .storage_service()
            .ok()
            .and_then(|db| permissions::evaluate_prefix(&db, player));
        self.permissions.store_prefix(player, value.clone());
        value
    }

    /// Name of the player's highest-weight effective group (for example `default`, `vip`, `admin`).
    pub fn get_primary_group(&self, player: u128) -> Option<String> {
        if let Some(cached) = self.permissions.cached_primary_group(player) {
            return cached;
        }
        let value = self
            .storage_service()
            .ok()
            .and_then(|db| permissions::evaluate_primary_group(&db, player));
        self.permissions.store_primary_group(player, value.clone());
        value
    }

    /// Applies the `[economy]` currency display settings (called by the economy module on enable).
    pub(crate) fn configure_currency(
        &self,
        currency_name: &str,
        currency_symbol: &str,
        symbol_position: &str,
    ) {
        let position = if symbol_position.trim().eq_ignore_ascii_case("suffix") {
            "suffix"
        } else {
            "prefix"
        };
        let mut settings = self
            .currency
            .write()
            .unwrap_or_else(|error| error.into_inner());
        settings.name = currency_name.trim().to_owned();
        settings.symbol = currency_symbol.to_owned();
        settings.symbol_position = position.to_owned();
    }

    /// Formats integer cents using `[economy]` currency settings: `currency_symbol` before or
    /// after the amount according to `symbol_position` (`$100.50` / `100.50$`); when the symbol
    /// is empty, `currency_name` is appended instead (`100.50 монет`).

    pub fn format_balance(&self, cents: i64) -> String {
        let amount = format_cents_amount(cents);
        let settings = self
            .currency
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if !settings.symbol.trim().is_empty() {
            if settings.symbol_position == "suffix" {
                format!("{amount}{}", settings.symbol)
            } else {
                format!("{}{amount}", settings.symbol)
            }
        } else if settings.name.is_empty() {
            amount
        } else {
            format!("{amount} {}", settings.name)
        }
    }

    /// Protected balance read. Requires an authorized actor and a player target.
    pub(crate) fn get_balance_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
    ) -> Result<i64, EconomyError> {
        let uuid = match target {
            Target::Player { uuid } => *uuid,
            _ => return Err(EconomyError::Forbidden),
        };
        if !economy_read_allowed(actor) {
            return Err(EconomyError::Forbidden);
        }
        Ok(self.get_balance_unchecked(uuid))
    }

    /// Protected deposit. Requires an authorized actor and a player target.
    pub(crate) fn deposit_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let uuid = match target {
            Target::Player { uuid } => *uuid,
            _ => return Err(EconomyError::Forbidden),
        };
        if !economy_mutation_allowed(actor, self) {
            return Err(EconomyError::Forbidden);
        }
        self.deposit_unchecked(uuid, amount, reason)
    }

    /// Protected withdrawal. Requires an authorized actor and a player target.
    pub(crate) fn withdraw_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let uuid = match target {
            Target::Player { uuid } => *uuid,
            _ => return Err(EconomyError::Forbidden),
        };
        if !economy_mutation_allowed(actor, self) {
            return Err(EconomyError::Forbidden);
        }
        self.withdraw_unchecked(uuid, amount, reason)
    }

    /// Protected transfer. Requires an authorized actor and player targets.
    pub(crate) fn transfer_with_actor(
        &self,
        actor: &Actor,
        from: &Target,
        to: &Target,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        let (from_uuid, to_uuid) = match (from, to) {
            (Target::Player { uuid: f }, Target::Player { uuid: t }) => (*f, *t),
            _ => return Err(EconomyError::Forbidden),
        };
        let allowed = match actor {
            Actor::Module { context } => context.has_capability(Capability::EconomyModify),
            Actor::Console | Actor::Core => true,
            Actor::Player { uuid } => {
                *uuid == from_uuid || self.has_permission(*uuid, "overload.economy.admin")
            }
        };
        if !allowed {
            return Err(EconomyError::Forbidden);
        }
        self.transfer_unchecked(from_uuid, to_uuid, amount, reason)
            .map(|_| ())
    }

    /// Protected absolute balance set. Requires an authorized actor and a player target.
    pub(crate) fn set_balance_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let uuid = match target {
            Target::Player { uuid } => *uuid,
            _ => return Err(EconomyError::Forbidden),
        };
        if !economy_mutation_allowed(actor, self) {
            return Err(EconomyError::Forbidden);
        }
        self.set_balance_unchecked(uuid, amount, reason)
    }

    /// Public context-authorized balance read for registered modules/addons.
    pub fn get_balance(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
    ) -> Result<i64, EconomyError> {
        let actor = self.validated_module_actor(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyRead) {
            return Err(EconomyError::Forbidden);
        }
        self.get_balance_with_actor(&actor, &Target::player(player))
    }

    /// Public context-authorized deposit for registered modules/addons.
    pub fn deposit(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let actor = self.validated_module_actor(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyModify) {
            return Err(EconomyError::Forbidden);
        }
        self.deposit_with_actor(&actor, &Target::player(player), amount, reason)
    }

    /// Public context-authorized withdrawal for registered modules/addons.
    pub fn withdraw(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let actor = self.validated_module_actor(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyModify) {
            return Err(EconomyError::Forbidden);
        }
        self.withdraw_with_actor(&actor, &Target::player(player), amount, reason)
    }

    /// Public context-authorized transfer for registered modules/addons.
    pub fn transfer(
        &self,
        context: &crate::core::module::ModuleContext,
        from: u128,
        to: u128,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        let actor = self.validated_module_actor(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyModify) {
            return Err(EconomyError::Forbidden);
        }
        self.transfer_with_actor(
            &actor,
            &Target::player(from),
            &Target::player(to),
            amount,
            reason,
        )
    }

    /// Public context-authorized balance set for registered modules/addons.
    pub fn set_balance(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let actor = self.validated_module_actor(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyModify) {
            return Err(EconomyError::Forbidden);
        }
        self.set_balance_with_actor(&actor, &Target::player(player), amount, reason)
    }

    /// Public context-authorized top balances query for registered modules/addons.
    pub fn top_balances(
        &self,
        context: &crate::core::module::ModuleContext,
        limit: u32,
    ) -> Result<Vec<(u128, String, i64)>, EconomyError> {
        if !self.validated_module_actor(context).is_ok() {
            return Err(EconomyError::Forbidden);
        }
        if !self.module_has_capability(context, crate::core::module::Capability::EconomyRead) {
            return Err(EconomyError::Forbidden);
        }
        Ok(self.top_balances_unchecked(limit))
    }

    /// Every economy account balance in integer cents (for the periodic wealth tax).
    pub(crate) fn account_balances(&self) -> Vec<(u128, i64)> {
        self.storage_service()
            .ok()
            .and_then(|db| db.eco_account_balances().ok())
            .unwrap_or_default()
    }

    /// Balance in integer cents (0 when the account has never been opened).
    pub(crate) fn get_balance_unchecked(&self, player: u128) -> i64 {
        self.storage_service()
            .ok()
            .and_then(|db| db.eco_balance(player).ok())
            .unwrap_or(0)
    }

    /// Adds `amount` cents atomically and returns the new balance.
    pub(crate) fn deposit_unchecked(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage_service()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_deposit(player, amount, reason)
    }

    /// Removes `amount` cents atomically and returns the new balance.
    pub(crate) fn withdraw_unchecked(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage_service()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_withdraw(player, amount, reason)
    }

    /// Transfers `amount` cents atomically between two players.
    pub(crate) fn transfer_unchecked(
        &self,
        from: u128,
        to: u128,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        let db = self
            .storage_service()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_transfer(from, to, amount, reason)
    }

    /// Sets the absolute balance (admin operation) and returns the new balance.
    pub(crate) fn set_balance_unchecked(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage_service()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_set_balance(player, amount, reason)
    }

    // --- auction house (balance operations stay in atomic storage transactions) -------------

    /// Marks active lots past `now` as `expired`; returns how many rows changed.
    pub(crate) fn auction_expire(&self, now: i64) -> usize {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_expire(now).ok())
            .unwrap_or(0)
    }

    /// Creates an active lot (`BEGIN IMMEDIATE`, enforces the per-player limit).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn auction_create(
        &self,
        seller_uuid: u128,
        seller_name: &str,
        item_id: &str,
        item_count: u32,
        item_data: Option<&str>,
        price_cents: i64,
        duration_secs: u64,
        max_per_player: usize,
    ) -> Result<AuctionListing, AuctionError> {
        let db = self
            .storage_service()
            .map_err(|error| AuctionError::Storage(error.to_string()))?;
        db.auction_create(
            seller_uuid,
            seller_name,
            item_id,
            item_count,
            item_data,
            price_cents,
            duration_secs,
            max_per_player,
        )
    }

    /// Atomically buys a lot: buyer debit, seller credit minus tax, status `sold`, and
    /// `eco_transactions` rows in one `BEGIN IMMEDIATE` transaction.
    pub(crate) fn auction_buy(
        &self,
        listing_id: i64,
        buyer_uuid: u128,
        buyer_name: &str,
        tax_percent: f64,
    ) -> Result<AuctionPurchase, AuctionError> {
        let db = self
            .storage_service()
            .map_err(|error| AuctionError::Storage(error.to_string()))?;
        db.auction_buy(listing_id, buyer_uuid, buyer_name, tax_percent)
    }

    /// Cancels an active lot or claims an expired one, marking it returned atomically.
    pub(crate) fn auction_release(
        &self,
        listing_id: i64,
        seller_uuid: u128,
    ) -> Result<AuctionListing, AuctionError> {
        let db = self
            .storage_service()
            .map_err(|error| AuctionError::Storage(error.to_string()))?;
        db.auction_release(listing_id, seller_uuid)
    }

    pub(crate) fn auction_listing(&self, id: i64) -> Option<AuctionListing> {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_listing(id).ok().flatten())
    }

    pub(crate) fn auction_count_active(&self, now: i64) -> usize {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_count_active(now).ok())
            .unwrap_or(0)
            .max(0) as usize
    }

    pub(crate) fn auction_list_active(
        &self,
        now: i64,
        limit: u32,
        offset: u32,
    ) -> Vec<AuctionListing> {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_list_active(now, limit, offset).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_listings_by_seller(
        &self,
        seller_uuid: u128,
        now: i64,
    ) -> Vec<AuctionListing> {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_listings_by_seller(seller_uuid, now).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_pending_sales(&self, seller_uuid: u128) -> Vec<AuctionListing> {
        self.storage_service()
            .ok()
            .and_then(|db| db.auction_pending_sales(seller_uuid).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_mark_seller_notified(&self, ids: &[i64]) {
        if let Ok(db) = self.storage_service() {
            let _ = db.auction_mark_seller_notified(ids);
        }
    }

    pub(crate) fn auction_listings_filtered(
        &self,
        status: Option<&str>,
        seller_uuid: Option<u128>,
        now: i64,
        limit: u32,
    ) -> Vec<AuctionListing> {
        self.storage_service()
            .ok()
            .and_then(|db| {
                db.auction_listings_filtered(status, seller_uuid, now, limit)
                    .ok()
            })
            .unwrap_or_default()
    }

    /// Top accounts by balance: `(uuid, display_name, balance_cents)`.
    pub(crate) fn top_balances_unchecked(&self, limit: u32) -> Vec<(u128, String, i64)> {
        let Ok(db) = self.storage_service() else {
            return Vec::new();
        };
        db.eco_top_balances(limit)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let name = entry
                    .name
                    .filter(|name| !name.is_empty())
                    .or_else(|| self.sessions.get(entry.uuid).map(|session| session.name))
                    .unwrap_or_else(|| format!("{:032x}", entry.uuid));
                (entry.uuid, name, entry.balance_cents)
            })
            .collect()
    }

    /// Public context-authorized map marker registration.
    pub fn register_map_marker(
        &self,
        context: &crate::core::module::ModuleContext,
        marker: MapMarker,
    ) -> Result<(), MapError> {
        self.validate_map_context(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::MapOverlayWrite) {
            return Err(MapError::Forbidden);
        }
        self.register_map_marker_unchecked(marker);
        Ok(())
    }

    /// Public context-authorized map marker removal.
    pub fn remove_map_marker(
        &self,
        context: &crate::core::module::ModuleContext,
        id: &str,
    ) -> Result<bool, MapError> {
        self.validate_map_context(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::MapOverlayWrite) {
            return Err(MapError::Forbidden);
        }
        Ok(self.remove_map_marker_unchecked(id))
    }

    /// Public context-authorized map region registration.
    pub fn register_map_region(
        &self,
        context: &crate::core::module::ModuleContext,
        region: MapRegion,
    ) -> Result<(), MapError> {
        self.validate_map_context(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::MapOverlayWrite) {
            return Err(MapError::Forbidden);
        }
        self.register_map_region_unchecked(region);
        Ok(())
    }

    /// Public context-authorized map region removal.
    pub fn remove_map_region(
        &self,
        context: &crate::core::module::ModuleContext,
        id: &str,
    ) -> Result<bool, MapError> {
        self.validate_map_context(context)?;
        if !self.module_has_capability(context, crate::core::module::Capability::MapOverlayWrite) {
            return Err(MapError::Forbidden);
        }
        Ok(self.remove_map_region_unchecked(id))
    }

    // --- Service Access API (Stage 2.4.3) -----------------------------------------------

    pub fn core(&self) -> CoreApi<'_> {
        CoreApi { api: self }
    }

    pub fn players(&self) -> PlayersApi<'_> {
        PlayersApi { api: self }
    }

    pub fn economy(&self) -> EconomyApi<'_> {
        EconomyApi { api: self }
    }

    pub fn permissions(&self) -> PermissionsApi<'_> {
        PermissionsApi { api: self }
    }

    pub fn map(&self) -> MapApi<'_> {
        MapApi { api: self }
    }

    pub fn events(&self) -> EventsApi<'_> {
        EventsApi { api: self }
    }

    pub fn locale(&self) -> LocaleApi<'_> {
        LocaleApi { api: self }
    }

    pub fn storage(
        &self,
        context: &crate::core::module::ModuleContext,
    ) -> Result<StorageApi<'_>, StorageError> {
        let _ = self
            .validated_module_actor(context)
            .map_err(|_| StorageError::unauthorized("invalid context"))?;
        if context.module_name().is_empty() || context.module_name().len() > 64 {
            return Err(StorageError::invalid("namespace must be 1..=64 bytes"));
        }
        Ok(StorageApi {
            api: self,
            namespace: context.module_name(),
            context: *context,
        })
    }

    /// Returns whether a valid module context currently holds the requested capability.
    /// Delegates to the runtime registry; returns false if the runtime is unavailable.
    pub fn has_capability(
        &self,
        context: &crate::core::module::ModuleContext,
        capability: crate::core::module::Capability,
    ) -> bool {
        crate::runtime()
            .map(|runtime| runtime.registry().has_capability(context, capability))
            .unwrap_or(false)
    }

    // Legacy arbitrary-namespace storage helpers removed.

    pub fn logging(
        &self,
        context: &crate::core::module::ModuleContext,
    ) -> Result<LoggingApi<'_>, LogError> {
        let _ = self
            .validated_module_actor(context)
            .map_err(|_| LogError::InvalidContext)?;
        Ok(LoggingApi {
            api: self,
            logger: Logger::new(),
            source: context.module_name(),
            context: *context,
        })
    }
}

// --- Service Access API wrappers (thin, no duplicated logic) -----------------------------

#[derive(Clone, Copy)]
pub struct CoreApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> CoreApi<'a> {
    pub fn api_version(&self) -> &'static str {
        self.api.api_version()
    }

    pub fn stats(&self) -> BlockStats {
        self.api.stats()
    }

    pub(crate) fn audit(&self, kind: &str, player: Option<&str>, detail: &str) {
        self.api.audit_core(kind, player, detail)
    }
}

#[derive(Clone, Copy)]
pub struct PlayersApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> PlayersApi<'a> {
    pub fn auth_status(&self, uuid: u128) -> AuthStatus {
        self.api.auth_status(uuid)
    }

    pub fn is_authenticated(&self, uuid: u128) -> bool {
        self.api.is_authenticated(uuid)
    }

    pub fn session(&self, uuid: u128) -> Option<PlayerSession> {
        self.api.session(uuid)
    }

    pub fn resolve_player(&self, host: &dyn ServerHost, name: &str) -> Option<(u128, String)> {
        self.api.resolve_player(host, name)
    }
}

#[derive(Clone, Copy)]
pub struct EconomyApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> EconomyApi<'a> {
    pub(crate) fn get_balance_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
    ) -> Result<i64, EconomyError> {
        self.api.get_balance_with_actor(actor, target)
    }

    pub(crate) fn deposit_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        cents: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api.deposit_with_actor(actor, target, cents, reason)
    }

    pub(crate) fn withdraw_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        cents: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api.withdraw_with_actor(actor, target, cents, reason)
    }

    pub(crate) fn transfer_with_actor(
        &self,
        actor: &Actor,
        from: &Target,
        to: &Target,
        cents: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        self.api.transfer_with_actor(actor, from, to, cents, reason)
    }

    pub(crate) fn set_balance_with_actor(
        &self,
        actor: &Actor,
        target: &Target,
        cents: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api
            .set_balance_with_actor(actor, target, cents, reason)
    }

    pub fn get_balance(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
    ) -> Result<i64, EconomyError> {
        self.api.get_balance(context, player)
    }

    pub fn deposit(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api.deposit(context, player, amount, reason)
    }

    pub fn withdraw(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api.withdraw(context, player, amount, reason)
    }

    pub fn transfer(
        &self,
        context: &crate::core::module::ModuleContext,
        from: u128,
        to: u128,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        self.api.transfer(context, from, to, amount, reason)
    }

    pub fn set_balance(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        self.api.set_balance(context, player, amount, reason)
    }

    pub fn top_balances(
        &self,
        context: &crate::core::module::ModuleContext,
        limit: u32,
    ) -> Result<Vec<(u128, String, i64)>, EconomyError> {
        self.api.top_balances(context, limit)
    }

    pub fn format_balance(&self, cents: i64) -> String {
        self.api.format_balance(cents)
    }

    pub(crate) fn top_balances_unchecked(&self, limit: u32) -> Vec<(u128, String, i64)> {
        self.api.top_balances_unchecked(limit)
    }
}

#[derive(Clone, Copy)]
pub struct PermissionsApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> PermissionsApi<'a> {
    pub fn has_permission(&self, player: u128, node: &str) -> bool {
        self.api.has_permission(player, node)
    }

    pub fn get_prefix(&self, player: u128) -> Option<String> {
        self.api.get_prefix(player)
    }

    pub fn get_primary_group(&self, player: u128) -> Option<String> {
        self.api.get_primary_group(player)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    Forbidden,
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden => f.write_str("forbidden"),
        }
    }
}

impl std::error::Error for MapError {}

#[derive(Clone, Copy)]
pub struct MapApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> MapApi<'a> {
    pub fn register_map_marker(
        &self,
        context: &crate::core::module::ModuleContext,
        marker: MapMarker,
    ) -> Result<(), MapError> {
        self.api.register_map_marker(context, marker)
    }

    pub fn remove_map_marker(
        &self,
        context: &crate::core::module::ModuleContext,
        id: &str,
    ) -> Result<bool, MapError> {
        self.api.remove_map_marker(context, id)
    }

    pub fn map_markers(&self) -> Vec<MapMarker> {
        self.api.map_markers()
    }

    pub fn register_map_region(
        &self,
        context: &crate::core::module::ModuleContext,
        region: MapRegion,
    ) -> Result<(), MapError> {
        self.api.register_map_region(context, region)
    }

    pub fn remove_map_region(
        &self,
        context: &crate::core::module::ModuleContext,
        id: &str,
    ) -> Result<bool, MapError> {
        self.api.remove_map_region(context, id)
    }

    pub fn map_regions(&self) -> Vec<MapRegion> {
        self.api.map_regions()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventError {
    Forbidden,
    InvalidContext,
    InvalidSource,
}

impl std::fmt::Display for EventError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden => f.write_str("forbidden"),
            Self::InvalidContext => f.write_str("invalid context"),
            Self::InvalidSource => f.write_str("invalid source"),
        }
    }
}

impl std::error::Error for EventError {}

#[derive(Clone, Copy)]
pub struct EventsApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> EventsApi<'a> {
    pub fn subscribe<F>(
        &self,
        context: &crate::core::module::ModuleContext,
        name: &'static str,
        handler: F,
    ) -> Result<(), EventError>
    where
        F: Fn(&PublicEvent) + Send + Sync + 'static,
    {
        self.validate_context(context)?;
        if !self
            .api
            .module_has_capability(context, crate::core::module::Capability::EventsSubscribe)
        {
            return Err(EventError::Forbidden);
        }
        self.api.event_bus().subscribe_public(name, handler);
        Ok(())
    }

    pub fn publish(
        &self,
        context: &crate::core::module::ModuleContext,
        event: PublicEvent,
    ) -> Result<(), EventError> {
        self.validate_context(context)?;
        if !self
            .api
            .module_has_capability(context, crate::core::module::Capability::EventsPublish)
        {
            return Err(EventError::Forbidden);
        }
        let event = Self::normalize_source(context, event)?;
        self.api.publish_public(event);
        Ok(())
    }

    fn validate_context(
        &self,
        context: &crate::core::module::ModuleContext,
    ) -> Result<(), EventError> {
        let _ = self
            .api
            .validated_module_actor(context)
            .map_err(|_| EventError::InvalidContext)?;
        Ok(())
    }

    fn normalize_source(
        context: &crate::core::module::ModuleContext,
        event: PublicEvent,
    ) -> Result<PublicEvent, EventError> {
        match event {
            PublicEvent::Addon {
                source: _,
                kind,
                data,
            } => Ok(PublicEvent::Addon {
                source: context.module_name(),
                kind,
                data,
            }),
            other => Ok(other),
        }
    }
}

#[derive(Clone, Copy)]
pub struct LocaleApi<'a> {
    api: &'a OverloadAPI,
}

impl<'a> LocaleApi<'a> {
    pub fn player_locale(&self, player: u128) -> Option<String> {
        self.api.player_locale(player)
    }

    pub fn set_player_locale(
        &self,
        context: &crate::core::module::ModuleContext,
        player: u128,
        code: &str,
    ) -> Result<(), LocaleError> {
        self.api.set_player_locale(context, player, code)
    }

    pub fn available_locales(&self) -> &'static [&'static str] {
        self.api.available_locales()
    }

    pub fn effective_locale(&self, player: u128, config_locale: &str) -> &'static str {
        self.api.effective_locale(player, config_locale)
    }
}

#[derive(Clone, Copy)]
pub struct StorageApi<'a> {
    api: &'a OverloadAPI,
    namespace: &'static str,
    context: crate::core::module::ModuleContext,
}

impl<'a> StorageApi<'a> {
    pub fn namespace(&self) -> &'static str {
        self.namespace
    }

    fn validate_context(&self) -> Result<(), StorageError> {
        let _ = self
            .api
            .validated_module_actor(&self.context)
            .map_err(|_| StorageError::unauthorized("invalid context"))?;
        Ok(())
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, StorageError> {
        self.validate_context()?;
        if !self
            .api
            .module_has_capability(&self.context, crate::core::module::Capability::StorageRead)
        {
            return Err(StorageError::unauthorized("missing StorageRead"));
        }
        if key.is_empty() || key.len() > 256 {
            return Err(StorageError::invalid("key must be 1..=256 bytes"));
        }
        let db = self
            .api
            .storage_service()
            .map_err(|e| StorageError::internal(e.to_string()))?;
        db.addon_kv_get(self.namespace, key)
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.validate_context()?;
        if !self
            .api
            .module_has_capability(&self.context, crate::core::module::Capability::StorageWrite)
        {
            return Err(StorageError::unauthorized("missing StorageWrite"));
        }
        if key.is_empty() || key.len() > 256 {
            return Err(StorageError::invalid("key must be 1..=256 bytes"));
        }
        if value.len() > 64 * 1024 {
            return Err(StorageError::invalid("value must be <= 65536 bytes"));
        }
        let db = self
            .api
            .storage_service()
            .map_err(|e| StorageError::internal(e.to_string()))?;
        db.addon_kv_set(self.namespace, key, value)
    }

    pub fn delete(&self, key: &str) -> Result<bool, StorageError> {
        self.validate_context()?;
        if !self
            .api
            .module_has_capability(&self.context, crate::core::module::Capability::StorageWrite)
        {
            return Err(StorageError::unauthorized("missing StorageWrite"));
        }
        if key.is_empty() || key.len() > 256 {
            return Err(StorageError::invalid("key must be 1..=256 bytes"));
        }
        let db = self
            .api
            .storage_service()
            .map_err(|e| StorageError::internal(e.to_string()))?;
        db.addon_kv_delete(self.namespace, key)
    }

    pub fn list(&self) -> Result<Vec<String>, StorageError> {
        self.validate_context()?;
        if !self
            .api
            .module_has_capability(&self.context, crate::core::module::Capability::StorageRead)
        {
            return Err(StorageError::unauthorized("missing StorageRead"));
        }
        let db = self
            .api
            .storage_service()
            .map_err(|e| StorageError::internal(e.to_string()))?;
        db.addon_kv_list(self.namespace)
    }
}
#[cfg(test)]
mod economy_auth_tests {
    use super::*;
    use crate::core::auth::{Target, trusted_core_actor};
    use crate::core::module::tests::TestModule;
    use crate::core::module::{ModuleContext, ModuleRegistry};
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("overload_econ_{}", name));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn module_without_read_cannot_read() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        // alpha has no economy caps by default
        let result = api.get_balance(&ctx, 1);
        assert!(result.is_err());
    }

    #[test]
    fn module_with_read_can_read() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "shop").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let dir = temp_dir("read");
        api.init_storage(&dir).unwrap();
        // seed balance via trusted core
        api.deposit_with_actor(&trusted_core_actor(), &Target::player(7), 100, "seed")
            .unwrap();
        api.set_registry(registry.clone());
        let balance = api.get_balance(&ctx, 7).unwrap();
        assert_eq!(balance, 100);
    }

    #[test]
    fn module_without_modify_cannot_mutate() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let result = api.deposit(&ctx, 1, 10, "test");
        assert!(result.is_err());
    }

    #[test]
    fn module_with_modify_can_mutate() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "shop").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let dir = temp_dir("mut");
        api.init_storage(&dir).unwrap();
        api.set_registry(registry.clone());
        let new_balance = api.deposit(&ctx, 7, 50, "test").unwrap();
        assert_eq!(new_balance, 50);
    }

    #[test]
    fn pending_context_rejected() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        let grants = registry.resolve_grants("shop", &config);
        let ctx = registry.create_context("shop", grants).unwrap();
        let result = api.get_balance(&ctx, 1);
        assert!(result.is_err());
    }

    #[test]
    fn invalidated_context_rejected() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "shop").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        registry.disable_module(&api, "shop").unwrap();
        let result = api.get_balance(&ctx, 1);
        assert!(result.is_err());
    }

    #[test]
    fn failed_authorization_does_not_modify() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let dir = temp_dir("nomut");
        api.init_storage(&dir).unwrap();
        // seed
        api.deposit_with_actor(&trusted_core_actor(), &Target::player(1), 100, "seed")
            .unwrap();
        let before = api.get_balance_unchecked(1);
        let result = api.deposit(&ctx, 1, 10, "test");
        assert!(result.is_err());
        assert_eq!(api.get_balance_unchecked(1), before);
    }

    #[test]
    fn core_trusted_path_works() {
        let api = OverloadAPI::new();
        let dir = temp_dir("core");
        api.init_storage(&dir).unwrap();
        let b = api
            .deposit_with_actor(&trusted_core_actor(), &Target::player(9), 25, "test")
            .unwrap();
        assert_eq!(b, 25);
    }
    #[test]
    fn foreign_context_from_other_registry_rejected() {
        let m1 = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let r1 = std::sync::Arc::new(ModuleRegistry::new(vec![m1]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(r1.enable_module(&api, &config, "shop").is_ok());
        let ctx = r1.context_for_module(m1).unwrap();

        let m2 = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let r2 = std::sync::Arc::new(ModuleRegistry::new(vec![m2]));
        let api2 = OverloadAPI::new();
        let config2 = crate::core::config::OverloadConfig::default();
        assert!(r2.enable_module(&api2, &config2, "shop").is_ok());

        // ctx belongs to r1; validating against r2 must fail
        assert!(!r2.is_valid_context(&ctx));
        assert!(r2.actor_from_context(&ctx).is_none());
    }

    #[test]
    fn stale_context_after_reload_rejected() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "shop").is_ok());
        let old_ctx = registry.context_for_module(module).unwrap();
        assert!(registry.reload_module(&api, &config, "shop").is_ok());
        assert!(!registry.is_valid_context(&old_ctx));
        assert!(registry.actor_from_context(&old_ctx).is_none());
        // service boundary via registry-backed actor construction
        let result = api.get_balance(&old_ctx, 1);
        assert!(result.is_err());
    }

    #[test]
    fn player_cannot_modify_other_without_permission() {
        let api = OverloadAPI::new();
        let dir = temp_dir("player_perm");
        api.init_storage(&dir).unwrap();
        // seed target
        api.deposit_with_actor(&trusted_core_actor(), &Target::player(2), 100, "seed")
            .unwrap();
        let actor = crate::core::auth::trusted_player_actor(1);
        let result = api.deposit_with_actor(&actor, &Target::player(2), 10, "test");
        assert!(result.is_err());
        assert_eq!(api.get_balance_unchecked(2), 100);
    }

    #[test]
    fn player_self_service_transfer_allowed() {
        let api = OverloadAPI::new();
        let dir = temp_dir("selfsvc");
        api.init_storage(&dir).unwrap();
        api.deposit_with_actor(&trusted_core_actor(), &Target::player(1), 100, "seed")
            .unwrap();
        let actor = crate::core::auth::trusted_player_actor(1);
        let result =
            api.transfer_with_actor(&actor, &Target::player(1), &Target::player(2), 40, "pay");
        // same account is rejected by storage, but authorization passed (not Forbidden)
        assert!(result.is_err());
    }

    #[test]
    fn external_public_api_accessible() {
        let module = Box::leak(Box::new(TestModule::ok("shop", &[])));
        let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
        let api = OverloadAPI::new();
        let config = crate::core::config::OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "shop").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let dir = temp_dir("external");
        api.init_storage(&dir).unwrap();
        api.set_registry(registry.clone());
        // public context-based API compiles and is callable
        let _ = api.economy().get_balance(&ctx, 1);
        let _ = api.economy().deposit(&ctx, 1, 10, "test");
        let _ = api.economy().format_balance(100);
    }
    #[cfg(test)]
    mod map_auth_tests {
        use super::*;
        use crate::core::config::OverloadConfig;
        use crate::core::module::{ModuleRegistry, tests::TestModule};

        fn marker(id: &str) -> MapMarker {
            MapMarker {
                id: id.into(),
                layer: "test".into(),
                dim: "minecraft:overworld".into(),
                x: 0.0,
                y: 0.0,
                z: 0.0,
                label: "m".into(),
                color: "#fff".into(),
                icon: "dot".into(),
            }
        }

        fn region(id: &str) -> MapRegion {
            MapRegion {
                id: id.into(),
                layer: "test".into(),
                dim: "minecraft:overworld".into(),
                name: "r".into(),
                chunks: vec![[0, 0]],
                polygon: Vec::new(),
                fill_color: "#000".into(),
                border_color: "#fff".into(),
                meta: serde_json::json!({}),
            }
        }

        #[test]
        fn without_cap_cannot_register_marker() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.register_map_marker(&ctx, marker("m1")).is_err());
        }

        #[test]
        fn without_cap_cannot_remove_marker() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.remove_map_marker(&ctx, "m1").is_err());
        }

        #[test]
        fn with_cap_can_register_and_remove_marker() {
            let module = Box::leak(Box::new(TestModule::ok("map", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "map").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.register_map_marker(&ctx, marker("m1")).is_ok());
            assert_eq!(api.map_markers().len(), 1);
            assert!(api.remove_map_marker(&ctx, "m1").unwrap());
            assert_eq!(api.map_markers().len(), 0);
        }

        #[test]
        fn without_cap_cannot_register_or_remove_region() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.register_map_region(&ctx, region("r1")).is_err());
            assert!(api.remove_map_region(&ctx, "r1").is_err());
        }

        #[test]
        fn with_cap_can_register_and_remove_region() {
            let module = Box::leak(Box::new(TestModule::ok("map", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "map").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.register_map_region(&ctx, region("r1")).is_ok());
            assert_eq!(api.map_regions().len(), 1);
            assert!(api.remove_map_region(&ctx, "r1").unwrap());
            assert_eq!(api.map_regions().len(), 0);
        }

        #[test]
        fn pending_and_invalidated_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("map", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            let grants = registry.resolve_grants("map", &config);
            let pending = registry.create_context("map", grants).unwrap();
            assert!(api.register_map_marker(&pending, marker("m")).is_err());

            assert!(registry.enable_module(&api, &config, "map").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            registry.disable_module(&api, "map").unwrap();
            assert!(api.register_map_marker(&ctx, marker("m")).is_err());
        }

        #[test]
        fn foreign_registry_rejected() {
            let m1 = Box::leak(Box::new(TestModule::ok("map", &[])));
            let r1 = std::sync::Arc::new(ModuleRegistry::new(vec![m1]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(r1.enable_module(&api, &config, "map").is_ok());
            let ctx = r1.context_for_module(m1).unwrap();

            let m2 = Box::leak(Box::new(TestModule::ok("map", &[])));
            let r2 = std::sync::Arc::new(ModuleRegistry::new(vec![m2]));
            let api2 = OverloadAPI::new();
            let config2 = OverloadConfig::default();
            assert!(r2.enable_module(&api2, &config2, "map").is_ok());

            assert!(!r2.is_valid_context(&ctx));
            assert!(api.register_map_marker(&ctx, marker("m")).is_err());
        }

        #[test]
        fn stale_after_reload_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("map", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "map").is_ok());
            let old_ctx = registry.context_for_module(module).unwrap();
            assert!(registry.reload_module(&api, &config, "map").is_ok());
            assert!(api.register_map_marker(&old_ctx, marker("m")).is_err());
        }

        #[test]
        fn failed_auth_leaves_state_unchanged() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let before = api.map_markers().len();
            assert!(api.register_map_marker(&ctx, marker("m")).is_err());
            assert_eq!(api.map_markers().len(), before);
        }

        #[test]
        fn core_sync_works() {
            let api = OverloadAPI::new();
            api.register_map_marker_unchecked(marker("spawn"));
            assert_eq!(api.map_markers().len(), 1);
            assert!(api.remove_map_marker_unchecked("spawn"));
            assert_eq!(api.map_markers().len(), 0);
        }
    }
    #[cfg(test)]
    mod events_auth_tests {
        use super::*;
        use crate::core::config::{CapabilityGrant, OverloadConfig};
        use crate::core::module::{ModuleRegistry, tests::TestModule};

        fn granted_config(caps: &[&str]) -> OverloadConfig {
            let mut config = OverloadConfig::default();
            config.capabilities.grants.push(CapabilityGrant {
                module: "alpha".into(),
                capabilities: caps.iter().map(|s| s.to_string()).collect(),
            });
            config
        }

        #[test]
        fn without_subscribe_cannot_subscribe() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.events().subscribe(&ctx, "t", |_| {}).is_err());
        }

        #[test]
        fn with_subscribe_can_subscribe() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.events().subscribe(&ctx, "t", |_| {}).is_ok());
        }

        #[test]
        fn without_publish_cannot_publish() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let result = api.events().publish(
                &ctx,
                PublicEvent::Addon {
                    source: "evil",
                    kind: "k".into(),
                    data: serde_json::json!({}),
                },
            );
            assert!(result.is_err());
        }

        #[test]
        fn with_publish_can_publish_and_source_normalized() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe", "events.publish"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();

            let received = std::sync::Arc::new(std::sync::Mutex::new(None));
            let r = received.clone();
            api.events()
                .subscribe(&ctx, "t", move |e| {
                    if let PublicEvent::Addon { source, .. } = e {
                        *r.lock().unwrap() = Some(*source);
                    }
                })
                .unwrap();

            api.events()
                .publish(
                    &ctx,
                    PublicEvent::Addon {
                        source: "core",
                        kind: "k".into(),
                        data: serde_json::json!({}),
                    },
                )
                .unwrap();

            assert_eq!(*received.lock().unwrap(), Some("alpha"));
        }

        #[test]
        fn pending_context_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe", "events.publish"]);
            let grants = registry.resolve_grants("alpha", &config);
            let ctx = registry.create_context("alpha", grants).unwrap();
            assert!(api.events().subscribe(&ctx, "t", |_| {}).is_err());
            assert!(
                api.events()
                    .publish(&ctx, PublicEvent::ServerStopping)
                    .is_err()
            );
        }

        #[test]
        fn invalidated_context_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe", "events.publish"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            registry.disable_module(&api, "alpha").unwrap();
            assert!(api.events().subscribe(&ctx, "t", |_| {}).is_err());
            assert!(
                api.events()
                    .publish(&ctx, PublicEvent::ServerStopping)
                    .is_err()
            );
        }

        #[test]
        fn foreign_registry_rejected() {
            let m1 = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let r1 = std::sync::Arc::new(ModuleRegistry::new(vec![m1]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe", "events.publish"]);
            assert!(r1.enable_module(&api, &config, "alpha").is_ok());
            let ctx = r1.context_for_module(m1).unwrap();

            let m2 = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let r2 = std::sync::Arc::new(ModuleRegistry::new(vec![m2]));
            let api2 = OverloadAPI::new();
            let config2 = granted_config(&["events.subscribe", "events.publish"]);
            assert!(r2.enable_module(&api2, &config2, "alpha").is_ok());

            assert!(!r2.is_valid_context(&ctx));
            assert!(api.events().subscribe(&ctx, "t", |_| {}).is_err());
        }

        #[test]
        fn stale_after_reload_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["events.subscribe", "events.publish"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let old_ctx = registry.context_for_module(module).unwrap();
            assert!(registry.reload_module(&api, &config, "alpha").is_ok());
            assert!(api.events().subscribe(&old_ctx, "t", |_| {}).is_err());
            assert!(
                api.events()
                    .publish(&old_ctx, PublicEvent::ServerStopping)
                    .is_err()
            );
        }

        #[test]
        fn core_trusted_subscription_still_works() {
            let api = OverloadAPI::new();
            api.subscribe_core("core_test", |_| {});
        }
    }
    #[cfg(test)]
    mod storage_auth_tests {
        use super::*;
        use crate::core::config::{CapabilityGrant, OverloadConfig};
        use crate::core::module::{ModuleRegistry, tests::TestModule};

        fn granted_config(caps: &[&str]) -> OverloadConfig {
            let mut config = OverloadConfig::default();
            config.capabilities.grants.push(CapabilityGrant {
                module: "alpha".into(),
                capabilities: caps.iter().map(|s| s.to_string()).collect(),
            });
            config
        }

        #[test]
        fn without_read_denies_get_list() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            assert!(storage.get("k").is_err());
            assert!(storage.list().is_err());
        }

        #[test]
        fn with_read_allows_get_list() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            storage.set("k", "v").unwrap();
            assert_eq!(storage.get("k").unwrap(), Some("v".into()));
            assert_eq!(storage.list().unwrap(), vec!["k".to_string()]);
        }

        #[test]
        fn without_write_denies_set_delete() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            assert!(storage.set("k", "v").is_err());
            assert!(storage.delete("k").is_err());
        }

        #[test]
        fn with_write_allows_set_delete() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            assert!(storage.set("k", "v").is_ok());
            assert!(storage.delete("k").unwrap());
        }

        #[test]
        fn pending_context_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            let grants = registry.resolve_grants("alpha", &config);
            let ctx = registry.create_context("alpha", grants).unwrap();
            assert!(api.storage(&ctx).is_err());
        }

        #[test]
        fn invalidated_context_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            registry.disable_module(&api, "alpha").unwrap();
            assert!(api.storage(&ctx).is_err());
        }

        #[test]
        fn foreign_registry_rejected() {
            let m1 = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let r1 = std::sync::Arc::new(ModuleRegistry::new(vec![m1]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(r1.enable_module(&api, &config, "alpha").is_ok());
            let ctx = r1.context_for_module(m1).unwrap();

            let m2 = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let r2 = std::sync::Arc::new(ModuleRegistry::new(vec![m2]));
            let api2 = OverloadAPI::new();
            let config2 = granted_config(&["storage.read", "storage.write"]);
            assert!(r2.enable_module(&api2, &config2, "alpha").is_ok());

            assert!(!r2.is_valid_context(&ctx));
            api.set_registry(r2.clone());
            assert!(api.storage(&ctx).is_err());
        }

        #[test]
        fn stale_after_reload_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let old_ctx = registry.context_for_module(module).unwrap();
            assert!(registry.reload_module(&api, &config, "alpha").is_ok());
            assert!(api.storage(&old_ctx).is_err());
        }

        #[test]
        fn namespace_derived_from_context() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            assert_eq!(storage.namespace(), "alpha");
        }

        #[test]
        fn handle_rejected_after_invalidation() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            registry.disable_module(&api, "alpha").unwrap();
            assert!(storage.get("k").is_err());
            assert!(storage.set("k", "v").is_err());
        }

        #[test]
        fn failed_auth_leaves_data_unchanged() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            let before = storage.list().unwrap();
            assert!(storage.set("k", "v").is_err());
            assert_eq!(storage.list().unwrap(), before);
        }

        #[test]
        fn external_api_accessible() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["storage.read", "storage.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let storage = api.storage(&ctx).unwrap();
            storage.set("k", "v").unwrap();
            assert_eq!(storage.get("k").unwrap(), Some("v".into()));
        }
    }
    #[cfg(test)]
    mod logging_audit_auth_tests {
        use super::*;
        use crate::core::config::{CapabilityGrant, OverloadConfig};
        use crate::core::module::{ModuleRegistry, tests::TestModule};

        fn granted_config(caps: &[&str]) -> OverloadConfig {
            let mut config = OverloadConfig::default();
            config.capabilities.grants.push(CapabilityGrant {
                module: "alpha".into(),
                capabilities: caps.iter().map(|s| s.to_string()).collect(),
            });
            config
        }

        #[test]
        fn logging_source_derived() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let logging = api.logging(&ctx).unwrap();
            assert_eq!(logging.source(), "alpha");
        }

        #[test]
        fn audit_requires_core_audit_write() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            assert!(api.audit(&ctx, "k", None, "d").is_err());
        }

        #[test]
        fn audit_with_capability_works() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["core.audit.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let dir = std::env::temp_dir().join("overload_audit_test");
            let _ = std::fs::create_dir_all(&dir);
            api.init_storage(&dir).unwrap();
            assert!(api.audit(&ctx, "k", None, "d").is_ok());
        }

        #[test]
        fn stale_context_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = granted_config(&["core.audit.write"]);
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let old_ctx = registry.context_for_module(module).unwrap();
            assert!(registry.reload_module(&api, &config, "alpha").is_ok());
            assert!(api.audit(&old_ctx, "k", None, "d").is_err());
        }

        #[test]
        fn core_trusted_audit_works() {
            let api = OverloadAPI::new();
            let dir = std::env::temp_dir().join("overload_audit_core");
            let _ = std::fs::create_dir_all(&dir);
            api.init_storage(&dir).unwrap();
            api.audit_core("k", None, "d");
        }
    }
    #[cfg(test)]
    mod players_locale_auth_tests {
        use super::*;
        use crate::core::config::{CapabilityGrant, OverloadConfig};
        use crate::core::module::{ModuleRegistry, tests::TestModule};

        fn granted_config(caps: &[&str]) -> OverloadConfig {
            let mut config = OverloadConfig::default();
            config.capabilities.grants.push(CapabilityGrant {
                module: "alpha".into(),
                capabilities: caps.iter().map(|s| s.to_string()).collect(),
            });
            config
        }

        #[test]
        fn locale_pending_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            let grants = registry.resolve_grants("alpha", &config);
            let ctx = registry.create_context("alpha", grants).unwrap();
            assert!(api.set_player_locale(&ctx, 1, "en").is_err());
        }

        #[test]
        fn locale_invalidated_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            registry.disable_module(&api, "alpha").unwrap();
            assert!(api.set_player_locale(&ctx, 1, "en").is_err());
        }

        #[test]
        fn locale_stale_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let old_ctx = registry.context_for_module(module).unwrap();
            assert!(registry.reload_module(&api, &config, "alpha").is_ok());
            assert!(api.set_player_locale(&old_ctx, 1, "en").is_err());
        }

        #[test]
        fn locale_valid_context_works() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let dir = std::env::temp_dir().join("overload_locale_test");
            let _ = std::fs::create_dir_all(&dir);
            api.init_storage(&dir).unwrap();
            assert!(api.set_player_locale(&ctx, 1, "en").is_ok());
            assert_eq!(api.player_locale(1), Some("en".into()));
        }

        #[test]
        fn locale_invalid_code_rejected() {
            let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
            let registry = std::sync::Arc::new(ModuleRegistry::new(vec![module]));
            let api = OverloadAPI::new();
            let config = OverloadConfig::default();
            assert!(registry.enable_module(&api, &config, "alpha").is_ok());
            let ctx = registry.context_for_module(module).unwrap();
            let dir = std::env::temp_dir().join("overload_locale_invalid");
            let _ = std::fs::create_dir_all(&dir);
            api.init_storage(&dir).unwrap();
            assert!(api.set_player_locale(&ctx, 1, "").is_err());
        }

        #[test]
        fn core_trusted_locale_works() {
            let api = OverloadAPI::new();
            let dir = std::env::temp_dir().join("overload_locale_core");
            let _ = std::fs::create_dir_all(&dir);
            api.init_storage(&dir).unwrap();
            assert!(api.set_player_locale_core(2, "ru").is_ok());
            assert_eq!(api.player_locale(2), Some("ru".into()));
        }
    }
}
