//! SQLite storage owned by the API and used by `auth` for accounts and the audit log.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};

/// Text key for a player's UUID (32 lowercase hex digits).
pub fn uuid_key(uuid: u128) -> String {
    format!("{uuid:032x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError(String);

impl StorageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageError {}

fn db_error(context: &str, error: rusqlite::Error) -> StorageError {
    StorageError::new(format!("{context}: {error}"))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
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
        let conn = Connection::open(path)
            .map_err(|e| db_error(&format!("open {}", path.display()), e))?;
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
             CREATE TABLE IF NOT EXISTS player_last_pos (
                 uuid       TEXT PRIMARY KEY NOT NULL,
                 dimension  TEXT NOT NULL,
                 x          REAL NOT NULL,
                 y          REAL NOT NULL,
                 z          REAL NOT NULL,
                 yaw        REAL NOT NULL,
                 pitch      REAL NOT NULL,
                 updated_at INTEGER NOT NULL
             );",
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
    pub fn save_last_position(&self, uuid: u128, position: &LastPosition) -> Result<(), StorageError> {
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
}
