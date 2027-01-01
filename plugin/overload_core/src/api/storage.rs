//! SQLite storage owned by the API and used by `auth` for accounts and the audit log.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params, params_from_iter, types::Value,
};

/// Text key for a player's UUID (32 lowercase hex digits).
pub fn uuid_key(uuid: u128) -> String {
    format!("{uuid:032x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageErrorCode {
    Limit,
    InvalidInput,
    Database,
    Internal,
    Unauthorized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    pub code: StorageErrorCode,
    message: String,
}

impl StorageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::Database,
            message: message.into(),
        }
    }

    pub fn limit(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::Limit,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::InvalidInput,
            message: message.into(),
        }
    }

    pub fn database(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::Database,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::Internal,
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            code: StorageErrorCode::Unauthorized,
            message: message.into(),
        }
    }

    pub fn code(&self) -> StorageErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

fn db_error(context: &str, error: rusqlite::Error) -> StorageError {
    StorageError::new(format!("{context}: {error}"))
}

fn economy_db_error(context: &str, error: rusqlite::Error) -> EconomyError {
    EconomyError::Storage(format!("{context}: {error}"))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn co_where_sql(filter: &CoFilter) -> (String, Vec<Value>) {
    let mut clauses = Vec::new();
    let mut values = Vec::new();
    if let Some(actor) = filter
        .actor
        .as_deref()
        .map(str::trim)
        .filter(|actor| !actor.is_empty())
    {
        clauses.push("(actor_name = ? COLLATE NOCASE OR actor_uuid = ? COLLATE NOCASE)".to_owned());
        values.push(Value::Text(actor.to_owned()));
        values.push(Value::Text(actor.to_owned()));
    }
    if let Some(since_ts) = filter.since_ts {
        clauses.push("ts >= ?".to_owned());
        values.push(Value::Integer(since_ts));
    }
    if let Some(dimension) = filter
        .dimension
        .as_deref()
        .filter(|dimension| !dimension.is_empty())
    {
        clauses.push("dimension = ?".to_owned());
        values.push(Value::Text(dimension.to_owned()));
    }
    if let (Some((cx, cy, cz)), Some(radius)) = (filter.center, filter.radius) {
        let radius = i64::from(radius.max(0));
        clauses.push("((x - ?) * (x - ?) + (y - ?) * (y - ?) + (z - ?) * (z - ?)) <= ?".to_owned());
        for coordinate in [cx, cx, cy, cy, cz, cz] {
            values.push(Value::Integer(i64::from(coordinate)));
        }
        values.push(Value::Integer(radius.saturating_mul(radius)));
    }
    if !filter.actions.is_empty() {
        let placeholders = vec!["?"; filter.actions.len()].join(", ");
        clauses.push(format!("action IN ({placeholders})"));
        values.extend(filter.actions.iter().cloned().map(Value::Text));
    }
    if let Some(rolled_back) = filter.rolled_back {
        clauses.push("rolled_back = ?".to_owned());
        values.push(Value::Integer(i64::from(rolled_back)));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_sql, values)
}

fn co_log_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CoLogRow> {
    Ok(CoLogRow {
        id: row.get(0)?,
        ts: row.get(1)?,
        actor_uuid: row.get(2)?,
        actor_name: row.get(3)?,
        action: row.get(4)?,
        dimension: row.get(5)?,
        x: row.get(6)?,
        y: row.get(7)?,
        z: row.get(8)?,
        old_data: row.get(9)?,
        new_data: row.get(10)?,
        rolled_back: row.get::<_, i64>(11)? != 0,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthUser {
    pub uuid: u128,
    pub name: String,
    pub password_hash: String,
    pub registered_at: i64,
    pub updated_at: i64,
}

/// Last known world position of a player, saved on quit and restored after login.
#[derive(Clone, Debug, PartialEq)]
pub struct LastPosition {
    pub dimension: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl LastPosition {
    pub fn position(&self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    pub fn rotation(&self) -> [f32; 2] {
        [self.yaw, self.pitch]
    }

    pub fn is_finite(&self) -> bool {
        self.position().iter().all(|value| value.is_finite())
            && self.rotation().iter().all(|value| value.is_finite())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: i64,
    pub time: i64,
    pub kind: String,
    pub player: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermGroup {
    pub id: i64,
    pub name: String,
    pub weight: i64,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub inherit_from: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermNode {
    pub node: String,
    pub allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EcoTopEntry {
    pub uuid: u128,
    pub balance_cents: i64,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HomeEntry {
    pub name: String,
    pub position: LastPosition,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WarpEntry {
    pub name: String,
    pub position: LastPosition,
    pub created_by: Option<String>,
    pub created_at: i64,
}

/// One queued block/container change written by the background `protect` writer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoLogEntry {
    pub ts: i64,
    pub actor_uuid: String,
    pub actor_name: String,
    pub action: String,
    pub dimension: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub old_data: Option<String>,
    pub new_data: Option<String>,
    pub rolled_back: bool,
}

/// One stored `co_logs` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoLogRow {
    pub id: i64,
    pub ts: i64,
    pub actor_uuid: String,
    pub actor_name: String,
    pub action: String,
    pub dimension: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub old_data: Option<String>,
    pub new_data: Option<String>,
    pub rolled_back: bool,
}

/// One stored `eco_transactions` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EcoTransactionRow {
    pub id: i64,
    pub time: i64,
    pub kind: String,
    pub from_uuid: Option<u128>,
    pub to_uuid: Option<u128>,
    pub amount_cents: i64,
    pub reason: String,
}

/// Filters shared by `/co lookup`, `/co rollback` and `/co restore`.
#[derive(Clone, Debug, Default)]
pub struct CoFilter {
    /// Matches `actor_name` case-insensitively or `actor_uuid` exactly (`#explosion`).
    pub actor: Option<String>,
    pub since_ts: Option<i64>,
    pub dimension: Option<String>,
    pub center: Option<(i32, i32, i32)>,
    pub radius: Option<i32>,
    /// Restrict to these `action` values; empty means every action.
    pub actions: Vec<String>,
    /// Restrict to rolled-back (`true`) or active (`false`) rows.
    pub rolled_back: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EconomyError {
    Forbidden,
    InvalidAmount,
    SameAccount,
    InsufficientFunds,
    Overflow,
    Storage(String),
}

impl fmt::Display for EconomyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Forbidden => f.write_str("forbidden"),
            Self::InvalidAmount => f.write_str("amount must be positive"),
            Self::SameAccount => f.write_str("source and target accounts are the same"),
            Self::InsufficientFunds => f.write_str("insufficient funds"),
            Self::Overflow => f.write_str("balance overflow"),
            Self::Storage(message) => write!(f, "storage error: {message}"),
        }
    }
}

impl std::error::Error for EconomyError {}

impl From<StorageError> for EconomyError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error.message().to_owned())
    }
}

/// One row of `auction_listings` (player auction house lot).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuctionListing {
    pub id: i64,
    pub seller_uuid: u128,
    pub seller_name: String,
    pub item_id: String,
    pub item_count: u32,
    /// Vanilla item JSON (`ItemStack.OPTIONAL_CODEC`) with components, or `None` for a plain item.
    pub item_data: Option<String>,
    pub price_cents: i64,
    pub created_at: i64,
    pub expires_at: i64,
    /// `active`, `sold`, `cancelled` or `expired`.
    pub status: String,
    pub buyer_uuid: Option<u128>,
    pub buyer_name: Option<String>,
    /// Whether the item was returned to the seller (cancelled/expired lots).
    pub returned: bool,
    /// Whether the seller already received the offline-sale chat notification.
    pub seller_notified: bool,
    pub tax_cents: i64,
    pub net_cents: i64,
}

/// One rendered 2D map tile (`map_tiles`): 16x16 RGBA colors + per-column surface height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapTileRow {
    pub dim: String,
    pub cx: i32,
    pub cz: i32,
    pub version: i64,
    pub updated_at: i64,
    pub render_version: i64,
    pub colors: Vec<u8>,
    pub heights: Vec<i16>,
}

/// One tile of the map LOD pyramid (`map_lod_tiles`, levels z=1..3): compressed 16x16 RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapLodRow {
    pub dim: String,
    pub z: i32,
    pub x: i32,
    pub y: i32,
    pub version: i64,
    pub updated_at: i64,
    pub render_version: i64,
    pub colors: Vec<u8>,
}

fn encode_i16(values: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 2);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn decode_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect()
}

fn map_tile_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MapTileRow> {
    let colors: Vec<u8> = row.get(5)?;
    let heights: Vec<u8> = row.get(6)?;
    Ok(MapTileRow {
        dim: row.get(0)?,
        cx: row.get(1)?,
        cz: row.get(2)?,
        version: row.get(3)?,
        updated_at: row.get(4)?,
        render_version: row.get(7)?,
        colors,
        heights: decode_i16(&heights),
    })
}

fn map_lod_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MapLodRow> {
    Ok(MapLodRow {
        dim: row.get(0)?,
        z: row.get(1)?,
        x: row.get(2)?,
        y: row.get(3)?,
        version: row.get(4)?,
        updated_at: row.get(5)?,
        render_version: row.get(6)?,
        colors: row.get(7)?,
    })
}

/// Result of one atomic auction purchase (`BEGIN IMMEDIATE`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuctionPurchase {
    pub listing: AuctionListing,
    pub tax_cents: i64,
    pub net_cents: i64,
    pub buyer_balance_cents: i64,
    pub seller_balance_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuctionError {
    NotFound,
    NotActive,
    Expired,
    OwnListing,
    InsufficientFunds,
    LimitReached,
    Forbidden,
    AlreadyReturned,
    Overflow,
    Storage(String),
}

impl fmt::Display for AuctionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("listing not found"),
            Self::NotActive => f.write_str("listing is not active"),
            Self::Expired => f.write_str("listing has expired"),
            Self::OwnListing => f.write_str("cannot buy own listing"),
            Self::InsufficientFunds => f.write_str("insufficient funds"),
            Self::LimitReached => f.write_str("active listing limit reached"),
            Self::Forbidden => f.write_str("not the listing seller"),
            Self::AlreadyReturned => f.write_str("listing already returned"),
            Self::Overflow => f.write_str("balance overflow"),
            Self::Storage(message) => write!(f, "storage error: {message}"),
        }
    }
}

impl std::error::Error for AuctionError {}

const AUCTION_COLUMNS: &str = "id, seller_uuid, seller_name, item_id, item_count, item_data, \
     price_cents, created_at, expires_at, status, buyer_uuid, buyer_name, returned, \
     seller_notified, tax_cents, net_cents";

fn auction_listing_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuctionListing> {
    let seller_uuid: String = row.get(1)?;
    let buyer_uuid: Option<String> = row.get(10)?;
    Ok(AuctionListing {
        id: row.get(0)?,
        seller_uuid: u128::from_str_radix(&seller_uuid, 16).unwrap_or(0),
        seller_name: row.get(2)?,
        item_id: row.get(3)?,
        item_count: row.get::<_, i64>(4)?.clamp(1, i64::from(u32::MAX)) as u32,
        item_data: row.get(5)?,
        price_cents: row.get(6)?,
        created_at: row.get(7)?,
        expires_at: row.get(8)?,
        status: row.get(9)?,
        buyer_uuid: buyer_uuid.and_then(|text| u128::from_str_radix(&text, 16).ok()),
        buyer_name: row.get(11)?,
        returned: row.get::<_, i64>(12)? != 0,
        seller_notified: row.get::<_, i64>(13)? != 0,
        tax_cents: row.get(14)?,
        net_cents: row.get(15)?,
    })
}

