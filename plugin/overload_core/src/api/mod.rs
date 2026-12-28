//! Internal service facade for OverloadCore modules.
//!
//! Addons and third-party code should use the curated `overload_core::sdk` module instead of
//! importing `crate::api` directly: `sdk` re-exports [`OverloadAPI`], the map overlay types,
//! [`CoreEvent`], integer-cent economy operations, permissions checks and the stable
//! [`API_VERSION`] constant, while database/runtime internals stay `pub(crate)`.

pub mod checks;
pub mod logger;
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
pub use logger::Logger;
pub use map::{MapMarker, MapRegion};
pub use permissions::PermissionService;
#[allow(unused_imports)]
pub use sessions::{AuthStatus, PlayerSession, SessionRegistry};
#[allow(unused_imports)]
pub use storage::{
    AuctionError, AuctionListing, AuctionPurchase, AuditEntry, AuthUser, Database, EcoTopEntry,
    EconomyError, LastPosition, PermGroup, PermNode, PregenTask, StorageError, uuid_key,
};

pub use crate::core::event_bus::{BlockReason, CoreEvent};
use crate::core::event_bus::EventBus;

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
pub const API_VERSION: &str = "1.0";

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
pub struct OverloadAPI {
    sessions: Arc<SessionRegistry>,
    checks: Arc<ProtectionChecks>,
    permissions: PermissionService,
    logger: Logger,
    events: EventBus,
    storage: OnceLock<Arc<Database>>,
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
    pub fn register_map_marker(&self, marker: MapMarker) {
        let mut markers = self
            .map_markers
            .write()
            .unwrap_or_else(|error| error.into_inner());
        markers.insert(marker.id.clone(), marker);
    }

    /// Removes a point marker by id; returns true when it existed.
    pub fn remove_map_marker(&self, id: &str) -> bool {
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
    pub fn register_map_region(&self, region: MapRegion) {
        let mut regions = self
            .map_regions
            .write()
            .unwrap_or_else(|error| error.into_inner());
        regions.insert(region.id.clone(), region);
    }

    /// Removes a region by id; returns true when it existed.
    pub fn remove_map_region(&self, id: &str) -> bool {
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

    pub(crate) fn permissions(&self) -> &PermissionService {
        &self.permissions
    }

    pub(crate) fn logger(&self) -> &Logger {
        &self.logger
    }

    /// Internal event bus (audit writer and core modules).
    pub(crate) fn events(&self) -> &EventBus {
        &self.events
    }

    /// Subscribes to high-level [`CoreEvent`]s. Names are unique; a duplicate name is ignored.
    /// Handlers run synchronously on the server thread and must be short and non-blocking.
    pub fn subscribe<F>(&self, name: &'static str, handler: F)
    where
        F: Fn(&CoreEvent) + Send + Sync + 'static,
    {
        self.events.subscribe(name, handler);
    }

    /// Publishes an event on the internal bus (primarily for core modules/tests).
    pub fn publish(&self, event: CoreEvent) {
        self.events.publish(&event);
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
            Err(_) => Ok(self.storage.get().expect("storage set concurrently").clone()),
        }
    }

    /// The shared SQLite database. Fails when [`Self::init_storage`] has not run yet.
    pub(crate) fn storage(&self) -> Result<Arc<Database>, StorageError> {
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
        if let Ok(db) = self.storage() {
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
        self.storage().ok().and_then(|db| db.player_locale(player).ok().flatten())
    }

    /// Stores the player's personal locale preference.
    pub fn set_player_locale(&self, player: u128, code: &str) -> Result<(), StorageError> {
        let db = self.storage()?;
        db.set_player_locale(player, code)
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
        let Ok(db) = self.storage() else {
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
            .storage()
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
            .storage()
            .ok()
            .and_then(|db| permissions::evaluate_primary_group(&db, player));
        self.permissions
            .store_primary_group(player, value.clone());
        value
    }

    /// Applies the `[economy]` currency display settings (called by the economy module on enable).
    pub(crate) fn configure_currency(&self, currency_name: &str, currency_symbol: &str, symbol_position: &str) {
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

    /// Every economy account balance in integer cents (for the periodic wealth tax).
    pub(crate) fn account_balances(&self) -> Vec<(u128, i64)> {
        self.storage()
            .ok()
            .and_then(|db| db.eco_account_balances().ok())
            .unwrap_or_default()
    }

    /// Balance in integer cents (0 when the account has never been opened).
    pub fn get_balance(&self, player: u128) -> i64 {
        self.storage()
            .ok()
            .and_then(|db| db.eco_balance(player).ok())
            .unwrap_or(0)
    }

    /// Adds `amount` cents atomically and returns the new balance.
    pub fn deposit(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_deposit(player, amount, reason)
    }

    /// Removes `amount` cents atomically and returns the new balance.
    pub fn withdraw(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_withdraw(player, amount, reason)
    }

    /// Transfers `amount` cents atomically between two players.
    pub fn transfer(
        &self,
        from: u128,
        to: u128,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        let db = self
            .storage()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_transfer(from, to, amount, reason)
    }

    /// Sets the absolute balance (admin operation) and returns the new balance.
    pub fn set_balance(
        &self,
        player: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        let db = self
            .storage()
            .map_err(|error| EconomyError::Storage(error.to_string()))?;
        db.eco_set_balance(player, amount, reason)
    }

    // --- auction house (balance operations stay in atomic storage transactions) -------------

    /// Marks active lots past `now` as `expired`; returns how many rows changed.
    pub(crate) fn auction_expire(&self, now: i64) -> usize {
        self.storage()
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
            .storage()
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
            .storage()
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
            .storage()
            .map_err(|error| AuctionError::Storage(error.to_string()))?;
        db.auction_release(listing_id, seller_uuid)
    }

    pub(crate) fn auction_listing(&self, id: i64) -> Option<AuctionListing> {
        self.storage()
            .ok()
            .and_then(|db| db.auction_listing(id).ok().flatten())
    }

    pub(crate) fn auction_count_active(&self, now: i64) -> usize {
        self.storage()
            .ok()
            .and_then(|db| db.auction_count_active(now).ok())
            .unwrap_or(0)
            .max(0) as usize
    }

    pub(crate) fn auction_list_active(&self, now: i64, limit: u32, offset: u32) -> Vec<AuctionListing> {
        self.storage()
            .ok()
            .and_then(|db| db.auction_list_active(now, limit, offset).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_listings_by_seller(&self, seller_uuid: u128, now: i64) -> Vec<AuctionListing> {
        self.storage()
            .ok()
            .and_then(|db| db.auction_listings_by_seller(seller_uuid, now).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_pending_sales(&self, seller_uuid: u128) -> Vec<AuctionListing> {
        self.storage()
            .ok()
            .and_then(|db| db.auction_pending_sales(seller_uuid).ok())
            .unwrap_or_default()
    }

    pub(crate) fn auction_mark_seller_notified(&self, ids: &[i64]) {
        if let Ok(db) = self.storage() {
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
        self.storage()
            .ok()
            .and_then(|db| {
                db.auction_listings_filtered(status, seller_uuid, now, limit)
                    .ok()
            })
            .unwrap_or_default()
    }

    /// Top accounts by balance: `(uuid, display_name, balance_cents)`.
    pub fn top_balances(&self, limit: u32) -> Vec<(u128, String, i64)> {
        let Ok(db) = self.storage() else {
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
}