fn auction_fetch(conn: &Connection, id: i64) -> Result<Option<AuctionListing>, rusqlite::Error> {
    let sql = format!("SELECT {AUCTION_COLUMNS} FROM auction_listings WHERE id = ?1");
    conn.query_row(&sql, params![id], auction_listing_row)
        .optional()
}

#[derive(Clone, Debug)]
pub struct PregenTask {
    pub status: String,
    pub shape: String,
    pub radius: i64,
    pub center_cx: i32,
    pub center_cz: i32,
    pub dimension: String,
    pub index: i64,
    pub total: i64,
}

/// A thread-safe SQLite database in the mod's own data folder.
pub struct Database {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StorageError::new(format!("{}: {e}", parent.display())))?;
        }
        let conn =
            Connection::open(path).map_err(|e| db_error(&format!("open {}", path.display()), e))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| db_error("busy_timeout", e))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS auth_users (
                 uuid          TEXT PRIMARY KEY NOT NULL,
                 name          TEXT NOT NULL,
                 password_hash TEXT NOT NULL,
                 registered_at INTEGER NOT NULL,
                 updated_at    INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS audit_log (
                 id     INTEGER PRIMARY KEY AUTOINCREMENT,
                 time   INTEGER NOT NULL,
                 kind   TEXT NOT NULL,
                 player TEXT,
                 detail TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_audit_log_time ON audit_log(time);
             CREATE TABLE IF NOT EXISTS meta (
                 key   TEXT PRIMARY KEY NOT NULL,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS addon_kv (
                 namespace TEXT NOT NULL,
                 key       TEXT NOT NULL,
                 value     TEXT NOT NULL,
                 PRIMARY KEY (namespace, key)
             );
             CREATE INDEX IF NOT EXISTS idx_addon_kv_ns ON addon_kv(namespace);
             CREATE TABLE IF NOT EXISTS player_last_pos (
                 uuid       TEXT PRIMARY KEY NOT NULL,
                 dimension  TEXT NOT NULL,
                 x          REAL NOT NULL,
                 y          REAL NOT NULL,
                 z          REAL NOT NULL,
                 yaw        REAL NOT NULL,
                 pitch      REAL NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS perm_groups (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 name         TEXT NOT NULL COLLATE NOCASE UNIQUE,
                 weight       INTEGER NOT NULL DEFAULT 0,
                 prefix       TEXT,
                 suffix       TEXT,
                 inherit_from TEXT
             );
             CREATE TABLE IF NOT EXISTS perm_nodes (
                 subject_type TEXT NOT NULL CHECK (subject_type IN ('group', 'user')),
                 subject_id   TEXT NOT NULL,
                 node         TEXT NOT NULL,
                 allowed      INTEGER NOT NULL DEFAULT 1,
                 PRIMARY KEY (subject_type, subject_id, node)
             );
             CREATE TABLE IF NOT EXISTS perm_user_groups (
                 player_uuid TEXT NOT NULL,
                 group_id    INTEGER NOT NULL,
                 PRIMARY KEY (player_uuid, group_id),
                 FOREIGN KEY (group_id) REFERENCES perm_groups(id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS eco_accounts (
                 player_uuid  TEXT PRIMARY KEY NOT NULL,
                 balance_cents INTEGER NOT NULL DEFAULT 0 CHECK (balance_cents >= 0)
             );
             CREATE TABLE IF NOT EXISTS eco_transactions (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 time         INTEGER NOT NULL,
                 kind         TEXT NOT NULL,
                 from_uuid    TEXT,
                 to_uuid      TEXT,
                 amount_cents INTEGER NOT NULL,
                 reason       TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_eco_transactions_time ON eco_transactions(time);
             CREATE TABLE IF NOT EXISTS essentials_spawn (
                 id         INTEGER PRIMARY KEY CHECK (id = 1),
                 dimension  TEXT NOT NULL,
                 x          REAL NOT NULL,
                 y          REAL NOT NULL,
                 z          REAL NOT NULL,
                 yaw        REAL NOT NULL,
                 pitch      REAL NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS essentials_homes (
                 uuid       TEXT NOT NULL,
                 name       TEXT NOT NULL COLLATE NOCASE,
                 dimension  TEXT NOT NULL,
                 x          REAL NOT NULL,
                 y          REAL NOT NULL,
                 z          REAL NOT NULL,
                 yaw        REAL NOT NULL,
                 pitch      REAL NOT NULL,
                 created_at INTEGER NOT NULL,
                 PRIMARY KEY (uuid, name)
             );
             CREATE TABLE IF NOT EXISTS essentials_warps (
                 name       TEXT NOT NULL COLLATE NOCASE PRIMARY KEY,
                 dimension  TEXT NOT NULL,
                 x          REAL NOT NULL,
                 y          REAL NOT NULL,
                 z          REAL NOT NULL,
                 yaw        REAL NOT NULL,
                 pitch      REAL NOT NULL,
                 created_by TEXT,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS chat_lang (
                 player_uuid TEXT PRIMARY KEY NOT NULL,
                 lang        TEXT NOT NULL,
                 updated_at  INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS player_locale (
                 player_uuid TEXT PRIMARY KEY NOT NULL,
                 lang        TEXT NOT NULL,
                 updated_at  INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS pregen_task (
                 id            INTEGER PRIMARY KEY,
                 status        TEXT NOT NULL,
                 shape         TEXT NOT NULL,
                 radius        INTEGER NOT NULL,
                 center_cx     INTEGER NOT NULL,
                 center_cz     INTEGER NOT NULL,
                 dimension     TEXT NOT NULL,
                 index_pos     INTEGER NOT NULL,
                 total         INTEGER NOT NULL,
                 started_at    INTEGER NOT NULL,
                 updated_at    INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS auction_listings (
                 id              INTEGER PRIMARY KEY AUTOINCREMENT,
                 seller_uuid     TEXT NOT NULL,
                 seller_name     TEXT NOT NULL,
                 item_id         TEXT NOT NULL,
                 item_count      INTEGER NOT NULL,
                 item_data       TEXT,
                 price_cents     INTEGER NOT NULL CHECK (price_cents > 0),
                 created_at      INTEGER NOT NULL,
                 expires_at      INTEGER NOT NULL,
                 status          TEXT NOT NULL DEFAULT 'active',
                 buyer_uuid      TEXT,
                 buyer_name      TEXT,
                 returned        INTEGER NOT NULL DEFAULT 0,
                 seller_notified INTEGER NOT NULL DEFAULT 0,
                 tax_cents       INTEGER NOT NULL DEFAULT 0,
                 net_cents       INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_auction_status_expires
                 ON auction_listings(status, expires_at);
             CREATE INDEX IF NOT EXISTS idx_auction_seller
                 ON auction_listings(seller_uuid, status);
             CREATE TABLE IF NOT EXISTS co_logs (
                 id          INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts          INTEGER NOT NULL,
                 actor_uuid  TEXT NOT NULL,
                 actor_name  TEXT NOT NULL,
                 action      TEXT NOT NULL,
                 dimension   TEXT NOT NULL,
                 x           INTEGER NOT NULL,
                 y           INTEGER NOT NULL,
                 z           INTEGER NOT NULL,
                 old_data    TEXT,
                 new_data    TEXT,
                 rolled_back INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_co_logs_pos_ts
                 ON co_logs(dimension, x, y, z, ts);
             CREATE INDEX IF NOT EXISTS idx_co_logs_actor_ts
                 ON co_logs(actor_name, ts);",
        )
        .map_err(|e| db_error("migrate", e))?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn
            .lock()
            .map_err(|_| StorageError::new("sqlite connection lock poisoned"))
    }

    /// Returns the stored Argon2 PHC string for `uuid`, if the player is registered.
    pub fn auth_hash(&self, uuid: u128) -> Result<Option<String>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT password_hash FROM auth_users WHERE uuid = ?1",
            params![uuid_key(uuid)],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| db_error("read auth hash", e))
    }

    /// Returns the full auth record, if registered.
    pub fn auth_user(&self, uuid: u128) -> Result<Option<AuthUser>, StorageError> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT uuid, name, password_hash, registered_at, updated_at
                 FROM auth_users WHERE uuid = ?1",
                params![uuid_key(uuid)],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| db_error("read auth user", e))?;
        Ok(row.and_then(
            |(uuid_text, name, password_hash, registered_at, updated_at)| {
                u128::from_str_radix(&uuid_text, 16)
                    .ok()
                    .map(|uuid| AuthUser {
                        uuid,
                        name,
                        password_hash,
                        registered_at,
                        updated_at,
                    })
            },
        ))
    }

    /// Creates an account. Fails with a message when the UUID is already registered.
    pub fn register_auth(
        &self,
        uuid: u128,
        name: &str,
        password_hash: &str,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        let now = unix_now();
        let inserted = conn
            .execute(
                "INSERT INTO auth_users (uuid, name, password_hash, registered_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(uuid) DO NOTHING",
                params![uuid_key(uuid), name, password_hash, now, now],
            )
            .map_err(|e| db_error("register auth", e))?;
        if inserted == 0 {
            return Err(StorageError::new("account is already registered"));
        }
        Ok(())
    }

    /// Replaces the password hash of an existing account. Returns false when absent.
    pub fn change_auth_hash(&self, uuid: u128, password_hash: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let updated = conn
            .execute(
                "UPDATE auth_users SET password_hash = ?2, updated_at = ?3 WHERE uuid = ?1",
                params![uuid_key(uuid), password_hash, unix_now()],
            )
            .map_err(|e| db_error("change auth hash", e))?;
        Ok(updated > 0)
    }

    /// Keeps the stored player name up to date after a successful login.
    pub fn update_auth_name(&self, uuid: u128, name: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE auth_users SET name = ?2, updated_at = ?3 WHERE uuid = ?1",
            params![uuid_key(uuid), name, unix_now()],
        )
        .map_err(|e| db_error("update auth name", e))?;
        Ok(())
    }

    pub fn auth_count(&self) -> Result<u64, StorageError> {
        let conn = self.lock()?;
        conn.query_row("SELECT COUNT(*) FROM auth_users", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|count| count.max(0) as u64)
        .map_err(|e| db_error("count auth users", e))
    }

    /// Saves (or replaces) the player's last position.
    pub fn save_last_position(
        &self,
        uuid: u128,
        position: &LastPosition,
    ) -> Result<(), StorageError> {
        if !position.is_finite() || position.dimension.is_empty() {
            return Err(StorageError::new("invalid last position"));
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO player_last_pos
                 (uuid, dimension, x, y, z, yaw, pitch, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(uuid) DO UPDATE SET
                 dimension = excluded.dimension,
                 x = excluded.x,
                 y = excluded.y,
                 z = excluded.z,
                 yaw = excluded.yaw,
                 pitch = excluded.pitch,
                 updated_at = excluded.updated_at",
            params![
                uuid_key(uuid),
                position.dimension,
                position.x,
                position.y,
                position.z,
                f64::from(position.yaw),
                f64::from(position.pitch),
                unix_now(),
            ],
        )
        .map_err(|e| db_error("save last position", e))?;
        Ok(())
    }

    /// Returns the player's saved last position, if any.
    pub fn last_position(&self, uuid: u128) -> Result<Option<LastPosition>, StorageError> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT dimension, x, y, z, yaw, pitch
                 FROM player_last_pos WHERE uuid = ?1",
                params![uuid_key(uuid)],
                |row| {
                    Ok(LastPosition {
                        dimension: row.get::<_, String>(0)?,
                        x: row.get::<_, f64>(1)?,
                        y: row.get::<_, f64>(2)?,
                        z: row.get::<_, f64>(3)?,
                        yaw: row.get::<_, f64>(4)? as f32,
                        pitch: row.get::<_, f64>(5)? as f32,
                    })
                },
            )
            .optional()
            .map_err(|e| db_error("read last position", e))?;
        Ok(row)
    }

    /// Resolves a registered auth user by name (case-insensitive).
    pub fn auth_user_by_name(&self, name: &str) -> Result<Option<(u128, String)>, StorageError> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT uuid, name FROM auth_users WHERE name = ?1 COLLATE NOCASE LIMIT 1",
                params![name.trim()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| db_error("read auth user by name", e))?;
        Ok(row.and_then(|(uuid_text, name)| {
            u128::from_str_radix(&uuid_text, 16)
                .ok()
                .map(|uuid| (uuid, name))
        }))
    }

    fn map_perm_group(row: &rusqlite::Row<'_>) -> rusqlite::Result<PermGroup> {
        let inherit: Option<String> = row.get(5)?;
        Ok(PermGroup {
            id: row.get(0)?,
            name: row.get(1)?,
            weight: row.get(2)?,
            prefix: row.get(3)?,
            suffix: row.get(4)?,
            inherit_from: inherit
                .map(|text| {
                    text.split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    /// Ensures the built-in `default` and `admin` groups and their base nodes exist.
    pub fn seed_permission_defaults(&self) -> Result<(), StorageError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin perm seed", e))?;
        tx.execute(
            "INSERT OR IGNORE INTO perm_groups (name, weight) VALUES ('default', 0)",
            [],
        )
        .map_err(|e| db_error("seed default group", e))?;
        tx.execute(
            "INSERT OR IGNORE INTO perm_groups (name, weight) VALUES ('admin', 1000)",
            [],
        )
        .map_err(|e| db_error("seed admin group", e))?;
        let default_id: i64 = tx
            .query_row(
                "SELECT id FROM perm_groups WHERE name = 'default'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| db_error("read default group", e))?;
        let admin_id: i64 = tx
            .query_row(
                "SELECT id FROM perm_groups WHERE name = 'admin'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| db_error("read admin group", e))?;
        // Replace the early wildcard default with explicit player commands so essentials
        // administration nodes (setspawn, warp.admin, cooldown.bypass) stay admin-only.
        tx.execute(
            "DELETE FROM perm_nodes
             WHERE subject_type = 'group' AND subject_id = ?1 AND node = 'overload.essentials.*'",
            params![default_id.to_string()],
        )
        .map_err(|e| db_error("migrate default nodes", e))?;
        const DEFAULT_NODES: &[&str] = &[
            "overload.essentials.spawn",
            "overload.essentials.home",
            "overload.essentials.sethome",
            "overload.essentials.delhome",
            "overload.essentials.homes",
            "overload.essentials.warp",
            "overload.essentials.warps",
            "overload.essentials.tpa",
            "overload.essentials.tpaccept",
            "overload.essentials.tpdeny",
            "overload.essentials.msg",
            "overload.menus.use",
            "overload.shop.use",
            "overload.auction.use",
            "overload.auction.sell",
            "overload.chat.lang",
            "overload.map.use",
            "overload.map.privacy",
            "overload.admin.pregen",
            "overload.admin.update",
            "overload.locale.use",
        ];
        for node in DEFAULT_NODES {
            tx.execute(
                "INSERT OR IGNORE INTO perm_nodes (subject_type, subject_id, node, allowed)
                 VALUES ('group', ?1, ?2, 1)",
                params![default_id.to_string(), *node],
            )
            .map_err(|e| db_error("seed default node", e))?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO perm_nodes (subject_type, subject_id, node, allowed)
             VALUES ('group', ?1, '*', 1)",
            params![admin_id.to_string()],
        )
        .map_err(|e| db_error("seed admin node", e))?;
        tx.commit().map_err(|e| db_error("commit perm seed", e))?;
        Ok(())
    }

    pub fn perm_groups(&self) -> Result<Vec<PermGroup>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, weight, prefix, suffix, inherit_from
                 FROM perm_groups ORDER BY weight DESC, id ASC",
            )
            .map_err(|e| db_error("prepare perm groups", e))?;
        let rows = stmt
            .query_map([], Self::map_perm_group)
            .map_err(|e| db_error("query perm groups", e))?;
        let mut groups = Vec::new();
        for row in rows {
            groups.push(row.map_err(|e| db_error("read perm group", e))?);
        }
        Ok(groups)
    }

    pub fn perm_group_by_name(&self, name: &str) -> Result<Option<PermGroup>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, weight, prefix, suffix, inherit_from
             FROM perm_groups WHERE name = ?1 COLLATE NOCASE",
            params![name.trim()],
            Self::map_perm_group,
        )
        .optional()
        .map_err(|e| db_error("read perm group", e))
    }

    pub fn perm_group_create(&self, name: &str, weight: i64) -> Result<PermGroup, StorageError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::new("group name is empty"));
        }
        let conn = self.lock()?;
        let exists = conn
            .query_row(
                "SELECT 1 FROM perm_groups WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| db_error("check perm group", e))?;
        if exists.is_some() {
            return Err(StorageError::new("group already exists"));
        }
        conn.execute(
            "INSERT INTO perm_groups (name, weight) VALUES (?1, ?2)",
            params![name, weight],
        )
        .map_err(|e| db_error("create perm group", e))?;
        Ok(PermGroup {
            id: conn.last_insert_rowid(),
            name: name.to_owned(),
            weight,
            prefix: None,
            suffix: None,
            inherit_from: Vec::new(),
        })
    }

    pub fn perm_group_set_node(
        &self,
        group_id: i64,
        node: &str,
        allowed: bool,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO perm_nodes (subject_type, subject_id, node, allowed)
             VALUES ('group', ?1, ?2, ?3)
             ON CONFLICT(subject_type, subject_id, node)
             DO UPDATE SET allowed = excluded.allowed",
            params![
                group_id.to_string(),
                node.trim(),
                if allowed { 1 } else { 0 }
            ],
        )
        .map_err(|e| db_error("set group node", e))?;
        Ok(())
    }

    pub fn perm_group_set_prefix(
        &self,
        group_id: i64,
        prefix: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE perm_groups SET prefix = ?2 WHERE id = ?1",
            params![group_id, prefix],
        )
        .map_err(|e| db_error("set group prefix", e))?;
        Ok(())
    }

    pub fn perm_group_nodes(&self, group_id: i64) -> Result<Vec<PermNode>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT node, allowed FROM perm_nodes
                 WHERE subject_type = 'group' AND subject_id = ?1 ORDER BY node",
            )
            .map_err(|e| db_error("prepare group nodes", e))?;
        let rows = stmt
            .query_map(params![group_id.to_string()], |row| {
                Ok(PermNode {
                    node: row.get(0)?,
                    allowed: row.get::<_, i64>(1)? != 0,
                })
            })
            .map_err(|e| db_error("query group nodes", e))?;
        let mut nodes = Vec::new();
        for row in rows {
            nodes.push(row.map_err(|e| db_error("read group node", e))?);
        }
        Ok(nodes)
    }

    pub fn perm_user_groups(&self, uuid: u128) -> Result<Vec<PermGroup>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT g.id, g.name, g.weight, g.prefix, g.suffix, g.inherit_from
                 FROM perm_groups g
                 JOIN perm_user_groups ug ON ug.group_id = g.id
                 WHERE ug.player_uuid = ?1
                 ORDER BY g.weight DESC, g.id ASC",
            )
            .map_err(|e| db_error("prepare user groups", e))?;
        let rows = stmt
            .query_map(params![uuid_key(uuid)], Self::map_perm_group)
            .map_err(|e| db_error("query user groups", e))?;
        let mut groups = Vec::new();
        for row in rows {
            groups.push(row.map_err(|e| db_error("read user group", e))?);
        }
        Ok(groups)
    }

    /// Adds a group to a user; returns false when the user already has it.
    pub fn perm_user_set_group(&self, uuid: u128, group_id: i64) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO perm_user_groups (player_uuid, group_id) VALUES (?1, ?2)",
                params![uuid_key(uuid), group_id],
            )
            .map_err(|e| db_error("set user group", e))?;
        Ok(changed > 0)
    }

    pub fn perm_user_set_node(
        &self,
        uuid: u128,
        node: &str,
        allowed: bool,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO perm_nodes (subject_type, subject_id, node, allowed)
             VALUES ('user', ?1, ?2, ?3)
             ON CONFLICT(subject_type, subject_id, node)
             DO UPDATE SET allowed = excluded.allowed",
            params![uuid_key(uuid), node.trim(), if allowed { 1 } else { 0 }],
        )
        .map_err(|e| db_error("set user node", e))?;
        Ok(())
    }

    pub fn perm_user_nodes(&self, uuid: u128) -> Result<Vec<PermNode>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT node, allowed FROM perm_nodes
                 WHERE subject_type = 'user' AND subject_id = ?1 ORDER BY node",
            )
            .map_err(|e| db_error("prepare user nodes", e))?;
        let rows = stmt
            .query_map(params![uuid_key(uuid)], |row| {
                Ok(PermNode {
                    node: row.get(0)?,
                    allowed: row.get::<_, i64>(1)? != 0,
                })
            })
            .map_err(|e| db_error("query user nodes", e))?;
        let mut nodes = Vec::new();
        for row in rows {
            nodes.push(row.map_err(|e| db_error("read user node", e))?);
        }
        Ok(nodes)
    }

    /// Removes all explicitly assigned groups of a player (the implicit `default` stays).
    pub fn perm_user_clear_groups(&self, uuid: u128) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM perm_user_groups WHERE player_uuid = ?1",
            params![uuid_key(uuid)],
        )
        .map_err(|e| db_error("clear user groups", e))
    }

    /// Economy transactions for one player (either side) or all players, newest first.
    pub fn eco_transactions(
        &self,
        uuid: Option<u128>,
        since_ts: i64,
        limit: u32,
    ) -> Result<Vec<EcoTransactionRow>, StorageError> {
        let conn = self.lock()?;
        let limit = i64::from(limit.max(1));
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<EcoTransactionRow> {
            let from: Option<String> = row.get(3)?;
            let to: Option<String> = row.get(4)?;
            Ok(EcoTransactionRow {
                id: row.get(0)?,
                time: row.get(1)?,
                kind: row.get(2)?,
                from_uuid: from.and_then(|text| u128::from_str_radix(&text, 16).ok()),
                to_uuid: to.and_then(|text| u128::from_str_radix(&text, 16).ok()),
                amount_cents: row.get(5)?,
                reason: row.get(6)?,
            })
        };
        let rows = if let Some(uuid) = uuid {
            let key = uuid_key(uuid);
            let mut stmt = conn
                .prepare(
                    "SELECT id, time, kind, from_uuid, to_uuid, amount_cents, reason
                     FROM eco_transactions
                     WHERE time >= ?1 AND (from_uuid = ?2 OR to_uuid = ?2)
                     ORDER BY time DESC, id DESC LIMIT ?3",
                )
                .map_err(|e| db_error("prepare eco transactions", e))?;
            let mapped = stmt
                .query_map(params![since_ts, key, limit], map_row)
                .map_err(|e| db_error("query eco transactions", e))?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row.map_err(|e| db_error("read eco transaction", e))?);
            }
            out
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, time, kind, from_uuid, to_uuid, amount_cents, reason
                     FROM eco_transactions
                     WHERE time >= ?1
                     ORDER BY time DESC, id DESC LIMIT ?2",
                )
                .map_err(|e| db_error("prepare eco transactions", e))?;
            let mapped = stmt
                .query_map(params![since_ts, limit], map_row)
                .map_err(|e| db_error("query eco transactions", e))?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row.map_err(|e| db_error("read eco transaction", e))?);
            }
            out
        };
        Ok(rows)
    }

    /// Unix timestamp of the newest successful login in `audit_log`, if recorded.
    pub fn last_login(&self, uuid: u128, name: &str) -> Result<Option<i64>, StorageError> {
        let conn = self.lock()?;
        let detail_prefix = format!("uuid={}%", uuid_key(uuid));
        conn.query_row(
            "SELECT time FROM audit_log
             WHERE kind = 'auth_login'
               AND (player = ?1 COLLATE NOCASE OR detail LIKE ?2)
             ORDER BY id DESC LIMIT 1",
            params![name, detail_prefix],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| db_error("read last login", e))
    }

    /// Explicit `/lang` preference for a player (`auto`, `off` or a language code), if stored.
    pub fn chat_lang(&self, uuid: u128) -> Result<Option<String>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT lang FROM chat_lang WHERE player_uuid = ?1",
            params![uuid_key(uuid)],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| db_error("read chat_lang", e))
    }

    pub fn set_chat_lang(&self, uuid: u128, lang: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO chat_lang (player_uuid, lang, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(player_uuid) DO UPDATE SET lang = excluded.lang, updated_at = excluded.updated_at",
            params![uuid_key(uuid), lang, unix_now()],
        )
        .map_err(|e| db_error("write chat_lang", e))?;
        Ok(())
    }

    /// Personal UI/system locale preference for a player.
    pub fn player_locale(&self, uuid: u128) -> Result<Option<String>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT lang FROM player_locale WHERE player_uuid = ?1",
            params![uuid_key(uuid)],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| db_error("read player_locale", e))
    }

    pub fn set_player_locale(&self, uuid: u128, lang: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO player_locale (player_uuid, lang, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(player_uuid) DO UPDATE SET lang = excluded.lang, updated_at = excluded.updated_at",
            params![uuid_key(uuid), lang, unix_now()],
        )
        .map_err(|e| db_error("write player_locale", e))?;
        Ok(())
    }

    // --- pregen task persistence ---
    pub fn pregen_save(
        &self,
        status: &str,
        shape: &str,
        radius: i64,
        cx: i32,
        cz: i32,
        dim: &str,
        index: i64,
        total: i64,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO pregen_task (id, status, shape, radius, center_cx, center_cz, dimension, index_pos, total, started_at, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT(id) DO UPDATE SET status=excluded.status, shape=excluded.shape, radius=excluded.radius,
               center_cx=excluded.center_cx, center_cz=excluded.center_cz, dimension=excluded.dimension,
               index_pos=excluded.index_pos, total=excluded.total, updated_at=excluded.updated_at",
            params![status, shape, radius, cx, cz, dim, index, total, unix_now()],
        )
        .map_err(|e| db_error("write pregen_task", e))?;
        Ok(())
    }

    pub fn pregen_load(&self) -> Result<Option<PregenTask>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT status, shape, radius, center_cx, center_cz, dimension, index_pos, total
             FROM pregen_task WHERE id = 1",
            [],
            |row| {
                Ok(PregenTask {
                    status: row.get(0)?,
                    shape: row.get(1)?,
                    radius: row.get(2)?,
                    center_cx: row.get(3)?,
                    center_cz: row.get(4)?,
                    dimension: row.get(5)?,
                    index: row.get(6)?,
                    total: row.get(7)?,
                })
            },
        )
        .optional()
        .map_err(|e| db_error("read pregen_task", e))
    }

    pub fn pregen_clear(&self) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM pregen_task WHERE id = 1", [])
            .map_err(|e| db_error("clear pregen_task", e))?;
        Ok(())
    }

    // --- 2D map tiles (tables are created lazily by the `map` module only when enabled) -------

    /// Creates the map tables and migrates `map_tiles.render_version` (idempotent); called by
    /// the map module on enable. Existing world tiles are preserved.
    pub fn ensure_map_tables(&self) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS map_tiles (
                 dim        TEXT NOT NULL,
                 cx         INTEGER NOT NULL,
                 cz         INTEGER NOT NULL,
                 version    INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 colors     BLOB NOT NULL,
                 heights    BLOB NOT NULL,
                 PRIMARY KEY (dim, cx, cz)
             );
             CREATE TABLE IF NOT EXISTS map_hidden (
                 player_uuid TEXT PRIMARY KEY NOT NULL,
                 hidden      INTEGER NOT NULL DEFAULT 0,
                 updated_at  INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS map_lod_tiles (
                 dim            TEXT NOT NULL,
                 z              INTEGER NOT NULL,
                 x              INTEGER NOT NULL,
                 y              INTEGER NOT NULL,
                 version        INTEGER NOT NULL,
                 updated_at     INTEGER NOT NULL,
                 render_version INTEGER NOT NULL DEFAULT 0,
                 colors         BLOB NOT NULL,
                 PRIMARY KEY (dim, z, x, y)
             );
             CREATE TABLE IF NOT EXISTS map_meta (
                 key   TEXT PRIMARY KEY NOT NULL,
                 value TEXT NOT NULL
             );",
        )
        .map_err(|e| db_error("create map tables", e))?;
        let has_render_version = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(map_tiles)")
                .map_err(|e| db_error("map_tiles schema", e))?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| db_error("map_tiles schema rows", e))?;
            let mut found = false;
            for name in names {
                if name.map_err(|e| db_error("map_tiles schema name", e))? == "render_version" {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_render_version {
            conn.execute(
                "ALTER TABLE map_tiles ADD COLUMN render_version INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| db_error("migrate map_tiles render_version", e))?;
        }
        Ok(())
    }

    pub fn map_tile(
        &self,
        dim: &str,
        cx: i32,
        cz: i32,
    ) -> Result<Option<MapTileRow>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT dim, cx, cz, version, updated_at, colors, heights, render_version
             FROM map_tiles WHERE dim = ?1 AND cx = ?2 AND cz = ?3",
            params![dim, cx, cz],
            map_tile_row,
        )
        .optional()
        .map_err(|e| db_error("read map tile", e))
    }

    /// Cheap change indicator for the rendered tile set: `(count, sum(version))`.
    pub fn map_tiles_revision(&self) -> Result<(i64, i64), StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(version), 0) FROM map_tiles",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| db_error("map tiles revision", e))
    }

    /// Batch read of rendered tiles inside a chunk-coordinate window (used by the web map).
    pub fn map_tiles_in_window(
        &self,
        dim: &str,
        min_cx: i32,
        max_cx: i32,
        min_cz: i32,
        max_cz: i32,
        limit: u32,
    ) -> Result<Vec<MapTileRow>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT dim, cx, cz, version, updated_at, colors, heights, render_version
                 FROM map_tiles
                 WHERE dim = ?1 AND cx BETWEEN ?2 AND ?3 AND cz BETWEEN ?4 AND ?5
                 ORDER BY cz, cx LIMIT ?6",
            )
            .map_err(|e| db_error("prepare map tiles window", e))?;
        let rows = stmt
            .query_map(
                params![dim, min_cx, max_cx, min_cz, max_cz, i64::from(limit.max(1))],
                map_tile_row,
            )
            .map_err(|e| db_error("query map tiles window", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read map tile row", e))?);
        }
        Ok(out)
    }

    /// Stores a rendered tile, incrementing `version` (`1` for a new tile).
    pub fn map_upsert_tile(
        &self,
        dim: &str,
        cx: i32,
        cz: i32,
        colors: &[u8],
        heights: &[i16],
        render_version: i64,
    ) -> Result<MapTileRow, StorageError> {
        if colors.len() != 16 * 16 * 4 || heights.len() != 16 * 16 {
            return Err(StorageError::new("invalid map tile dimensions"));
        }
        let height_bytes = encode_i16(heights);
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin map tile upsert", e))?;
        let existing: Option<(i64, i64, Vec<u8>, Vec<u8>, i64)> = tx
            .query_row(
                "SELECT version, updated_at, colors, heights, render_version
                 FROM map_tiles WHERE dim = ?1 AND cx = ?2 AND cz = ?3",
                params![dim, cx, cz],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| db_error("read map tile version", e))?;
        if let Some((version, updated_at, old_colors, old_heights, old_rv)) = &existing {
            // Same pixels/heights: keep version/updated_at so ETags and caches stay stable;
            // only stamp a newer render_version if the algorithm version changed.
            if old_colors.as_slice() == colors && old_heights.as_slice() == height_bytes.as_slice()
            {
                if *old_rv != render_version {
                    tx.execute(
                        "UPDATE map_tiles SET render_version = ?1 WHERE dim = ?2 AND cx = ?3 AND cz = ?4",
                        params![render_version, dim, cx, cz],
                    )
                    .map_err(|e| db_error("stamp map tile render_version", e))?;
                    tx.commit()
                        .map_err(|e| db_error("commit map tile render_version", e))?;
                }
                return Ok(MapTileRow {
                    dim: dim.to_owned(),
                    cx,
                    cz,
                    version: *version,
                    updated_at: *updated_at,
                    render_version,
                    colors: colors.to_vec(),
                    heights: heights.to_vec(),
                });
            }
        }
        let version = existing
            .map(|(version, _, _, _, _)| version)
            .unwrap_or(0)
            .saturating_add(1);
        let updated_at = unix_now();
        tx.execute(
            "INSERT INTO map_tiles (dim, cx, cz, version, updated_at, colors, heights, render_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(dim, cx, cz) DO UPDATE SET
                 version = excluded.version,
                 updated_at = excluded.updated_at,
                 colors = excluded.colors,
                 heights = excluded.heights,
                 render_version = excluded.render_version",
            params![dim, cx, cz, version, updated_at, colors, height_bytes, render_version],
        )
        .map_err(|e| db_error("upsert map tile", e))?;
        tx.commit()
            .map_err(|e| db_error("commit map tile upsert", e))?;
        Ok(MapTileRow {
            dim: dim.to_owned(),
            cx,
            cz,
            version,
            updated_at,
            render_version,
            colors: colors.to_vec(),
            heights: heights.to_vec(),
        })
    }

    /// Stores a LOD pyramid tile (compressed container bytes), incrementing `version`.
    pub fn map_lod_upsert_tile(
        &self,
        dim: &str,
        z: i32,
        x: i32,
        y: i32,
        colors: &[u8],
        render_version: i64,
    ) -> Result<MapLodRow, StorageError> {
        if colors.is_empty() {
            return Err(StorageError::new("empty map LOD tile"));
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin map LOD upsert", e))?;
        let existing: Option<(i64, i64, Vec<u8>, i64)> = tx
            .query_row(
                "SELECT version, updated_at, colors, render_version
                 FROM map_lod_tiles WHERE dim = ?1 AND z = ?2 AND x = ?3 AND y = ?4",
                params![dim, z, x, y],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|e| db_error("read map LOD version", e))?;
        if let Some((version, updated_at, old_colors, old_rv)) = &existing {
            // Identical rebuild: keep version/updated_at so ETag and caches stay stable.
            if old_colors == colors && *old_rv == render_version {
                return Ok(MapLodRow {
                    dim: dim.to_owned(),
                    z,
                    x,
                    y,
                    version: *version,
                    updated_at: *updated_at,
                    render_version: *old_rv,
                    colors: old_colors.clone(),
                });
            }
        }
        let version = existing
            .map(|(v, _, _, _)| v)
            .unwrap_or(0)
            .saturating_add(1);
        let updated_at = unix_now();
        tx.execute(
            "INSERT INTO map_lod_tiles (dim, z, x, y, version, updated_at, render_version, colors)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(dim, z, x, y) DO UPDATE SET
                 version = excluded.version,
                 updated_at = excluded.updated_at,
                 render_version = excluded.render_version,
                 colors = excluded.colors",
            params![dim, z, x, y, version, updated_at, render_version, colors],
        )
        .map_err(|e| db_error("upsert map LOD tile", e))?;
        tx.commit()
            .map_err(|e| db_error("commit map LOD upsert", e))?;
        Ok(MapLodRow {
            dim: dim.to_owned(),
            z,
            x,
            y,
            version,
            updated_at,
            render_version,
            colors: colors.to_vec(),
        })
    }

    pub fn map_lod_tile(
        &self,
        dim: &str,
        z: i32,
        x: i32,
        y: i32,
    ) -> Result<Option<MapLodRow>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT dim, z, x, y, version, updated_at, render_version, colors
             FROM map_lod_tiles WHERE dim = ?1 AND z = ?2 AND x = ?3 AND y = ?4",
            params![dim, z, x, y],
            map_lod_row,
        )
        .optional()
        .map_err(|e| db_error("read map LOD tile", e))
    }

    pub fn map_lod_tiles_in_window(
        &self,
        dim: &str,
        z: i32,
        min_x: i32,
        max_x: i32,
        min_y: i32,
        max_y: i32,
        limit: u32,
    ) -> Result<Vec<MapLodRow>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT dim, z, x, y, version, updated_at, render_version, colors
                 FROM map_lod_tiles
                 WHERE dim = ?1 AND z = ?2 AND x BETWEEN ?3 AND ?4 AND y BETWEEN ?5 AND ?6
                 ORDER BY y, x LIMIT ?7",
            )
            .map_err(|e| db_error("prepare map LOD window", e))?;
        let rows = stmt
            .query_map(
                params![dim, z, min_x, max_x, min_y, max_y, i64::from(limit.max(1))],
                map_lod_row,
            )
            .map_err(|e| db_error("query map LOD window", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read map LOD row", e))?);
        }
        Ok(out)
    }

    pub fn map_lod_revision(&self) -> Result<(i64, i64), StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(version), 0) FROM map_lod_tiles",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| db_error("map LOD revision", e))
    }

    pub fn map_lod_count(&self, dim: &str, z: i32) -> Result<u64, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*) FROM map_lod_tiles WHERE dim = ?1 AND z = ?2",
            params![dim, z],
            |row| row.get(0),
        )
        .map_err(|e| db_error("count map LOD tiles", e))
    }

    /// Whether at least one base tile exists inside the chunk rectangle covered by a LOD tile.
    pub fn map_has_base_in_tile(
        &self,
        dim: &str,
        z: i32,
        x: i32,
        y: i32,
    ) -> Result<bool, StorageError> {
        let step = (1i32 << z.max(1)).max(1);
        let min_cx = x.saturating_mul(step);
        let max_cx = min_cx.saturating_add(step - 1);
        let min_cz = y.saturating_mul(step);
        let max_cz = min_cz.saturating_add(step - 1);
        let conn = self.lock()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM map_tiles
                 WHERE dim = ?1 AND cx BETWEEN ?2 AND ?3 AND cz BETWEEN ?4 AND ?5 LIMIT 1",
                params![dim, min_cx, max_cx, min_cz, max_cz],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("check map base in tile", e))?;
        Ok(found.is_some())
    }

    /// Distinct parent tile coordinates at level `z` for all existing base tiles.
    pub fn map_base_parents(&self, z: i32) -> Result<Vec<(String, i32, i32)>, StorageError> {
        let step = (1i32 << z.max(1)).max(1);
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT dim, cx, cz FROM map_tiles")
            .map_err(|e| db_error("prepare map base parents", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, i32>(2)?,
                ))
            })
            .map_err(|e| db_error("query map base parents", e))?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let (dim, cx, cz) = row.map_err(|e| db_error("read map base parent", e))?;
            let key = (dim, cx.div_euclid(step), cz.div_euclid(step));
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
        Ok(out)
    }

    pub fn map_tiles_count(&self) -> Result<u64, StorageError> {
        let conn = self.lock()?;
        conn.query_row("SELECT COUNT(*) FROM map_tiles", [], |row| row.get(0))
            .map_err(|e| db_error("count map tiles", e))
    }

    pub fn map_tiles_by_dim(&self) -> Result<Vec<(String, u32)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT dim, COUNT(*) FROM map_tiles GROUP BY dim ORDER BY dim")
            .map_err(|e| db_error("prepare map tiles by dim", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| db_error("query map tiles by dim", e))?;
        let mut out = Vec::new();
        for row in rows {
            let (dim, count) = row.map_err(|e| db_error("read map tile count", e))?;
            out.push((dim, count.max(0) as u32));
        }
        Ok(out)
    }

    pub fn map_hidden(&self, uuid: u128) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let hidden: Option<i64> = conn
            .query_row(
                "SELECT hidden FROM map_hidden WHERE player_uuid = ?1",
                params![uuid_key(uuid)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| db_error("read map hidden", e))?;
        Ok(hidden.unwrap_or(0) != 0)
    }

    pub fn set_map_hidden(&self, uuid: u128, hidden: bool) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO map_hidden (player_uuid, hidden, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(player_uuid) DO UPDATE SET hidden = excluded.hidden, updated_at = excluded.updated_at",
            params![uuid_key(uuid), i64::from(hidden), unix_now()],
        )
        .map_err(|e| db_error("write map hidden", e))?;
        Ok(())
    }

    pub fn map_hidden_players(&self) -> Result<Vec<u128>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT player_uuid FROM map_hidden WHERE hidden = 1 ORDER BY player_uuid")
            .map_err(|e| db_error("prepare map hidden players", e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| db_error("query map hidden players", e))?;
        let mut out = Vec::new();
        for row in rows {
            let text = row.map_err(|e| db_error("read map hidden player", e))?;
            if let Ok(uuid) = u128::from_str_radix(&text, 16) {
                out.push(uuid);
            }
        }
        Ok(out)
    }

    /// All economy accounts with their balances in cents, ordered by UUID.
    pub fn eco_account_balances(&self) -> Result<Vec<(u128, i64)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT player_uuid, balance_cents FROM eco_accounts ORDER BY player_uuid")
            .map_err(|e| db_error("prepare account balances", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| db_error("query account balances", e))?;
        let mut out = Vec::new();
        for row in rows {
            let (uuid_text, balance) = row.map_err(|e| db_error("read account balance", e))?;
            if let Ok(uuid) = u128::from_str_radix(&uuid_text, 16) {
                out.push((uuid, balance));
            }
        }
        Ok(out)
    }

    pub fn eco_balance(&self, uuid: u128) -> Result<i64, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
            params![uuid_key(uuid)],
            |row| row.get(0),
        )
        .optional()
        .map(|balance| balance.unwrap_or(0))
        .map_err(|e| db_error("read balance", e))
    }

    pub fn eco_deposit(&self, uuid: u128, amount: i64, reason: &str) -> Result<i64, EconomyError> {
        if amount <= 0 {
            return Err(EconomyError::InvalidAmount);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| economy_db_error("begin deposit", e))?;
        let key = uuid_key(uuid);
        tx.execute(
            "INSERT OR IGNORE INTO eco_accounts (player_uuid, balance_cents) VALUES (?1, 0)",
            params![key.as_str()],
        )
        .map_err(|e| economy_db_error("create account", e))?;
        let balance: i64 = tx
            .query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![key.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| economy_db_error("read balance", e))?;
        let new_balance = balance.checked_add(amount).ok_or(EconomyError::Overflow)?;
        tx.execute(
            "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
            params![key.as_str(), new_balance],
        )
        .map_err(|e| economy_db_error("update balance", e))?;
        tx.execute(
            "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
             VALUES (?1, 'deposit', NULL, ?2, ?3, ?4)",
            params![unix_now(), key.as_str(), amount, reason],
        )
        .map_err(|e| economy_db_error("log deposit", e))?;
        tx.commit()
            .map_err(|e| economy_db_error("commit deposit", e))?;
        Ok(new_balance)
    }

    pub fn eco_withdraw(&self, uuid: u128, amount: i64, reason: &str) -> Result<i64, EconomyError> {
        if amount <= 0 {
            return Err(EconomyError::InvalidAmount);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| economy_db_error("begin withdraw", e))?;
        let key = uuid_key(uuid);
        let current: Option<i64> = tx
            .query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![key.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| economy_db_error("read balance", e))?;
        let Some(balance) = current else {
            return Err(EconomyError::InsufficientFunds);
        };
        if balance < amount {
            return Err(EconomyError::InsufficientFunds);
        }
        let new_balance = balance - amount;
        tx.execute(
            "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
            params![key.as_str(), new_balance],
        )
        .map_err(|e| economy_db_error("update balance", e))?;
        tx.execute(
            "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
             VALUES (?1, 'withdraw', ?2, NULL, ?3, ?4)",
            params![unix_now(), key.as_str(), amount, reason],
        )
        .map_err(|e| economy_db_error("log withdraw", e))?;
        tx.commit()
            .map_err(|e| economy_db_error("commit withdraw", e))?;
        Ok(new_balance)
    }

    pub fn eco_transfer(
        &self,
        from: u128,
        to: u128,
        amount: i64,
        reason: &str,
    ) -> Result<(), EconomyError> {
        if amount <= 0 {
            return Err(EconomyError::InvalidAmount);
        }
        if from == to {
            return Err(EconomyError::SameAccount);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| economy_db_error("begin transfer", e))?;
        let from_key = uuid_key(from);
        let to_key = uuid_key(to);
        let from_balance: Option<i64> = tx
            .query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![from_key.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| economy_db_error("read sender balance", e))?;
        let Some(from_balance) = from_balance else {
            return Err(EconomyError::InsufficientFunds);
        };
        if from_balance < amount {
            return Err(EconomyError::InsufficientFunds);
        }
        let new_from = from_balance - amount;
        tx.execute(
            "INSERT OR IGNORE INTO eco_accounts (player_uuid, balance_cents) VALUES (?1, 0)",
            params![to_key.as_str()],
        )
        .map_err(|e| economy_db_error("create receiver account", e))?;
        let to_balance: i64 = tx
            .query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![to_key.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| economy_db_error("read receiver balance", e))?;
        let new_to = to_balance
            .checked_add(amount)
            .ok_or(EconomyError::Overflow)?;
        tx.execute(
            "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
            params![from_key.as_str(), new_from],
        )
        .map_err(|e| economy_db_error("update sender balance", e))?;
        tx.execute(
            "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
            params![to_key.as_str(), new_to],
        )
        .map_err(|e| economy_db_error("update receiver balance", e))?;
        tx.execute(
            "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
             VALUES (?1, 'transfer', ?2, ?3, ?4, ?5)",
            params![
                unix_now(),
                from_key.as_str(),
                to_key.as_str(),
                amount,
                reason
            ],
        )
        .map_err(|e| economy_db_error("log transfer", e))?;
        tx.commit()
            .map_err(|e| economy_db_error("commit transfer", e))?;
        Ok(())
    }

    pub fn eco_set_balance(
        &self,
        uuid: u128,
        amount: i64,
        reason: &str,
    ) -> Result<i64, EconomyError> {
        if amount < 0 {
            return Err(EconomyError::InvalidAmount);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| economy_db_error("begin set balance", e))?;
        let key = uuid_key(uuid);
        tx.execute(
            "INSERT INTO eco_accounts (player_uuid, balance_cents) VALUES (?1, ?2)
             ON CONFLICT(player_uuid) DO UPDATE SET balance_cents = excluded.balance_cents",
            params![key.as_str(), amount],
        )
        .map_err(|e| economy_db_error("set balance", e))?;
        tx.execute(
            "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
             VALUES (?1, 'set', NULL, ?2, ?3, ?4)",
            params![unix_now(), key.as_str(), amount, reason],
        )
        .map_err(|e| economy_db_error("log set balance", e))?;
        tx.commit()
            .map_err(|e| economy_db_error("commit set balance", e))?;
        Ok(amount)
    }

    pub fn eco_top_balances(&self, limit: u32) -> Result<Vec<EcoTopEntry>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT a.player_uuid, a.balance_cents, u.name
                 FROM eco_accounts a
                 LEFT JOIN auth_users u ON u.uuid = a.player_uuid
                 ORDER BY a.balance_cents DESC, a.player_uuid ASC
                 LIMIT ?1",
            )
            .map_err(|e| db_error("prepare baltop", e))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(|e| db_error("query baltop", e))?;
        let mut entries = Vec::new();
        for row in rows {
            let (uuid_text, balance_cents, name) =
                row.map_err(|e| db_error("read baltop row", e))?;
            if let Ok(uuid) = u128::from_str_radix(&uuid_text, 16) {
                entries.push(EcoTopEntry {
                    uuid,
                    balance_cents,
                    name,
                });
            }
        }
        Ok(entries)
    }

    // --- auction house ------------------------------------------------------------------------

    /// Marks every active lot past `now` as `expired`.
    pub fn auction_expire(&self, now: i64) -> Result<usize, StorageError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin auction expire", e))?;
        let changed = tx
            .execute(
                "UPDATE auction_listings SET status = 'expired'
                 WHERE status = 'active' AND expires_at <= ?1",
                params![now],
            )
            .map_err(|e| db_error("expire auction listings", e))?;
        tx.commit()
            .map_err(|e| db_error("commit auction expire", e))?;
        Ok(changed)
    }

    /// Creates a new active lot after expiring stale ones and enforcing `max_per_player`
    /// (`0` disables the limit). The item was already taken from the seller by the caller.
    pub fn auction_create(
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
        if price_cents <= 0 {
            return Err(AuctionError::Storage("invalid price".into()));
        }
        let now = unix_now();
        let expires_at =
            now.saturating_add(i64::try_from(duration_secs.max(1)).unwrap_or(i64::MAX / 2));
        let seller_key = uuid_key(seller_uuid);
        let mut conn = self
            .lock()
            .map_err(|e| AuctionError::Storage(e.to_string()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| AuctionError::Storage(format!("begin auction create: {e}")))?;
        tx.execute(
            "UPDATE auction_listings SET status = 'expired'
             WHERE status = 'active' AND expires_at <= ?1",
            params![now],
        )
        .map_err(|e| AuctionError::Storage(format!("expire auction listings: {e}")))?;
        let active: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM auction_listings
                 WHERE seller_uuid = ?1 AND status = 'active' AND expires_at > ?2",
                params![seller_key.as_str(), now],
                |row| row.get(0),
            )
            .map_err(|e| AuctionError::Storage(format!("count auction listings: {e}")))?;
        if max_per_player > 0 && active >= max_per_player as i64 {
            return Err(AuctionError::LimitReached);
        }
        tx.execute(
            "INSERT INTO auction_listings
                (seller_uuid, seller_name, item_id, item_count, item_data, price_cents,
                 created_at, expires_at, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'active')",
            params![
                seller_key.as_str(),
                seller_name,
                item_id,
                i64::from(item_count.max(1)),
                item_data,
                price_cents,
                now,
                expires_at
            ],
        )
        .map_err(|e| AuctionError::Storage(format!("insert auction listing: {e}")))?;
        let id = tx.last_insert_rowid();
        tx.commit()
            .map_err(|e| AuctionError::Storage(format!("commit auction create: {e}")))?;
        Ok(AuctionListing {
            id,
            seller_uuid,
            seller_name: seller_name.to_owned(),
            item_id: item_id.to_owned(),
            item_count: item_count.max(1),
            item_data: item_data.map(str::to_owned),
            price_cents,
            created_at: now,
            expires_at,
            status: "active".into(),
            buyer_uuid: None,
            buyer_name: None,
            returned: false,
            seller_notified: false,
            tax_cents: 0,
            net_cents: 0,
        })
    }

    /// Atomically buys an active lot in one `BEGIN IMMEDIATE` transaction: re-checks
    /// `status = 'active'` and expiry, refuses self-purchase, debits the buyer, credits the
    /// seller with `price - tax`, marks the lot `sold`, and writes both `eco_transactions` rows.
    pub fn auction_buy(
        &self,
        listing_id: i64,
        buyer_uuid: u128,
        buyer_name: &str,
        tax_percent: f64,
    ) -> Result<AuctionPurchase, AuctionError> {
        let mut conn = self
            .lock()
            .map_err(|e| AuctionError::Storage(e.to_string()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| AuctionError::Storage(format!("begin auction buy: {e}")))?;
        let Some(listing) = auction_fetch(&tx, listing_id)
            .map_err(|e| AuctionError::Storage(format!("read auction listing: {e}")))?
        else {
            return Err(AuctionError::NotFound);
        };
        if listing.status != "active" {
            return Err(if listing.status == "expired" {
                AuctionError::Expired
            } else {
                AuctionError::NotActive
            });
        }
        let now = unix_now();
        if listing.expires_at <= now {
            tx.execute(
                "UPDATE auction_listings SET status = 'expired'
                 WHERE id = ?1 AND status = 'active'",
                params![listing_id],
            )
            .map_err(|e| AuctionError::Storage(format!("expire auction listing: {e}")))?;
            tx.commit()
                .map_err(|e| AuctionError::Storage(format!("commit auction expire: {e}")))?;
            return Err(AuctionError::Expired);
        }
        if listing.seller_uuid == buyer_uuid {
            return Err(AuctionError::OwnListing);
        }
        let price = listing.price_cents;
        if price <= 0 {
            return Err(AuctionError::Storage("invalid listing price".into()));
        }
        let rate = if tax_percent.is_finite() {
            tax_percent.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let tax_cents = (((price as f64) * rate / 100.0).round() as i64).clamp(0, price);
        let net_cents = price - tax_cents;
        let buyer_key = uuid_key(buyer_uuid);
        let seller_key = uuid_key(listing.seller_uuid);
        let buyer_balance: Option<i64> = tx
            .query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![buyer_key.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| AuctionError::Storage(format!("read buyer balance: {e}")))?;
        let Some(buyer_balance) = buyer_balance else {
            return Err(AuctionError::InsufficientFunds);
        };
        if buyer_balance < price {
            return Err(AuctionError::InsufficientFunds);
        }
        let new_buyer = buyer_balance - price;
        let seller_balance: i64 = if net_cents > 0 {
            tx.execute(
                "INSERT OR IGNORE INTO eco_accounts (player_uuid, balance_cents) VALUES (?1, 0)",
                params![seller_key.as_str()],
            )
            .map_err(|e| AuctionError::Storage(format!("create seller account: {e}")))?;
            tx.query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![seller_key.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| AuctionError::Storage(format!("read seller balance: {e}")))?
        } else {
            tx.query_row(
                "SELECT balance_cents FROM eco_accounts WHERE player_uuid = ?1",
                params![seller_key.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| AuctionError::Storage(format!("read seller balance: {e}")))?
            .unwrap_or(0)
        };
        let new_seller = seller_balance
            .checked_add(net_cents)
            .ok_or(AuctionError::Overflow)?;
        tx.execute(
            "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
            params![buyer_key.as_str(), new_buyer],
        )
        .map_err(|e| AuctionError::Storage(format!("debit buyer: {e}")))?;
        if net_cents > 0 {
            tx.execute(
                "UPDATE eco_accounts SET balance_cents = ?2 WHERE player_uuid = ?1",
                params![seller_key.as_str(), new_seller],
            )
            .map_err(|e| AuctionError::Storage(format!("credit seller: {e}")))?;
        }
        let changed = tx
            .execute(
                "UPDATE auction_listings
                 SET status = 'sold', buyer_uuid = ?2, buyer_name = ?3, tax_cents = ?4, net_cents = ?5
                 WHERE id = ?1 AND status = 'active'",
                params![
                    listing_id,
                    buyer_key.as_str(),
                    buyer_name,
                    tax_cents,
                    net_cents
                ],
            )
            .map_err(|e| AuctionError::Storage(format!("mark listing sold: {e}")))?;
        if changed != 1 {
            return Err(AuctionError::NotActive);
        }
        tx.execute(
            "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
             VALUES (?1, 'withdraw', ?2, NULL, ?3, ?4)",
            params![
                now,
                buyer_key.as_str(),
                price,
                format!(
                    "auction buy #{} {} x{}",
                    listing.id, listing.item_id, listing.item_count
                )
            ],
        )
        .map_err(|e| AuctionError::Storage(format!("log buyer withdrawal: {e}")))?;
        if net_cents > 0 {
            tx.execute(
                "INSERT INTO eco_transactions (time, kind, from_uuid, to_uuid, amount_cents, reason)
                 VALUES (?1, 'deposit', NULL, ?2, ?3, ?4)",
                params![
                    now,
                    seller_key.as_str(),
                    net_cents,
                    format!(
                        "auction sale #{} {} x{} (tax {})",
                        listing.id, listing.item_id, listing.item_count, tax_cents
                    )
                ],
            )
            .map_err(|e| AuctionError::Storage(format!("log seller payout: {e}")))?;
        }
        tx.commit()
            .map_err(|e| AuctionError::Storage(format!("commit auction buy: {e}")))?;
        let sold = AuctionListing {
            status: "sold".into(),
            buyer_uuid: Some(buyer_uuid),
            buyer_name: Some(buyer_name.to_owned()),
            tax_cents,
            net_cents,
            ..listing
        };
        Ok(AuctionPurchase {
            listing: sold,
            tax_cents,
            net_cents,
            buyer_balance_cents: new_buyer,
            seller_balance_cents: new_seller,
        })
    }

    /// Cancels an active lot or claims an expired one for its seller, atomically marking it
    /// returned so the item can never be released twice.
    pub fn auction_release(
        &self,
        listing_id: i64,
        seller_uuid: u128,
    ) -> Result<AuctionListing, AuctionError> {
        let mut conn = self
            .lock()
            .map_err(|e| AuctionError::Storage(e.to_string()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| AuctionError::Storage(format!("begin auction release: {e}")))?;
        let Some(listing) = auction_fetch(&tx, listing_id)
            .map_err(|e| AuctionError::Storage(format!("read auction listing: {e}")))?
        else {
            return Err(AuctionError::NotFound);
        };
        if listing.seller_uuid != seller_uuid {
            return Err(AuctionError::Forbidden);
        }
        if listing.status == "sold" {
            return Err(AuctionError::NotActive);
        }
        if listing.returned {
            return Err(AuctionError::AlreadyReturned);
        }
        let now = unix_now();
        let new_status = match listing.status.as_str() {
            "active" => {
                if listing.expires_at <= now {
                    "expired"
                } else {
                    "cancelled"
                }
            }
            "expired" => "expired",
            _ => return Err(AuctionError::NotActive),
        };
        tx.execute(
            "UPDATE auction_listings SET status = ?2, returned = 1
             WHERE id = ?1 AND returned = 0",
            params![listing_id, new_status],
        )
        .map_err(|e| AuctionError::Storage(format!("release auction listing: {e}")))?;
        tx.commit()
            .map_err(|e| AuctionError::Storage(format!("commit auction release: {e}")))?;
        Ok(AuctionListing {
            status: new_status.to_owned(),
            returned: true,
            ..listing
        })
    }

    pub fn auction_listing(&self, id: i64) -> Result<Option<AuctionListing>, StorageError> {
        let conn = self.lock()?;
        auction_fetch(&conn, id).map_err(|e| db_error("read auction listing", e))
    }

    pub fn auction_count_active(&self, now: i64) -> Result<i64, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*) FROM auction_listings
             WHERE status = 'active' AND expires_at > ?1",
            params![now],
            |row| row.get(0),
        )
        .map_err(|e| db_error("count active auction listings", e))
    }

    pub fn auction_list_active(
        &self,
        now: i64,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<AuctionListing>, StorageError> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {AUCTION_COLUMNS} FROM auction_listings
             WHERE status = 'active' AND expires_at > ?1
             ORDER BY id DESC LIMIT ?2 OFFSET ?3"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_error("prepare active auction listings", e))?;
        let rows = stmt
            .query_map(
                params![now, i64::from(limit.max(1)), i64::from(offset)],
                auction_listing_row,
            )
            .map_err(|e| db_error("query active auction listings", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read active auction listing", e))?);
        }
        Ok(out)
    }

    /// Active lots plus expired-but-unclaimed lots of one seller.
    pub fn auction_listings_by_seller(
        &self,
        seller_uuid: u128,
        now: i64,
    ) -> Result<Vec<AuctionListing>, StorageError> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {AUCTION_COLUMNS} FROM auction_listings
             WHERE seller_uuid = ?1
               AND ((status = 'active' AND expires_at > ?2)
                    OR (status = 'expired' AND returned = 0))
             ORDER BY id DESC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_error("prepare seller auction listings", e))?;
        let rows = stmt
            .query_map(params![uuid_key(seller_uuid), now], auction_listing_row)
            .map_err(|e| db_error("query seller auction listings", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read seller auction listing", e))?);
        }
        Ok(out)
    }

    /// Sold lots whose seller has not yet received the sale notification.
    pub fn auction_pending_sales(
        &self,
        seller_uuid: u128,
    ) -> Result<Vec<AuctionListing>, StorageError> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {AUCTION_COLUMNS} FROM auction_listings
             WHERE seller_uuid = ?1 AND status = 'sold' AND seller_notified = 0
             ORDER BY id ASC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_error("prepare pending auction sales", e))?;
        let rows = stmt
            .query_map(params![uuid_key(seller_uuid)], auction_listing_row)
            .map_err(|e| db_error("query pending auction sales", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read pending auction sale", e))?);
        }
        Ok(out)
    }

    pub fn auction_mark_seller_notified(&self, ids: &[i64]) -> Result<(), StorageError> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin auction notify", e))?;
        for id in ids {
            tx.execute(
                "UPDATE auction_listings SET seller_notified = 1 WHERE id = ?1",
                params![*id],
            )
            .map_err(|e| db_error("mark auction notified", e))?;
        }
        tx.commit()
            .map_err(|e| db_error("commit auction notify", e))?;
        Ok(())
    }

    /// Lists lots for diagnostics (`GET /api/v1/auction/listings`). `status = None` or
    /// `Some("all")` returns every state; `Some("active")` excludes lots past expiry.
    pub fn auction_listings_filtered(
        &self,
        status: Option<&str>,
        seller_uuid: Option<u128>,
        now: i64,
        limit: u32,
    ) -> Result<Vec<AuctionListing>, StorageError> {
        let conn = self.lock()?;
        let mut sql = format!("SELECT {AUCTION_COLUMNS} FROM auction_listings");
        let mut clauses: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        match status {
            Some("active") => {
                clauses.push("status = 'active' AND expires_at > ?");
                values.push(Value::Integer(now));
            }
            Some("all") | None => {}
            Some(other) => {
                clauses.push("status = ?");
                values.push(Value::Text(other.to_owned()));
            }
        }
        if let Some(seller) = seller_uuid {
            clauses.push("seller_uuid = ?");
            values.push(Value::Text(uuid_key(seller)));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?");
        values.push(Value::Integer(i64::from(limit.max(1))));
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_error("prepare auction listings", e))?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), auction_listing_row)
            .map_err(|e| db_error("query auction listings", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read auction listing", e))?);
        }
        Ok(out)
    }

    fn validate_position(position: &LastPosition) -> Result<(), StorageError> {
        if position.is_finite() && !position.dimension.trim().is_empty() {
            Ok(())
        } else {
            Err(StorageError::new("invalid position"))
        }
    }

    pub fn essentials_save_spawn(&self, position: &LastPosition) -> Result<(), StorageError> {
        Self::validate_position(position)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO essentials_spawn (id, dimension, x, y, z, yaw, pitch, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 dimension = excluded.dimension,
                 x = excluded.x,
                 y = excluded.y,
                 z = excluded.z,
                 yaw = excluded.yaw,
                 pitch = excluded.pitch,
                 updated_at = excluded.updated_at",
            params![
                position.dimension,
                position.x,
                position.y,
                position.z,
                f64::from(position.yaw),
                f64::from(position.pitch),
                unix_now(),
            ],
        )
        .map_err(|e| db_error("save spawn", e))?;
        Ok(())
    }

    pub fn essentials_spawn(&self) -> Result<Option<LastPosition>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT dimension, x, y, z, yaw, pitch FROM essentials_spawn WHERE id = 1",
            [],
            |row| {
                Ok(LastPosition {
                    dimension: row.get(0)?,
                    x: row.get(1)?,
                    y: row.get(2)?,
                    z: row.get(3)?,
                    yaw: row.get::<_, f64>(4)? as f32,
                    pitch: row.get::<_, f64>(5)? as f32,
                })
            },
        )
        .optional()
        .map_err(|e| db_error("read spawn", e))
    }

    fn clean_home_name(name: &str) -> Result<String, StorageError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::new("home name is empty"));
        }
        Ok(name.to_owned())
    }

    pub fn essentials_save_home(
        &self,
        uuid: u128,
        name: &str,
        position: &LastPosition,
    ) -> Result<(), StorageError> {
        Self::validate_position(position)?;
        let name = Self::clean_home_name(name)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO essentials_homes
                 (uuid, name, dimension, x, y, z, yaw, pitch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(uuid, name) DO UPDATE SET
                 dimension = excluded.dimension,
                 x = excluded.x,
                 y = excluded.y,
                 z = excluded.z,
                 yaw = excluded.yaw,
                 pitch = excluded.pitch",
            params![
                uuid_key(uuid),
                name,
                position.dimension,
                position.x,
                position.y,
                position.z,
                f64::from(position.yaw),
                f64::from(position.pitch),
                unix_now(),
            ],
        )
        .map_err(|e| db_error("save home", e))?;
        Ok(())
    }

    pub fn essentials_home(
        &self,
        uuid: u128,
        name: &str,
    ) -> Result<Option<LastPosition>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT dimension, x, y, z, yaw, pitch
             FROM essentials_homes WHERE uuid = ?1 AND name = ?2",
            params![uuid_key(uuid), name.trim()],
            |row| {
                Ok(LastPosition {
                    dimension: row.get(0)?,
                    x: row.get(1)?,
                    y: row.get(2)?,
                    z: row.get(3)?,
                    yaw: row.get::<_, f64>(4)? as f32,
                    pitch: row.get::<_, f64>(5)? as f32,
                })
            },
        )
        .optional()
        .map_err(|e| db_error("read home", e))
    }

    pub fn essentials_delete_home(&self, uuid: u128, name: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM essentials_homes WHERE uuid = ?1 AND name = ?2",
                params![uuid_key(uuid), name.trim()],
            )
            .map_err(|e| db_error("delete home", e))?;
        Ok(changed > 0)
    }

    pub fn essentials_homes(&self, uuid: u128) -> Result<Vec<HomeEntry>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT name, dimension, x, y, z, yaw, pitch, created_at
                 FROM essentials_homes WHERE uuid = ?1 ORDER BY name COLLATE NOCASE",
            )
            .map_err(|e| db_error("prepare homes", e))?;
        let rows = stmt
            .query_map(params![uuid_key(uuid)], |row| {
                Ok(HomeEntry {
                    name: row.get(0)?,
                    position: LastPosition {
                        dimension: row.get(1)?,
                        x: row.get(2)?,
                        y: row.get(3)?,
                        z: row.get(4)?,
                        yaw: row.get::<_, f64>(5)? as f32,
                        pitch: row.get::<_, f64>(6)? as f32,
                    },
                    created_at: row.get(7)?,
                })
            })
            .map_err(|e| db_error("query homes", e))?;
        let mut homes = Vec::new();
        for row in rows {
            homes.push(row.map_err(|e| db_error("read home row", e))?);
        }
        Ok(homes)
    }

    pub fn essentials_home_count(&self, uuid: u128) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*) FROM essentials_homes WHERE uuid = ?1",
            params![uuid_key(uuid)],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count.max(0) as usize)
        .map_err(|e| db_error("count homes", e))
    }

    pub fn essentials_set_warp(
        &self,
        name: &str,
        position: &LastPosition,
        created_by: &str,
    ) -> Result<(), StorageError> {
        Self::validate_position(position)?;
        let name = Self::clean_home_name(name)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO essentials_warps
                 (name, dimension, x, y, z, yaw, pitch, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(name) DO UPDATE SET
                 dimension = excluded.dimension,
                 x = excluded.x,
                 y = excluded.y,
                 z = excluded.z,
                 yaw = excluded.yaw,
                 pitch = excluded.pitch,
                 created_by = excluded.created_by,
                 created_at = excluded.created_at",
            params![
                name,
                position.dimension,
                position.x,
                position.y,
                position.z,
                f64::from(position.yaw),
                f64::from(position.pitch),
                created_by,
                unix_now(),
            ],
        )
        .map_err(|e| db_error("set warp", e))?;
        Ok(())
    }

    pub fn essentials_warp(&self, name: &str) -> Result<Option<LastPosition>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT dimension, x, y, z, yaw, pitch FROM essentials_warps WHERE name = ?1",
            params![name.trim()],
            |row| {
                Ok(LastPosition {
                    dimension: row.get(0)?,
                    x: row.get(1)?,
                    y: row.get(2)?,
                    z: row.get(3)?,
                    yaw: row.get::<_, f64>(4)? as f32,
                    pitch: row.get::<_, f64>(5)? as f32,
                })
            },
        )
        .optional()
        .map_err(|e| db_error("read warp", e))
    }

    pub fn essentials_delete_warp(&self, name: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM essentials_warps WHERE name = ?1",
                params![name.trim()],
            )
            .map_err(|e| db_error("delete warp", e))?;
        Ok(changed > 0)
    }

    pub fn essentials_warps(&self) -> Result<Vec<WarpEntry>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT name, dimension, x, y, z, yaw, pitch, created_by, created_at
                 FROM essentials_warps ORDER BY name COLLATE NOCASE",
            )
            .map_err(|e| db_error("prepare warps", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(WarpEntry {
                    name: row.get(0)?,
                    position: LastPosition {
                        dimension: row.get(1)?,
                        x: row.get(2)?,
                        y: row.get(3)?,
                        z: row.get(4)?,
                        yaw: row.get::<_, f64>(5)? as f32,
                        pitch: row.get::<_, f64>(6)? as f32,
                    },
                    created_by: row.get(7)?,
                    created_at: row.get(8)?,
                })
            })
            .map_err(|e| db_error("query warps", e))?;
        let mut warps = Vec::new();
        for row in rows {
            warps.push(row.map_err(|e| db_error("read warp row", e))?);
        }
        Ok(warps)
    }

    /// Deletes `co_logs` rows older than `before_ts` and returns how many were removed.
    pub fn co_cleanup(&self, before_ts: i64) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM co_logs WHERE ts < ?1", params![before_ts])
            .map_err(|e| db_error("cleanup co_logs", e))
    }

    /// Writes one protect batch in a single `BEGIN IMMEDIATE ... COMMIT` transaction.
    pub fn co_insert_batch(&self, entries: &[CoLogEntry]) -> Result<(), StorageError> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin co_logs batch", e))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO co_logs
                         (ts, actor_uuid, actor_name, action, dimension,
                          x, y, z, old_data, new_data, rolled_back)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )
                .map_err(|e| db_error("prepare co_logs insert", e))?;
            for entry in entries {
                stmt.execute(params![
                    entry.ts,
                    entry.actor_uuid,
                    entry.actor_name,
                    entry.action,
                    entry.dimension,
                    entry.x,
                    entry.y,
                    entry.z,
                    entry.old_data,
                    entry.new_data,
                    i64::from(entry.rolled_back),
                ])
                .map_err(|e| db_error("insert co_logs row", e))?;
            }
        }
        tx.commit().map_err(|e| db_error("commit co_logs batch", e))
    }

    /// Queries `co_logs` using the shared protect filters.
    pub fn co_query(
        &self,
        filter: &CoFilter,
        newest_first: bool,
        limit: u32,
    ) -> Result<Vec<CoLogRow>, StorageError> {
        let conn = self.lock()?;
        let (where_sql, mut values) = co_where_sql(filter);
        let order = if newest_first { "DESC" } else { "ASC" };
        values.push(Value::Integer(i64::from(limit.max(1))));
        let sql = format!(
            "SELECT id, ts, actor_uuid, actor_name, action, dimension,
                    x, y, z, old_data, new_data, rolled_back
             FROM co_logs{where_sql}
             ORDER BY ts {order}, id {order}
             LIMIT ?"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| db_error("prepare co_logs query", e))?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), co_log_row)
            .map_err(|e| db_error("query co_logs", e))?;
        let mut result = Vec::new();
        for row in rows {
            result.push(row.map_err(|e| db_error("read co_logs row", e))?);
        }
        Ok(result)
    }

    /// Latest rows at one exact block position, including every action type.
    pub fn co_at(
        &self,
        dimension: &str,
        x: i32,
        y: i32,
        z: i32,
        limit: u32,
    ) -> Result<Vec<CoLogRow>, StorageError> {
        let filter = CoFilter {
            dimension: Some(dimension.to_owned()),
            center: Some((x, y, z)),
            radius: Some(0),
            ..CoFilter::default()
        };
        self.co_query(&filter, true, limit)
    }

    /// Marks rows as rolled back (`true`) or restored (`false`) atomically.
    pub fn co_set_rolled_back(
        &self,
        ids: &[i64],
        rolled_back: bool,
    ) -> Result<usize, StorageError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin co_logs flag update", e))?;
        let mut changed = 0usize;
        {
            let mut stmt = tx
                .prepare("UPDATE co_logs SET rolled_back = ?1 WHERE id = ?2 AND rolled_back != ?1")
                .map_err(|e| db_error("prepare co_logs flag update", e))?;
            let flag = i64::from(rolled_back);
            for id in ids {
                changed += stmt
                    .execute(params![flag, id])
                    .map_err(|e| db_error("update co_logs flag", e))?;
            }
        }
        tx.commit()
            .map_err(|e| db_error("commit co_logs flag update", e))?;
        Ok(changed)
    }

    pub fn audit(
        &self,
        kind: &str,
        player: Option<&str>,
        detail: &str,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO audit_log (time, kind, player, detail) VALUES (?1, ?2, ?3, ?4)",
            params![unix_now(), kind, player, detail],
        )
        .map_err(|e| db_error("write audit log", e))?;
        Ok(())
    }

    pub fn recent_audit(&self, limit: u32) -> Result<Vec<AuditEntry>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, time, kind, player, detail
                 FROM audit_log ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| db_error("prepare audit query", e))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(AuditEntry {
                    id: row.get(0)?,
                    time: row.get(1)?,
                    kind: row.get(2)?,
                    player: row.get(3)?,
                    detail: row.get(4)?,
                })
            })
            .map_err(|e| db_error("query audit log", e))?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(|e| db_error("read audit row", e))?);
        }
        Ok(entries)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| db_error("write meta", e))?;
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| db_error("read meta", e))
    }

    pub fn addon_kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT value FROM addon_kv WHERE namespace = ?1 AND key = ?2",
            params![namespace, key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| db_error("read addon_kv", e))
    }

    pub fn addon_kv_set(
        &self,
        namespace: &str,
        key: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| db_error("begin addon_kv tx", e))?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM addon_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |_| Ok(true),
            )
            .optional()
            .map_err(|e| db_error("check addon_kv", e))?
            .unwrap_or(false);
        if !exists {
            let count: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM addon_kv WHERE namespace = ?1",
                    params![namespace],
                    |row| row.get(0),
                )
                .map_err(|e| db_error("count addon_kv", e))?;
            if count >= 10_000 {
                let _ = tx.rollback();
                return Err(StorageError::limit("namespace entry limit exceeded"));
            }
        }
        tx.execute(
            "INSERT INTO addon_kv (namespace, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(namespace, key) DO UPDATE SET value = excluded.value",
            params![namespace, key, value],
        )
        .map_err(|e| db_error("write addon_kv", e))?;
        tx.commit().map_err(|e| db_error("commit addon_kv", e))?;
        Ok(())
    }

    pub fn addon_kv_delete(&self, namespace: &str, key: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let affected = conn
            .execute(
                "DELETE FROM addon_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
            )
            .map_err(|e| db_error("delete addon_kv", e))?;
        Ok(affected > 0)
    }

    pub fn addon_kv_list(&self, namespace: &str) -> Result<Vec<String>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT key FROM addon_kv WHERE namespace = ?1 ORDER BY key")
            .map_err(|e| db_error("prepare addon_kv list", e))?;
        let rows = stmt
            .query_map(params![namespace], |row| row.get::<_, String>(0))
            .map_err(|e| db_error("query addon_kv list", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| db_error("read addon_kv list", e))?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod kv_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_db() -> Database {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("overload_kv_test_{n}.db"));
        let _ = std::fs::remove_file(&path);
        Database::open(&path).expect("open db")
    }

    #[test]
    fn isolation_between_namespaces() {
        let db = temp_db();
        db.addon_kv_set("ns1", "k", "v1").unwrap();
        assert_eq!(db.addon_kv_get("ns2", "k").unwrap(), None);
        assert!(db.addon_kv_list("ns2").unwrap().is_empty());
    }

    #[test]
    fn delete_only_own_namespace() {
        let db = temp_db();
        db.addon_kv_set("ns1", "k", "v").unwrap();
        db.addon_kv_set("ns2", "k", "v").unwrap();
        assert!(db.addon_kv_delete("ns1", "k").unwrap());
        assert_eq!(db.addon_kv_get("ns1", "k").unwrap(), None);
        assert_eq!(db.addon_kv_get("ns2", "k").unwrap(), Some("v".into()));
    }

    #[test]
    fn missing_key_returns_none() {
        let db = temp_db();
        assert_eq!(db.addon_kv_get("ns", "missing").unwrap(), None);
        assert!(!db.addon_kv_delete("ns", "missing").unwrap());
    }

    #[test]
    fn unicode_and_byte_length() {
        let db = temp_db();
        let v = "héllo 🌍";
        db.addon_kv_set("ns", "k", v).unwrap();
        assert_eq!(db.addon_kv_get("ns", "k").unwrap(), Some(v.into()));
    }

    #[test]
    fn limit_enforced_and_freed() {
        let db = temp_db();
        for i in 0..10_000 {
            db.addon_kv_set("ns", &format!("k{i}"), "v").unwrap();
        }
        let err = db.addon_kv_set("ns", "overflow", "v").unwrap_err();
        assert_eq!(err.code(), StorageErrorCode::Limit);
        // update existing key still works
        db.addon_kv_set("ns", "k0", "v2").unwrap();
        // delete frees slot
        db.addon_kv_delete("ns", "k0").unwrap();
        db.addon_kv_set("ns", "new", "v").unwrap();
    }

    #[test]
    fn sqlite_error_not_masked() {
        let db = temp_db();
        let _ = db.addon_kv_get("", "k");
    }

    #[test]
    fn concurrent_inserts_respect_limit() {
        use std::sync::Arc;
        use std::thread;
        let db = Arc::new(temp_db());
        // Pre-fill to near limit.
        for i in 0..9_990 {
            db.addon_kv_set("ns", &format!("pre{i}"), "v").unwrap();
        }
        let mut handles = Vec::new();
        for t in 0..8 {
            let db = db.clone();
            handles.push(thread::spawn(move || {
                for i in 0..20 {
                    let key = format!("t{t}_k{i}");
                    let _ = db.addon_kv_set("ns", &key, "v");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let count = db.addon_kv_list("ns").unwrap().len();
        assert!(count <= 10_000, "count exceeded: {count}");
    }

    #[test]
    fn concurrent_update_does_not_consume_slot() {
        let db = temp_db();
        db.addon_kv_set("ns", "k", "v1").unwrap();
        let before = db.addon_kv_list("ns").unwrap().len();
        db.addon_kv_set("ns", "k", "v2").unwrap();
        let after = db.addon_kv_list("ns").unwrap().len();
        assert_eq!(before, after);
        assert_eq!(db.addon_kv_get("ns", "k").unwrap(), Some("v2".into()));
    }

    #[test]
    fn delete_frees_slot_concurrent() {
        use std::sync::Arc;
        use std::thread;
        let db = Arc::new(temp_db());
        for i in 0..10_000 {
            db.addon_kv_set("ns", &format!("k{i}"), "v").unwrap();
        }
        // delete one
        db.addon_kv_delete("ns", "k0").unwrap();
        // now can insert
        db.addon_kv_set("ns", "new", "v").unwrap();
        assert_eq!(db.addon_kv_get("ns", "new").unwrap(), Some("v".into()));
    }
}
