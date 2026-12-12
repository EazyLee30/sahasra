//! SQLite WAL-backed [`VaultStore`], Session Resume checkpoints, and [`SqliteAuditSink`].

use std::fmt;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use sahasra_core::{
    ApiTokenRecord, AuditRecord, AuditSink, BrowserEngine, CloudNodeSpec, EnclaveConfig,
    EngineMode, HandId, HandKind, HandState, HandSummary, InteractionMode, RbacRole, SahasraError,
    SahasraResult, SwarmRunStatus,
};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, SqliteConnection, SqlitePool};
use tokio::sync::Mutex;
use tracing::debug;

use crate::audit_export::{GENESIS_PREV_HASH, SignedAuditEntry, sign_audit_entry};
use crate::schema;

const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
const DEFAULT_POOL_MAX_CONNECTIONS: u32 = 5;

/// Persisted Session Resume checkpoint for a hibernated or migrating Hand.
///
/// [`fmt::Debug`] intentionally redacts `cookies` and `local_storage` so session
/// tokens are never leaked into structured logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub hand_id: HandId,
    pub enclave: String,
    pub url: String,
    pub cookies: serde_json::Value,
    pub local_storage: serde_json::Value,
    pub metadata: serde_json::Value,
    pub saved_at: DateTime<Utc>,
}

impl SessionCheckpoint {
    /// Creates a new [`SessionCheckpoint`] stamped with the current UTC timestamp.
    pub fn new(
        hand_id: impl Into<HandId>,
        enclave: impl Into<String>,
        url: impl Into<String>,
        cookies: serde_json::Value,
        local_storage: serde_json::Value,
        metadata: serde_json::Value,
    ) -> Self {
        Self {
            hand_id: hand_id.into(),
            enclave: enclave.into(),
            url: url.into(),
            cookies,
            local_storage,
            metadata,
            saved_at: Utc::now(),
        }
    }
}

impl fmt::Debug for SessionCheckpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCheckpoint")
            .field("hand_id", &self.hand_id)
            .field("enclave", &self.enclave)
            .field("url", &self.url)
            .field("cookies", &"<redacted>")
            .field("local_storage", &"<redacted>")
            .field("metadata", &self.metadata)
            .field("saved_at", &self.saved_at)
            .finish()
    }
}

/// Async SQLite WAL state store shared across `sahasrad` and `sahasra-runtime`.
#[derive(Debug, Clone)]
pub struct VaultStore {
    pool: SqlitePool,
    audit_write_lock: Arc<Mutex<()>>,
}

impl VaultStore {
    /// Opens or initializes a file-backed SQLite WAL vault at `path`.
    ///
    /// Missing parent directories are created with `0700` permissions on Unix,
    /// the database file (and WAL/SHM sidecars if present) are restricted to `0600`,
    /// SQLite PRAGMAs are configured, and embedded migrations are executed idempotently.
    pub async fn open(path: &Path) -> SahasraResult<Self> {
        ensure_parent_dir(path)?;
        ensure_db_file_with_strict_perms(path)?;

        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(SQLITE_BUSY_TIMEOUT);

        let pool = SqlitePoolOptions::new()
            .max_connections(DEFAULT_POOL_MAX_CONNECTIONS)
            .connect_with(options)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to open SQLite vault at `{}`: {err}",
                    path.display()
                ))
            })?;

        schema::run_migrations(&pool).await?;
        harden_db_file_permissions(path)?;

        debug!(path = %path.display(), "opened Sahasra SQLite WAL vault");
        Ok(Self {
            pool,
            audit_write_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Opens an isolated in-memory SQLite vault for fast unit and integration tests.
    pub async fn open_in_memory() -> SahasraResult<Self> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(SQLITE_BUSY_TIMEOUT);

        // Keep a single persistent connection so the anonymous `:memory:` database
        // retains its schema and rows across all queries for the store's lifetime.
        let pool = SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to open in-memory SQLite vault: {err}"))
            })?;

        schema::run_migrations(&pool).await?;
        Ok(Self {
            pool,
            audit_write_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Returns a reference to the underlying [`SqlitePool`].
    pub const fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Returns a [`SqliteAuditSink`] backed by this [`VaultStore`].
    pub fn audit_sink(&self) -> SqliteAuditSink {
        SqliteAuditSink::new(self.clone())
    }

    /// Queries the active SQLite `PRAGMA journal_mode` (e.g. `"wal"` for file-backed vaults).
    pub async fn journal_mode(&self) -> SahasraResult<String> {
        let row = sqlx::query("PRAGMA journal_mode;")
            .fetch_one(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to query SQLite journal_mode: {err}"))
            })?;
        row.try_get::<String, _>(0).map_err(|err| {
            SahasraError::VaultError(format!("failed to decode SQLite journal_mode: {err}"))
        })
    }

    /// Gracefully checkpoints the WAL (when file-backed) and closes all pooled SQLite connections.
    pub async fn close(&self) {
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
            .execute(&self.pool)
            .await;
        self.pool.close().await;
    }

    // -------------------------------------------------------------------------
    // Enclave CRUD
    // -------------------------------------------------------------------------

    /// Validates and inserts or updates an [`EnclaveConfig`].
    pub async fn upsert_enclave(&self, config: &EnclaveConfig) -> SahasraResult<()> {
        config.validate()?;
        let config_toml = config.to_toml_string()?;
        let policy_mode = config.policy.mode.as_str();
        let now = format_timestamp(Utc::now());

        sqlx::query(
            "\
INSERT INTO enclaves (name, config_toml, policy_mode, created_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?4)
ON CONFLICT(name) DO UPDATE SET
    config_toml = excluded.config_toml,
    policy_mode = excluded.policy_mode,
    updated_at = excluded.updated_at",
        )
        .bind(&config.enclave.name)
        .bind(&config_toml)
        .bind(policy_mode)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to upsert enclave `{}`: {err}",
                config.enclave.name
            ))
        })?;

        Ok(())
    }

    /// Fetches a persisted [`EnclaveConfig`] by enclave name.
    pub async fn get_enclave(&self, name: &str) -> SahasraResult<Option<EnclaveConfig>> {
        let row = sqlx::query("SELECT config_toml FROM enclaves WHERE name = ?1")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to fetch enclave `{name}`: {err}"))
            })?;

        let Some(row) = row else {
            return Ok(None);
        };

        let raw_toml: String = row.try_get("config_toml").map_err(|err| {
            SahasraError::VaultError(format!("failed to decode enclave `{name}` row: {err}"))
        })?;

        let parsed = EnclaveConfig::from_toml_str(&raw_toml).map_err(|err| {
            SahasraError::VaultError(format!("stored enclave `{name}` TOML is invalid: {err}"))
        })?;

        Ok(Some(parsed))
    }

    /// Lists all persisted [`EnclaveConfig`] entries ordered alphabetically by name.
    pub async fn list_enclaves(&self) -> SahasraResult<Vec<EnclaveConfig>> {
        let rows = sqlx::query("SELECT name, config_toml FROM enclaves ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|err| SahasraError::VaultError(format!("failed to list enclaves: {err}")))?;

        let mut enclaves = Vec::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name").map_err(|err| {
                SahasraError::VaultError(format!("failed to decode enclave name: {err}"))
            })?;
            let raw_toml: String = row.try_get("config_toml").map_err(|err| {
                SahasraError::VaultError(format!("failed to decode enclave `{name}` TOML: {err}"))
            })?;
            let parsed = EnclaveConfig::from_toml_str(&raw_toml).map_err(|err| {
                SahasraError::VaultError(format!("stored enclave `{name}` TOML is invalid: {err}"))
            })?;
            enclaves.push(parsed);
        }

        Ok(enclaves)
    }

    /// Deletes an enclave by name, returning `true` if a record was removed.
    pub async fn delete_enclave(&self, name: &str) -> SahasraResult<bool> {
        let result = sqlx::query("DELETE FROM enclaves WHERE name = ?1")
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to delete enclave `{name}`: {err}"))
            })?;

        Ok(result.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Hand persistence
    // -------------------------------------------------------------------------

    /// Inserts or updates a [`HandSummary`] record.
    pub async fn upsert_hand(&self, hand: &HandSummary) -> SahasraResult<()> {
        let mut conn = self.pool.acquire().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to acquire hand connection: {err}"))
        })?;
        Self::write_hand(&mut conn, hand).await?;
        Ok(())
    }

    /// Commits a Hand and its session checkpoint together. A missing checkpoint removes
    /// the previous one. An older update leaves both rows intact.
    pub async fn commit_hand_session(
        &self,
        hand: &HandSummary,
        checkpoint: Option<&SessionCheckpoint>,
    ) -> SahasraResult<()> {
        if checkpoint.is_some_and(|cp| cp.hand_id != hand.hand_id || cp.enclave != hand.enclave) {
            return Err(SahasraError::VaultError(
                "session checkpoint must belong to the same hand and enclave".to_owned(),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to begin hand session write: {err}"))
        })?;
        if Self::write_hand(&mut tx, hand).await? {
            if let Some(checkpoint) = checkpoint {
                Self::write_checkpoint(&mut tx, checkpoint).await?;
            } else {
                Self::remove_checkpoint(&mut tx, &hand.hand_id).await?;
            }
        }
        tx.commit().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to commit hand session: {err}"))
        })
    }

    async fn write_hand(conn: &mut SqliteConnection, hand: &HandSummary) -> SahasraResult<bool> {
        let rss_mb = u64_to_i64("rss_mb", hand.rss_mb)?;
        let pid = hand.pid.map(i64::from);
        let snapshot_rev = u64_to_i64("snapshot_rev", hand.snapshot_rev)?;
        let created_at = format_timestamp(hand.created_at);
        let updated_at = format_timestamp(hand.updated_at);

        let result = sqlx::query(
            "\
INSERT INTO hands (
    hand_id, name, enclave, kind, engine_mode, engine, interaction_mode,
    state, url, title, rss_mb, pid, snapshot_rev, created_at, updated_at
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
ON CONFLICT(hand_id) DO UPDATE SET
    name = excluded.name,
    enclave = excluded.enclave,
    kind = excluded.kind,
    engine_mode = excluded.engine_mode,
    engine = excluded.engine,
    interaction_mode = excluded.interaction_mode,
    state = excluded.state,
    url = excluded.url,
    title = excluded.title,
    rss_mb = excluded.rss_mb,
    pid = excluded.pid,
    snapshot_rev = excluded.snapshot_rev,
    updated_at = excluded.updated_at
WHERE excluded.updated_at >= hands.updated_at",
        )
        .bind(hand.hand_id.as_str())
        .bind(&hand.name)
        .bind(&hand.enclave)
        .bind(hand.kind.as_str())
        .bind(hand.engine_mode.as_str())
        .bind(hand.engine.as_str())
        .bind(hand.interaction_mode.as_str())
        .bind(hand.state.as_str())
        .bind(&hand.url)
        .bind(&hand.title)
        .bind(rss_mb)
        .bind(pid)
        .bind(snapshot_rev)
        .bind(&created_at)
        .bind(&updated_at)
        .execute(conn)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to upsert hand `{}`: {err}", hand.hand_id))
        })?;

        Ok(result.rows_affected() > 0)
    }

    /// Fetches a persisted [`HandSummary`] by [`HandId`].
    pub async fn get_hand(&self, hand_id: &HandId) -> SahasraResult<Option<HandSummary>> {
        let row = sqlx::query(
            "\
SELECT
    hand_id, name, enclave, kind, engine_mode, engine, interaction_mode,
    state, url, title, rss_mb, pid, snapshot_rev, created_at, updated_at
FROM hands
WHERE hand_id = ?1",
        )
        .bind(hand_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to fetch hand `{hand_id}`: {err}"))
        })?;

        row.as_ref().map(decode_hand_row).transpose()
    }

    /// Lists persisted [`HandSummary`] rows optionally filtered by [`HandState`] and/or enclave.
    pub async fn list_hands(
        &self,
        state_filter: Option<HandState>,
        enclave: Option<&str>,
    ) -> SahasraResult<Vec<HandSummary>> {
        let state_str = state_filter.map(HandState::as_str);

        let rows = sqlx::query(
            "\
SELECT
    hand_id, name, enclave, kind, engine_mode, engine, interaction_mode,
    state, url, title, rss_mb, pid, snapshot_rev, created_at, updated_at
FROM hands
WHERE (?1 IS NULL OR state = ?1)
  AND (?2 IS NULL OR enclave = ?2)
ORDER BY created_at ASC, hand_id ASC",
        )
        .bind(state_str)
        .bind(enclave)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| SahasraError::VaultError(format!("failed to list hands: {err}")))?;

        rows.iter().map(decode_hand_row).collect()
    }

    /// Deletes a persisted Hand record by [`HandId`], returning `true` if a row was removed.
    pub async fn delete_hand(&self, hand_id: &HandId) -> SahasraResult<bool> {
        let result = sqlx::query("DELETE FROM hands WHERE hand_id = ?1")
            .bind(hand_id.as_str())
            .execute(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to delete hand `{hand_id}`: {err}"))
            })?;

        Ok(result.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Session Resume checkpoints
    // -------------------------------------------------------------------------

    /// Inserts or replaces a [`SessionCheckpoint`] for a Hand.
    pub async fn save_checkpoint(&self, checkpoint: &SessionCheckpoint) -> SahasraResult<()> {
        let mut conn = self.pool.acquire().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to acquire checkpoint connection: {err}"))
        })?;
        Self::write_checkpoint(&mut conn, checkpoint).await
    }

    async fn write_checkpoint(
        conn: &mut SqliteConnection,
        checkpoint: &SessionCheckpoint,
    ) -> SahasraResult<()> {
        let cookies_json = serde_json::to_string(&checkpoint.cookies).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize cookies for checkpoint `{}`: {err}",
                checkpoint.hand_id
            ))
        })?;
        let local_storage_json =
            serde_json::to_string(&checkpoint.local_storage).map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to serialize local_storage for checkpoint `{}`: {err}",
                    checkpoint.hand_id
                ))
            })?;
        let metadata_json = serde_json::to_string(&checkpoint.metadata).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize metadata for checkpoint `{}`: {err}",
                checkpoint.hand_id
            ))
        })?;
        let saved_at = format_timestamp(checkpoint.saved_at);

        sqlx::query(
            "\
INSERT INTO session_checkpoints (
    hand_id, enclave, url, cookies_json, local_storage_json, metadata_json, saved_at
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(hand_id) DO UPDATE SET
    enclave = excluded.enclave,
    url = excluded.url,
    cookies_json = excluded.cookies_json,
    local_storage_json = excluded.local_storage_json,
    metadata_json = excluded.metadata_json,
    saved_at = excluded.saved_at",
        )
        .bind(checkpoint.hand_id.as_str())
        .bind(&checkpoint.enclave)
        .bind(&checkpoint.url)
        .bind(&cookies_json)
        .bind(&local_storage_json)
        .bind(&metadata_json)
        .bind(&saved_at)
        .execute(conn)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to save session checkpoint `{}`: {err}",
                checkpoint.hand_id
            ))
        })?;

        Ok(())
    }

    /// Loads a persisted [`SessionCheckpoint`] by [`HandId`].
    pub async fn load_checkpoint(
        &self,
        hand_id: &HandId,
    ) -> SahasraResult<Option<SessionCheckpoint>> {
        let row = sqlx::query(
            "\
SELECT hand_id, enclave, url, cookies_json, local_storage_json, metadata_json, saved_at
FROM session_checkpoints
WHERE hand_id = ?1",
        )
        .bind(hand_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to load session checkpoint `{hand_id}`: {err}"
            ))
        })?;

        row.as_ref().map(decode_checkpoint_row).transpose()
    }

    /// Deletes a persisted [`SessionCheckpoint`] by [`HandId`], returning `true` if removed.
    pub async fn delete_checkpoint(&self, hand_id: &HandId) -> SahasraResult<bool> {
        let mut conn = self.pool.acquire().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to acquire checkpoint connection: {err}"))
        })?;
        Self::remove_checkpoint(&mut conn, hand_id).await
    }

    async fn remove_checkpoint(
        conn: &mut SqliteConnection,
        hand_id: &HandId,
    ) -> SahasraResult<bool> {
        let result = sqlx::query("DELETE FROM session_checkpoints WHERE hand_id = ?1")
            .bind(hand_id.as_str())
            .execute(conn)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to delete session checkpoint `{hand_id}`: {err}"
                ))
            })?;

        Ok(result.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Swarm run persistence
    // -------------------------------------------------------------------------

    /// Inserts or updates a [`SwarmRunStatus`] snapshot.
    pub async fn upsert_swarm_status(&self, status: &SwarmRunStatus) -> SahasraResult<()> {
        let status_json = serde_json::to_string(status).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize swarm status `{}`: {err}",
                status.swarm_id
            ))
        })?;
        let now = format_timestamp(Utc::now());

        sqlx::query(
            "\
INSERT INTO swarm_runs (swarm_id, status_json, created_at, updated_at)
VALUES (?1, ?2, ?3, ?3)
ON CONFLICT(swarm_id) DO UPDATE SET
    status_json = excluded.status_json,
    updated_at = excluded.updated_at",
        )
        .bind(&status.swarm_id)
        .bind(&status_json)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to upsert swarm status `{}`: {err}",
                status.swarm_id
            ))
        })?;

        Ok(())
    }

    /// Fetches a persisted [`SwarmRunStatus`] by `swarm_id`.
    pub async fn get_swarm_status(&self, swarm_id: &str) -> SahasraResult<Option<SwarmRunStatus>> {
        let row = sqlx::query("SELECT status_json FROM swarm_runs WHERE swarm_id = ?1")
            .bind(swarm_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to fetch swarm status `{swarm_id}`: {err}"
                ))
            })?;

        let Some(row) = row else {
            return Ok(None);
        };

        let status_json: String = row.try_get("status_json").map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to decode swarm status `{swarm_id}` row: {err}"
            ))
        })?;

        let status: SwarmRunStatus = serde_json::from_str(&status_json).map_err(|err| {
            SahasraError::VaultError(format!(
                "stored swarm status `{swarm_id}` is invalid: {err}"
            ))
        })?;

        Ok(Some(status))
    }

    /// Lists up to `limit` most recently updated [`SwarmRunStatus`] records.
    pub async fn list_swarm_statuses(&self, limit: usize) -> SahasraResult<Vec<SwarmRunStatus>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = sqlx::query(
            "\
SELECT swarm_id, status_json
FROM swarm_runs
ORDER BY updated_at DESC, rowid DESC
LIMIT ?1",
        )
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| SahasraError::VaultError(format!("failed to list swarm statuses: {err}")))?;

        let mut statuses = Vec::with_capacity(rows.len());
        for row in rows {
            let swarm_id: String = row.try_get("swarm_id").map_err(|err| {
                SahasraError::VaultError(format!("failed to decode swarm_id column: {err}"))
            })?;
            let status_json: String = row.try_get("status_json").map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to decode swarm status `{swarm_id}` column: {err}"
                ))
            })?;
            let parsed: SwarmRunStatus = serde_json::from_str(&status_json).map_err(|err| {
                SahasraError::VaultError(format!(
                    "stored swarm status `{swarm_id}` is invalid: {err}"
                ))
            })?;
            statuses.push(parsed);
        }

        Ok(statuses)
    }

    // -------------------------------------------------------------------------
    // Audit log persistence & query
    // -------------------------------------------------------------------------

    /// Appends a structured [`AuditRecord`] to `audit_events`, atomically computing and persisting
    /// its monotonic SHA-256 hash-chain columns `(sequence, prev_hash, entry_hash)` over redacted
    /// metadata so out-of-band SQLite tampering is detectable on export.
    pub async fn insert_audit_record(&self, record: &AuditRecord) -> SahasraResult<()> {
        let _write_guard = self.audit_write_lock.lock().await;
        let id = record.id.to_string();
        let timestamp = format_timestamp(record.timestamp);
        let hand_id = record.hand_id.as_ref().map(HandId::as_str);

        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to start transaction for audit event `{id}`: {err}"
                ))
            })?;

        let tail = sqlx::query(
            "\
SELECT sequence, entry_hash
FROM audit_events
WHERE sequence IS NOT NULL
ORDER BY sequence DESC
LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to query audit chain head before inserting `{id}`: {err}"
            ))
        })?;

        let (sequence, prev_hash) = match tail {
            Some(row) => {
                let last_seq_i64: i64 = row_get(&row, "sequence")?;
                let last_seq = i64_to_u64("sequence", last_seq_i64)?;
                let last_hash: Option<String> = row_get(&row, "entry_hash")?;
                (
                    last_seq.saturating_add(1),
                    last_hash.unwrap_or_else(|| GENESIS_PREV_HASH.to_owned()),
                )
            }
            None => (0, GENESIS_PREV_HASH.to_owned()),
        };

        let signed = sign_audit_entry(sequence, &prev_hash, record);
        let metadata_json = serde_json::to_string(&signed.record.metadata).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize metadata for audit event `{id}`: {err}"
            ))
        })?;
        let seq_i64 = u64_to_i64("sequence", signed.sequence)?;

        sqlx::query(
            "\
INSERT INTO audit_events (
    id, timestamp, enclave, hand_id, actor, action, outcome, metadata_json,
    sequence, prev_hash, entry_hash
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(&id)
        .bind(&timestamp)
        .bind(&signed.record.enclave)
        .bind(hand_id)
        .bind(&signed.record.actor)
        .bind(&signed.record.action)
        .bind(&signed.record.outcome)
        .bind(&metadata_json)
        .bind(seq_i64)
        .bind(&signed.prev_hash)
        .bind(&signed.entry_hash)
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to insert audit event `{id}`: {err}"))
        })?;

        tx.commit().await.map_err(|err| {
            SahasraError::VaultError(format!("failed to commit audit event `{id}`: {err}"))
        })?;

        Ok(())
    }

    /// Loads all persisted audit entries in hash-chain sequence order along with their stored
    /// `(sequence, prev_hash, entry_hash)` columns for cryptographic tamper verification.
    pub async fn list_signed_audit_entries(&self) -> SahasraResult<Vec<SignedAuditEntry>> {
        let rows = sqlx::query(
            "\
SELECT
    id, timestamp, enclave, hand_id, actor, action, outcome, metadata_json,
    sequence, prev_hash, entry_hash
FROM audit_events
ORDER BY COALESCE(sequence, -1) ASC, rowid ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to list signed audit entries: {err}"))
        })?;

        rows.iter().map(decode_signed_audit_row).collect()
    }

    /// Queries up to `limit` most recent [`AuditRecord`] entries, optionally filtered by `enclave`.
    pub async fn list_audit_records(
        &self,
        enclave: Option<&str>,
        limit: usize,
    ) -> SahasraResult<Vec<AuditRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = sqlx::query(
            "\
SELECT id, timestamp, enclave, hand_id, actor, action, outcome, metadata_json
FROM audit_events
WHERE (?1 IS NULL OR enclave = ?1)
ORDER BY timestamp DESC, rowid DESC
LIMIT ?2",
        )
        .bind(enclave)
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| SahasraError::VaultError(format!("failed to list audit records: {err}")))?;

        rows.iter().map(decode_audit_row).collect()
    }

    // -------------------------------------------------------------------------
    // RBAC bearer token metadata & digest persistence (never plaintext)
    // -------------------------------------------------------------------------

    /// Inserts or updates an [`ApiTokenRecord`] (storing SHA-256 hash and metadata only).
    pub async fn upsert_rbac_token(&self, record: &ApiTokenRecord) -> SahasraResult<()> {
        if record.token_id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "API token_id must not be empty".to_owned(),
            ));
        }
        if record.principal.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "API token principal must not be empty".to_owned(),
            ));
        }
        let sha_norm = record.token_sha256_hex.trim().to_ascii_lowercase();
        if sha_norm.len() != 64 || !sha_norm.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SahasraError::InvalidConfig(
                "API token_sha256_hex must be a 64-character hex digest".to_owned(),
            ));
        }

        let allowed_json = serde_json::to_string(&record.allowed_enclaves).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize allowed_enclaves for RBAC token `{}`: {err}",
                record.token_id
            ))
        })?;
        let issued_at = format_timestamp(record.created_at);
        let expires_at = record.expires_at.map(format_timestamp);
        let revoked_i64 = i64::from(record.revoked);

        sqlx::query(
            "\
INSERT INTO rbac_tokens (
    token_id, principal, role, allowed_enclaves_json, token_sha256_hex, issued_at, expires_at, revoked
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(token_id) DO UPDATE SET
    principal = excluded.principal,
    role = excluded.role,
    allowed_enclaves_json = excluded.allowed_enclaves_json,
    token_sha256_hex = excluded.token_sha256_hex,
    issued_at = excluded.issued_at,
    expires_at = excluded.expires_at,
    revoked = excluded.revoked",
        )
        .bind(&record.token_id)
        .bind(&record.principal)
        .bind(record.role.as_str())
        .bind(&allowed_json)
        .bind(&sha_norm)
        .bind(&issued_at)
        .bind(expires_at)
        .bind(revoked_i64)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to upsert RBAC token `{}`: {err}",
                record.token_id
            ))
        })?;

        Ok(())
    }

    /// Lists all persisted [`ApiTokenRecord`] entries ordered by `issued_at ASC, token_id ASC`.
    pub async fn list_rbac_tokens(&self) -> SahasraResult<Vec<ApiTokenRecord>> {
        let rows = sqlx::query(
            "\
SELECT token_id, principal, role, allowed_enclaves_json, token_sha256_hex, issued_at, expires_at, revoked
FROM rbac_tokens
ORDER BY issued_at ASC, token_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|err| SahasraError::VaultError(format!("failed to list RBAC tokens: {err}")))?;

        rows.iter().map(decode_rbac_token_row).collect()
    }

    /// Marks an RBAC token `token_id` as revoked, returning `true` if a row existed.
    pub async fn revoke_rbac_token(&self, token_id: &str) -> SahasraResult<bool> {
        let result = sqlx::query("UPDATE rbac_tokens SET revoked = 1 WHERE token_id = ?1")
            .bind(token_id)
            .execute(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to revoke RBAC token `{token_id}`: {err}"))
            })?;

        Ok(result.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Cloud Hybrid fleet node persistence
    // -------------------------------------------------------------------------

    /// Inserts or updates a [`CloudNodeSpec`] in `fleet_nodes`.
    pub async fn upsert_fleet_node(&self, node: &CloudNodeSpec) -> SahasraResult<()> {
        if node.node_id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "fleet `node_id` must not be empty".to_owned(),
            ));
        }

        let spec_json = serde_json::to_string(node).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize fleet node `{}`: {err}",
                node.node_id
            ))
        })?;
        let now = format_timestamp(Utc::now());

        sqlx::query(
            "\
INSERT INTO fleet_nodes (node_id, spec_json, updated_at)
VALUES (?1, ?2, ?3)
ON CONFLICT(node_id) DO UPDATE SET
    spec_json = excluded.spec_json,
    updated_at = excluded.updated_at",
        )
        .bind(&node.node_id)
        .bind(&spec_json)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to upsert fleet node `{}`: {err}",
                node.node_id
            ))
        })?;

        Ok(())
    }

    /// Lists all persisted [`CloudNodeSpec`] records ordered by `node_id ASC`.
    pub async fn list_fleet_nodes(&self) -> SahasraResult<Vec<CloudNodeSpec>> {
        let rows = sqlx::query("SELECT node_id, spec_json FROM fleet_nodes ORDER BY node_id ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to list fleet nodes: {err}"))
            })?;

        let mut nodes = Vec::with_capacity(rows.len());
        for row in rows {
            let node_id: String = row_get(&row, "node_id")?;
            let spec_json: String = row_get(&row, "spec_json")?;
            let parsed: CloudNodeSpec = serde_json::from_str(&spec_json).map_err(|err| {
                SahasraError::VaultError(format!(
                    "stored fleet node `{node_id}` spec_json is invalid: {err}"
                ))
            })?;
            nodes.push(parsed);
        }
        Ok(nodes)
    }

    /// Removes a persisted fleet node by `node_id`, returning `true` if removed.
    pub async fn delete_fleet_node(&self, node_id: &str) -> SahasraResult<bool> {
        let result = sqlx::query("DELETE FROM fleet_nodes WHERE node_id = ?1")
            .bind(node_id)
            .execute(&self.pool)
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("failed to delete fleet node `{node_id}`: {err}"))
            })?;

        Ok(result.rows_affected() > 0)
    }
}

/// [`AuditSink`] implementation persisting structured audit events into [`VaultStore`].
#[derive(Debug, Clone)]
pub struct SqliteAuditSink {
    store: VaultStore,
}

impl SqliteAuditSink {
    /// Creates a new [`SqliteAuditSink`] writing to `store`.
    pub const fn new(store: VaultStore) -> Self {
        Self { store }
    }

    /// Returns a reference to the backing [`VaultStore`].
    pub const fn store(&self) -> &VaultStore {
        &self.store
    }
}

#[async_trait]
impl AuditSink for SqliteAuditSink {
    async fn record(&self, event: &AuditRecord) -> Result<(), SahasraError> {
        self.store.insert_audit_record(event).await
    }
}

// -----------------------------------------------------------------------------
// Row decoders & internal helpers
// -----------------------------------------------------------------------------

fn decode_hand_row(row: &SqliteRow) -> SahasraResult<HandSummary> {
    let hand_id: String = row_get(row, "hand_id")?;
    let name: String = row_get(row, "name")?;
    let enclave: String = row_get(row, "enclave")?;
    let kind_raw: String = row_get(row, "kind")?;
    let engine_mode_raw: String = row_get(row, "engine_mode")?;
    let engine_raw: String = row_get(row, "engine")?;
    let interaction_mode_raw: String = row_get(row, "interaction_mode")?;
    let state_raw: String = row_get(row, "state")?;
    let url: Option<String> = row_get(row, "url")?;
    let title: Option<String> = row_get(row, "title")?;
    let rss_mb_raw: i64 = row_get(row, "rss_mb")?;
    let pid_raw: Option<i64> = row_get(row, "pid")?;
    let snapshot_rev_raw: i64 = row_get(row, "snapshot_rev")?;
    let created_at_raw: String = row_get(row, "created_at")?;
    let updated_at_raw: String = row_get(row, "updated_at")?;

    Ok(HandSummary {
        hand_id: HandId::new(hand_id),
        name,
        enclave,
        kind: parse_hand_kind(&kind_raw)?,
        engine_mode: parse_engine_mode(&engine_mode_raw)?,
        engine: parse_browser_engine(&engine_raw)?,
        interaction_mode: parse_interaction_mode(&interaction_mode_raw)?,
        state: parse_hand_state(&state_raw)?,
        url,
        title,
        rss_mb: i64_to_u64("rss_mb", rss_mb_raw)?,
        pid: pid_raw.map(|value| i64_to_u32("pid", value)).transpose()?,
        snapshot_rev: i64_to_u64("snapshot_rev", snapshot_rev_raw)?,
        created_at: parse_timestamp("created_at", &created_at_raw)?,
        updated_at: parse_timestamp("updated_at", &updated_at_raw)?,
    })
}

fn decode_checkpoint_row(row: &SqliteRow) -> SahasraResult<SessionCheckpoint> {
    let hand_id: String = row_get(row, "hand_id")?;
    let enclave: String = row_get(row, "enclave")?;
    let url: String = row_get(row, "url")?;
    let cookies_json: String = row_get(row, "cookies_json")?;
    let local_storage_json: String = row_get(row, "local_storage_json")?;
    let metadata_json: String = row_get(row, "metadata_json")?;
    let saved_at_raw: String = row_get(row, "saved_at")?;

    let cookies = serde_json::from_str(&cookies_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to parse cookies_json for checkpoint `{hand_id}`: {err}"
        ))
    })?;
    let local_storage = serde_json::from_str(&local_storage_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to parse local_storage_json for checkpoint `{hand_id}`: {err}"
        ))
    })?;
    let metadata = serde_json::from_str(&metadata_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to parse metadata_json for checkpoint `{hand_id}`: {err}"
        ))
    })?;

    Ok(SessionCheckpoint {
        hand_id: HandId::new(hand_id),
        enclave,
        url,
        cookies,
        local_storage,
        metadata,
        saved_at: parse_timestamp("saved_at", &saved_at_raw)?,
    })
}

fn decode_audit_row(row: &SqliteRow) -> SahasraResult<AuditRecord> {
    let id_raw: String = row_get(row, "id")?;
    let timestamp_raw: String = row_get(row, "timestamp")?;
    let enclave: String = row_get(row, "enclave")?;
    let hand_id_raw: Option<String> = row_get(row, "hand_id")?;
    let actor: String = row_get(row, "actor")?;
    let action: String = row_get(row, "action")?;
    let outcome: String = row_get(row, "outcome")?;
    let metadata_json: String = row_get(row, "metadata_json")?;

    let id = serde_json::from_value(serde_json::Value::String(id_raw.clone())).map_err(|err| {
        SahasraError::VaultError(format!("invalid audit event UUID `{id_raw}`: {err}"))
    })?;
    let metadata = serde_json::from_str(&metadata_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to parse metadata_json for audit event `{id_raw}`: {err}"
        ))
    })?;

    Ok(AuditRecord {
        id,
        timestamp: parse_timestamp("timestamp", &timestamp_raw)?,
        enclave,
        hand_id: hand_id_raw.map(HandId::new),
        actor,
        action,
        outcome,
        metadata,
    })
}

fn decode_signed_audit_row(row: &SqliteRow) -> SahasraResult<SignedAuditEntry> {
    let record = decode_audit_row(row)?;
    let seq_raw: Option<i64> = row_get(row, "sequence")?;
    let prev_hash_raw: Option<String> = row_get(row, "prev_hash")?;
    let entry_hash_raw: Option<String> = row_get(row, "entry_hash")?;

    // Missing/negative hash-chain metadata on a persisted row is preserved as sentinel values
    // so `verify_hash_chain` deterministically flags out-of-band tampering (`chain_valid: false`).
    let sequence = seq_raw
        .and_then(|val| u64::try_from(val).ok())
        .unwrap_or(u64::MAX);
    let prev_hash = prev_hash_raw.unwrap_or_default();
    let entry_hash = entry_hash_raw.unwrap_or_default();

    Ok(SignedAuditEntry {
        sequence,
        prev_hash,
        entry_hash,
        record,
    })
}

fn decode_rbac_token_row(row: &SqliteRow) -> SahasraResult<ApiTokenRecord> {
    let token_id: String = row_get(row, "token_id")?;
    let principal: String = row_get(row, "principal")?;
    let role_raw: String = row_get(row, "role")?;
    let allowed_json: String = row_get(row, "allowed_enclaves_json")?;
    let token_sha256_hex: String = row_get(row, "token_sha256_hex")?;
    let issued_at_raw: String = row_get(row, "issued_at")?;
    let expires_at_raw: Option<String> = row_get(row, "expires_at")?;
    let revoked_raw: i64 = row_get(row, "revoked")?;

    let role = role_raw.parse::<RbacRole>()?;
    let allowed_enclaves: Vec<String> = serde_json::from_str(&allowed_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to parse allowed_enclaves_json for RBAC token `{token_id}`: {err}"
        ))
    })?;
    let created_at = parse_timestamp("issued_at", &issued_at_raw)?;
    let expires_at = expires_at_raw
        .as_deref()
        .map(|raw| parse_timestamp("expires_at", raw))
        .transpose()?;

    Ok(ApiTokenRecord {
        token_id,
        principal,
        role,
        token_sha256_hex,
        allowed_enclaves,
        created_at,
        expires_at,
        revoked: revoked_raw != 0,
    })
}

fn row_get<'r, T>(row: &'r SqliteRow, column: &str) -> SahasraResult<T>
where
    T: sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get(column).map_err(|err| {
        SahasraError::VaultError(format!("failed to decode column `{column}`: {err}"))
    })
}

fn format_timestamp(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_timestamp(column: &str, raw: &str) -> SahasraResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| {
            SahasraError::VaultError(format!("invalid RFC3339 `{column}` value `{raw}`: {err}"))
        })
}

fn u64_to_i64(field: &str, value: u64) -> SahasraResult<i64> {
    i64::try_from(value).map_err(|err| {
        SahasraError::VaultError(format!("`{field}` value {value} exceeds SQLite i64: {err}"))
    })
}

fn i64_to_u64(field: &str, value: i64) -> SahasraResult<u64> {
    u64::try_from(value).map_err(|err| {
        SahasraError::VaultError(format!(
            "stored `{field}` value {value} cannot be negative: {err}"
        ))
    })
}

fn i64_to_u32(field: &str, value: i64) -> SahasraResult<u32> {
    u32::try_from(value).map_err(|err| {
        SahasraError::VaultError(format!(
            "stored `{field}` value {value} is out of u32 range: {err}"
        ))
    })
}

fn parse_hand_kind(raw: &str) -> SahasraResult<HandKind> {
    match raw {
        "browser" => Ok(HandKind::Browser),
        "cli" => Ok(HandKind::Cli),
        "api" => Ok(HandKind::Api),
        "mcp" => Ok(HandKind::Mcp),
        "desktop" => Ok(HandKind::Desktop),
        other => Err(SahasraError::VaultError(format!(
            "unknown stored hand kind `{other}`"
        ))),
    }
}

fn parse_engine_mode(raw: &str) -> SahasraResult<EngineMode> {
    match raw {
        "full" => Ok(EngineMode::Full),
        "eco" => Ok(EngineMode::Eco),
        other => Err(SahasraError::VaultError(format!(
            "unknown stored engine_mode `{other}`"
        ))),
    }
}

fn parse_browser_engine(raw: &str) -> SahasraResult<BrowserEngine> {
    match raw {
        "chromium" => Ok(BrowserEngine::Chromium),
        "native_http_eco" => Ok(BrowserEngine::NativeHttpEco),
        "obscura" => Ok(BrowserEngine::Obscura),
        "moli" => Ok(BrowserEngine::Moli),
        "lightpanda" => Ok(BrowserEngine::Lightpanda),
        "camoufox" => Ok(BrowserEngine::Camoufox),
        other => Err(SahasraError::VaultError(format!(
            "unknown stored browser engine `{other}`"
        ))),
    }
}

fn parse_interaction_mode(raw: &str) -> SahasraResult<InteractionMode> {
    match raw {
        "headless" => Ok(InteractionMode::Headless),
        "observe" => Ok(InteractionMode::Observe),
        "takeover" => Ok(InteractionMode::Takeover),
        other => Err(SahasraError::VaultError(format!(
            "unknown stored interaction_mode `{other}`"
        ))),
    }
}

fn parse_hand_state(raw: &str) -> SahasraResult<HandState> {
    match raw {
        "created" => Ok(HandState::Created),
        "starting" => Ok(HandState::Starting),
        "running" => Ok(HandState::Running),
        "paused" => Ok(HandState::Paused),
        "hibernated" => Ok(HandState::Hibernated),
        "closed" => Ok(HandState::Closed),
        "failed" => Ok(HandState::Failed),
        other => Err(SahasraError::VaultError(format!(
            "unknown stored hand state `{other}`"
        ))),
    }
}

fn ensure_parent_dir(path: &Path) -> SahasraResult<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }

    // Walk up until we find the deepest existing ancestor so we only set 0700 on
    // directories created by Sahasra (never touching `/tmp`, `$HOME`, etc.).
    let mut missing = Vec::new();
    let mut cursor = Some(parent);
    while let Some(dir) = cursor {
        if dir.as_os_str().is_empty() || dir.exists() {
            break;
        }
        missing.push(dir.to_path_buf());
        cursor = dir.parent();
    }

    for dir in missing.into_iter().rev() {
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                set_dir_mode_0700(&dir)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(SahasraError::VaultError(format!(
                    "failed to create vault directory `{}`: {err}",
                    dir.display()
                )));
            }
        }
    }

    Ok(())
}

#[cfg(unix)]
fn set_dir_mode_0700(dir: &Path) -> SahasraResult<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to set 0700 permissions on vault directory `{}`: {err}",
            dir.display()
        ))
    })
}

#[cfg(not(unix))]
fn set_dir_mode_0700(_dir: &Path) -> SahasraResult<()> {
    Ok(())
}

#[cfg(unix)]
fn ensure_db_file_with_strict_perms(path: &Path) -> SahasraResult<()> {
    use std::os::unix::fs::OpenOptionsExt;

    if path.exists() {
        return Ok(());
    }

    match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(SahasraError::VaultError(format!(
            "failed to initialize vault database file `{}`: {err}",
            path.display()
        ))),
    }
}

#[cfg(not(unix))]
fn ensure_db_file_with_strict_perms(_path: &Path) -> SahasraResult<()> {
    Ok(())
}

#[cfg(unix)]
fn harden_db_file_permissions(path: &Path) -> SahasraResult<()> {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    let mode_0600 = std::fs::Permissions::from_mode(0o600);
    if path.exists() {
        std::fs::set_permissions(path, mode_0600.clone()).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to set 0600 permissions on vault database `{}`: {err}",
                path.display()
            ))
        })?;
    }

    for suffix in ["-wal", "-shm"] {
        let mut sidecar = OsString::from(path.as_os_str());
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        if sidecar_path.exists() {
            std::fs::set_permissions(&sidecar_path, mode_0600.clone()).map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to set 0600 permissions on SQLite sidecar `{}`: {err}",
                    sidecar_path.display()
                ))
            })?;
        }
    }

    Ok(())
}

#[cfg(not(unix))]
fn harden_db_file_permissions(_path: &Path) -> SahasraResult<()> {
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Duration as ChronoDuration;
    use sahasra_core::{
        EnclavePolicyMode, ErrorCode, RoutingMode, SwarmTaskResult, SwarmTaskState,
    };
    use tempfile::TempDir;

    use super::*;

    fn sample_hand(id: &str, enclave: &str, state: HandState, offset_secs: i64) -> HandSummary {
        let base = Utc::now() + ChronoDuration::seconds(offset_secs);
        HandSummary {
            hand_id: HandId::new(id),
            name: format!("hand-{id}"),
            enclave: enclave.to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Observe,
            state,
            url: Some("https://example.com".to_owned()),
            title: Some("Example Domain".to_owned()),
            rss_mb: 164,
            pid: Some(42001),
            snapshot_rev: 5,
            created_at: base,
            updated_at: base + ChronoDuration::seconds(10),
        }
    }

    #[tokio::test]
    async fn hand_session_ignores_a_late_active_update_after_hibernation_or_close()
    -> SahasraResult<()> {
        let store = VaultStore::open_in_memory().await?;
        let active = sample_hand("h1", "default", HandState::Running, 0);
        let stale = SessionCheckpoint::new(
            active.hand_id.clone(),
            &active.enclave,
            "http://127.0.0.1/stale",
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({}),
        );
        let mut hibernated = active.clone();
        hibernated.state = HandState::Hibernated;
        hibernated.updated_at += ChronoDuration::seconds(1);
        let mut saved = stale.clone();
        saved.url = "http://127.0.0.1/ready".to_owned();
        saved.local_storage = serde_json::json!({"test": "saved"});
        store.commit_hand_session(&hibernated, Some(&saved)).await?;
        store.commit_hand_session(&active, Some(&stale)).await?;
        assert_eq!(
            store.get_hand(&active.hand_id).await?,
            Some(hibernated.clone())
        );
        assert_eq!(
            store.load_checkpoint(&active.hand_id).await?,
            Some(saved.clone())
        );

        let mut closed = hibernated.clone();
        closed.state = HandState::Closed;
        closed.updated_at += ChronoDuration::seconds(1);
        store.commit_hand_session(&closed, None).await?;
        store.commit_hand_session(&hibernated, Some(&saved)).await?;
        assert_eq!(store.get_hand(&active.hand_id).await?, Some(closed));
        assert!(store.load_checkpoint(&active.hand_id).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn file_vault_enables_wal_sets_permissions_and_persists_across_reopen() {
        let dir = TempDir::new().unwrap();
        let nested_dir = dir.path().join("nested").join("vault-home");
        let db_path = nested_dir.join("state.db");

        let mut enclave_cfg = EnclaveConfig::default_for("staging-qa");
        enclave_cfg.policy.mode = EnclavePolicyMode::Supervised;
        enclave_cfg.network.routing_mode = RoutingMode::Proxy;
        enclave_cfg.network.upstream_proxy_ref = Some("vault://proxy/eu".to_owned());

        let hand = sample_hand("h1", "staging-qa", HandState::Running, 0);
        let checkpoint = SessionCheckpoint::new(
            "h1",
            "staging-qa",
            "https://staging.example.com/dashboard",
            serde_json::json!([{ "name": "sid", "value": "secret-cookie-token" }]),
            serde_json::json!({ "https://staging.example.com": { "jwt": "secret-ls-token" } }),
            serde_json::json!({ "snapshot_rev": 5 }),
        );
        let audit = AuditRecord::new(
            "staging-qa",
            Some(HandId::new("h1")),
            "local-user",
            "hand.create",
            "ok",
            serde_json::json!({ "url": "https://staging.example.com" }),
        );
        let swarm = SwarmRunStatus {
            swarm_id: "sw_01".to_owned(),
            total: 1,
            completed: 1,
            failed: 0,
            running: 0,
            results: vec![SwarmTaskResult {
                task_id: "t1".to_owned(),
                hand_id: Some(HandId::new("h1")),
                state: SwarmTaskState::Succeeded,
                url: Some("https://staging.example.com".to_owned()),
                elapsed_ms: 910,
                snapshot_rev: Some(5),
                output: Some("done".to_owned()),
                error: None,
            }],
        };

        // Ensure checkpoint Debug does not leak cookie or localStorage tokens
        let dbg_checkpoint = format!("{checkpoint:?}");
        assert!(!dbg_checkpoint.contains("secret-cookie-token"));
        assert!(!dbg_checkpoint.contains("secret-ls-token"));
        assert!(dbg_checkpoint.contains("<redacted>"));

        {
            let store = VaultStore::open(&db_path).await.unwrap();
            assert_eq!(store.journal_mode().await.unwrap().to_lowercase(), "wal");
            assert_eq!(
                schema::current_schema_version(store.pool()).await.unwrap(),
                schema::VAULT_SCHEMA_VERSION
            );

            // Idempotent re-run of migrations succeeds cleanly
            schema::run_migrations(store.pool()).await.unwrap();

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
                assert_eq!(dir_mode, 0o700);
                let db_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(db_mode, 0o600);
            }

            store.upsert_enclave(&enclave_cfg).await.unwrap();
            store.upsert_hand(&hand).await.unwrap();
            store.save_checkpoint(&checkpoint).await.unwrap();
            store.upsert_swarm_status(&swarm).await.unwrap();
            store.insert_audit_record(&audit).await.unwrap();

            store.close().await;
        }

        // Reopen from disk and verify every entity persisted cleanly
        let reopened = VaultStore::open(&db_path).await.unwrap();
        assert_eq!(reopened.journal_mode().await.unwrap().to_lowercase(), "wal");
        assert_eq!(
            reopened.get_enclave("staging-qa").await.unwrap(),
            Some(enclave_cfg)
        );
        assert_eq!(
            reopened.get_hand(&HandId::new("h1")).await.unwrap(),
            Some(hand)
        );
        assert_eq!(
            reopened.load_checkpoint(&HandId::new("h1")).await.unwrap(),
            Some(checkpoint)
        );
        assert_eq!(
            reopened.get_swarm_status("sw_01").await.unwrap(),
            Some(swarm)
        );
        assert_eq!(
            reopened
                .list_audit_records(Some("staging-qa"), 10)
                .await
                .unwrap(),
            vec![audit]
        );
    }

    #[tokio::test]
    async fn enclave_crud_validates_updates_lists_and_deletes() {
        let store = VaultStore::open_in_memory().await.unwrap();

        let alpha = EnclaveConfig::default_for("alpha");
        let mut beta = EnclaveConfig::default_for("beta");
        beta.policy.mode = EnclavePolicyMode::HumanOnly;

        store.upsert_enclave(&beta).await.unwrap();
        store.upsert_enclave(&alpha).await.unwrap();

        let listed = store.list_enclaves().await.unwrap();
        assert_eq!(listed, vec![alpha.clone(), beta.clone()]);

        // Update existing enclave
        let mut beta_updated = beta;
        beta_updated.enclave.description = "Personal banking enclave".to_owned();
        store.upsert_enclave(&beta_updated).await.unwrap();
        assert_eq!(store.get_enclave("beta").await.unwrap(), Some(beta_updated));

        // Invalid config rejected before write
        let invalid = EnclaveConfig::default_for("../escape");
        let err = store.upsert_enclave(&invalid).await.unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);

        // Delete existing vs missing
        assert!(store.delete_enclave("alpha").await.unwrap());
        assert!(!store.delete_enclave("alpha").await.unwrap());
        assert_eq!(store.get_enclave("alpha").await.unwrap(), None);
        assert_eq!(store.list_enclaves().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn hand_crud_filters_by_state_and_enclave() {
        let store = VaultStore::open_in_memory().await.unwrap();

        let h1 = sample_hand("h1", "default", HandState::Running, 0);
        let h2 = sample_hand("h2", "default", HandState::Hibernated, 1);
        let mut h3 = sample_hand("h3", "work", HandState::Running, 2);
        h3.kind = HandKind::Cli;
        h3.pid = None;
        h3.url = None;
        h3.title = None;

        store.upsert_hand(&h1).await.unwrap();
        store.upsert_hand(&h2).await.unwrap();
        store.upsert_hand(&h3).await.unwrap();

        assert_eq!(store.list_hands(None, None).await.unwrap().len(), 3);
        assert_eq!(
            store
                .list_hands(Some(HandState::Running), None)
                .await
                .unwrap(),
            vec![h1.clone(), h3.clone()]
        );
        assert_eq!(
            store.list_hands(None, Some("default")).await.unwrap(),
            vec![h1.clone(), h2.clone()]
        );
        assert_eq!(
            store
                .list_hands(Some(HandState::Hibernated), Some("default"))
                .await
                .unwrap(),
            vec![h2.clone()]
        );

        // Upsert updates existing hand state & telemetry
        let mut h1_paused = h1;
        h1_paused.state = HandState::Paused;
        h1_paused.interaction_mode = InteractionMode::Takeover;
        h1_paused.snapshot_rev = 12;
        store.upsert_hand(&h1_paused).await.unwrap();
        assert_eq!(
            store.get_hand(&HandId::new("h1")).await.unwrap(),
            Some(h1_paused)
        );

        assert!(store.delete_hand(&HandId::new("h2")).await.unwrap());
        assert!(!store.delete_hand(&HandId::new("h2")).await.unwrap());
        assert_eq!(store.get_hand(&HandId::new("h2")).await.unwrap(), None);
    }

    #[tokio::test]
    async fn checkpoint_save_overwrite_load_and_delete() {
        let store = VaultStore::open_in_memory().await.unwrap();
        let id = HandId::new("h7");

        assert_eq!(store.load_checkpoint(&id).await.unwrap(), None);

        let cp1 = SessionCheckpoint::new(
            id.clone(),
            "research",
            "https://docs.rs/sqlx",
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({ "rev": 1 }),
        );
        store.save_checkpoint(&cp1).await.unwrap();
        assert_eq!(store.load_checkpoint(&id).await.unwrap(), Some(cp1));

        let cp2 = SessionCheckpoint::new(
            id.clone(),
            "research",
            "https://docs.rs/tokio",
            serde_json::json!([{ "name": "pref", "value": "dark" }]),
            serde_json::json!({ "https://docs.rs": { "theme": "dark" } }),
            serde_json::json!({ "rev": 2 }),
        );
        store.save_checkpoint(&cp2).await.unwrap();
        assert_eq!(store.load_checkpoint(&id).await.unwrap(), Some(cp2));

        assert!(store.delete_checkpoint(&id).await.unwrap());
        assert!(!store.delete_checkpoint(&id).await.unwrap());
        assert_eq!(store.load_checkpoint(&id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn swarm_status_upsert_get_and_recent_listing() {
        let store = VaultStore::open_in_memory().await.unwrap();

        let s1 = SwarmRunStatus {
            swarm_id: "sw_1".to_owned(),
            total: 2,
            completed: 1,
            failed: 0,
            running: 1,
            results: Vec::new(),
        };
        let s2 = SwarmRunStatus {
            swarm_id: "sw_2".to_owned(),
            total: 4,
            completed: 4,
            failed: 0,
            running: 0,
            results: Vec::new(),
        };

        store.upsert_swarm_status(&s1).await.unwrap();
        store.upsert_swarm_status(&s2).await.unwrap();

        assert_eq!(
            store.get_swarm_status("sw_1").await.unwrap(),
            Some(s1.clone())
        );
        assert_eq!(store.get_swarm_status("missing").await.unwrap(), None);

        // Update s1 so it becomes the most recently updated run
        let mut s1_done = s1;
        s1_done.completed = 2;
        s1_done.running = 0;
        store.upsert_swarm_status(&s1_done).await.unwrap();

        let top1 = store.list_swarm_statuses(1).await.unwrap();
        assert_eq!(top1, vec![s1_done.clone()]);

        let all = store.list_swarm_statuses(10).await.unwrap();
        assert_eq!(all, vec![s1_done, s2]);

        assert!(store.list_swarm_statuses(0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sqlite_audit_sink_records_and_queries_via_audit_sink_trait() {
        let store = VaultStore::open_in_memory().await.unwrap();
        let sink: Box<dyn AuditSink> = Box::new(store.audit_sink());

        let base = Utc::now();
        let mut r1 = AuditRecord::new(
            "default",
            Some(HandId::new("h1")),
            "claude-code",
            "hand.navigate",
            "allow",
            serde_json::json!({ "url": "https://example.com" }),
        );
        r1.timestamp = base;

        let mut r2 = AuditRecord::new(
            "prod",
            None,
            "codex",
            "enclave.list",
            "deny",
            serde_json::json!({ "reason": "human_only" }),
        );
        r2.timestamp = base + ChronoDuration::milliseconds(50);

        let mut r3 = AuditRecord::new(
            "default",
            Some(HandId::new("h1")),
            "local-user",
            "hand.takeover",
            "ok",
            serde_json::json!({ "reason": "2fa" }),
        );
        r3.timestamp = base + ChronoDuration::milliseconds(100);

        sink.record(&r1).await.unwrap();
        sink.record(&r2).await.unwrap();
        sink.record(&r3).await.unwrap();

        let all = store.list_audit_records(None, 10).await.unwrap();
        assert_eq!(all, vec![r3.clone(), r2.clone(), r1.clone()]);

        let default_only = store.list_audit_records(Some("default"), 10).await.unwrap();
        assert_eq!(default_only, vec![r3.clone(), r1]);

        let limited = store.list_audit_records(None, 2).await.unwrap();
        assert_eq!(limited, vec![r3, r2]);

        assert!(store.list_audit_records(None, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn all_hand_enum_variants_roundtrip_losslessly() {
        let store = VaultStore::open_in_memory().await.unwrap();
        let kinds = [
            HandKind::Browser,
            HandKind::Cli,
            HandKind::Api,
            HandKind::Mcp,
            HandKind::Desktop,
        ];
        let engines = [
            (EngineMode::Full, BrowserEngine::Chromium),
            (EngineMode::Full, BrowserEngine::Camoufox),
            (EngineMode::Eco, BrowserEngine::NativeHttpEco),
            (EngineMode::Eco, BrowserEngine::Obscura),
            (EngineMode::Eco, BrowserEngine::Moli),
            (EngineMode::Eco, BrowserEngine::Lightpanda),
        ];
        let interactions = [
            InteractionMode::Headless,
            InteractionMode::Observe,
            InteractionMode::Takeover,
        ];
        let states = [
            HandState::Created,
            HandState::Starting,
            HandState::Running,
            HandState::Paused,
            HandState::Hibernated,
            HandState::Closed,
            HandState::Failed,
        ];

        for (idx, state) in states.iter().enumerate() {
            let (engine_mode, engine) = engines[idx % engines.len()];
            let mut hand = sample_hand(&format!("enum-{idx}"), "default", *state, 0);
            hand.kind = kinds[idx % kinds.len()];
            hand.engine_mode = engine_mode;
            hand.engine = engine;
            hand.interaction_mode = interactions[idx % interactions.len()];

            store.upsert_hand(&hand).await.unwrap();
            let loaded = store.get_hand(&hand.hand_id).await.unwrap();
            assert_eq!(loaded, Some(hand));
        }
    }

    #[tokio::test]
    async fn wal_vault_supports_concurrent_async_writes_and_reads() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("concurrent.db");
        let store = VaultStore::open(&db_path).await.unwrap();
        let sink = store.audit_sink();

        let mut handles = Vec::new();
        for idx in 0..12_u32 {
            let sink_clone = sink.clone();
            let store_clone = store.clone();
            handles.push(tokio::spawn(async move {
                let hand = sample_hand(&format!("h-{idx}"), "swarm", HandState::Running, 0);
                store_clone.upsert_hand(&hand).await.unwrap();
                let rec = AuditRecord::new(
                    "swarm",
                    Some(hand.hand_id),
                    "worker",
                    "hand.sync",
                    "ok",
                    serde_json::json!({ "idx": idx }),
                );
                sink_clone.record(&rec).await.unwrap();
            }));
        }

        for handle in handles {
            handle.await.unwrap();
        }

        assert_eq!(
            store.list_hands(None, Some("swarm")).await.unwrap().len(),
            12
        );
        assert_eq!(
            store
                .list_audit_records(Some("swarm"), 50)
                .await
                .unwrap()
                .len(),
            12
        );
    }

    #[tokio::test]
    async fn rbac_tokens_and_fleet_nodes_persist_across_reopen_without_plaintext_secrets() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("phase7-persist.db");

        let plaintext = "shs_super_secret_vault_test_token_value";
        let now = Utc::now();
        let rec = ApiTokenRecord::from_plaintext_token(
            "tok-persist-1",
            "ops-ci@sahasra.dev",
            RbacRole::Operator,
            plaintext,
            vec!["prod".to_owned()],
            now,
            None,
        );
        let node = CloudNodeSpec {
            node_id: "node-iad-1".to_owned(),
            region: "us-east".to_owned(),
            endpoint_url: "https://node-iad-1.internal:8443".to_owned(),
            total_ram_mb: 16_384,
            used_ram_mb: 2_048,
            active_hands: 2,
            max_hands: 32,
            supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
            health: sahasra_core::CloudNodeHealth::Healthy,
            labels: std::collections::BTreeMap::from([("tier".to_owned(), "gpu".to_owned())]),
            last_heartbeat_at: now,
        };

        {
            let store = VaultStore::open(&db_path).await.unwrap();
            store.upsert_rbac_token(&rec).await.unwrap();
            store.upsert_fleet_node(&node).await.unwrap();

            // Verify raw database file contains SHA-256 hash and NEVER plaintext secret.
            let raw_dump: String = sqlx::query_scalar(
                "SELECT token_sha256_hex FROM rbac_tokens WHERE token_id = 'tok-persist-1'",
            )
            .fetch_one(store.pool())
            .await
            .unwrap();
            assert_eq!(raw_dump, rec.token_sha256_hex);
            assert_ne!(raw_dump, plaintext);
            store.close().await;
        }

        let reopened = VaultStore::open(&db_path).await.unwrap();
        let loaded_tokens = reopened.list_rbac_tokens().await.unwrap();
        assert_eq!(loaded_tokens.len(), 1);
        assert_eq!(loaded_tokens[0], rec);
        assert!(loaded_tokens[0].matches_plaintext(plaintext));

        assert!(reopened.revoke_rbac_token("tok-persist-1").await.unwrap());
        assert!(!reopened.revoke_rbac_token("missing-tok").await.unwrap());
        let after_revoke = reopened.list_rbac_tokens().await.unwrap();
        assert!(after_revoke[0].revoked);

        let loaded_nodes = reopened.list_fleet_nodes().await.unwrap();
        assert_eq!(loaded_nodes, vec![node]);
        assert!(reopened.delete_fleet_node("node-iad-1").await.unwrap());
        assert!(!reopened.delete_fleet_node("node-iad-1").await.unwrap());
        assert!(reopened.list_fleet_nodes().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn audit_hash_chain_persists_across_reopen_and_detects_sqlite_tampering() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("audit-chain-tamper.db");

        {
            let store = VaultStore::open(&db_path).await.unwrap();
            for idx in 0..3_u32 {
                let rec = AuditRecord::new(
                    "work",
                    Some(HandId::new(format!("h{idx}"))),
                    "alice@example.com",
                    format!("hand.op_{idx}"),
                    "ok",
                    serde_json::json!({
                        "idx": idx,
                        "authorization": "Bearer super-secret-value"
                    }),
                );
                store.insert_audit_record(&rec).await.unwrap();
            }

            let signed = store.list_signed_audit_entries().await.unwrap();
            assert_eq!(signed.len(), 3);
            assert_eq!(signed[0].sequence, 0);
            assert_eq!(signed[0].prev_hash, crate::audit_export::GENESIS_PREV_HASH);
            assert_eq!(signed[1].sequence, 1);
            assert_eq!(signed[1].prev_hash, signed[0].entry_hash);
            assert_eq!(signed[2].sequence, 2);
            assert_eq!(signed[2].prev_hash, signed[1].entry_hash);
            assert!(
                crate::audit_export::verify_hash_chain_segment(&signed, true).is_valid(),
                "persisted audit chain should verify cleanly before reopen"
            );
            store.close().await;
        }

        // Reopen and append another record; chain must continue seamlessly from sequence 3.
        let reopened = VaultStore::open(&db_path).await.unwrap();
        let fourth = AuditRecord::new(
            "work",
            Some(HandId::new("h3")),
            "bob@example.com",
            "hand.op_3",
            "ok",
            serde_json::json!({ "idx": 3 }),
        );
        reopened.insert_audit_record(&fourth).await.unwrap();

        let before_tamper = reopened.list_signed_audit_entries().await.unwrap();
        assert_eq!(before_tamper.len(), 4);
        assert_eq!(before_tamper[3].sequence, 3);
        assert!(
            crate::audit_export::verify_hash_chain_segment(&before_tamper, true).is_valid(),
            "persisted audit chain should remain valid across reopen and append"
        );

        // Out-of-band SQLite tampering of an audited action must invalidate the chain at seq 1.
        sqlx::query("UPDATE audit_events SET action = 'tampered.action' WHERE sequence = 1")
            .execute(reopened.pool())
            .await
            .unwrap();

        let after_tamper = reopened.list_signed_audit_entries().await.unwrap();
        let verification = crate::audit_export::verify_hash_chain_segment(&after_tamper, true);
        assert!(
            !verification.is_valid(),
            "out-of-band SQLite modification must fail persisted hash chain verification"
        );
        assert!(
            verification.failures.iter().any(|f| f.index == 1
                && f.sequence == 1
                && f.kind == crate::audit_export::ChainTamperKind::EntryHashMismatch),
            "expected EntryHashMismatch at index/sequence 1, got {:?}",
            verification.failures
        );
    }

    #[tokio::test]
    async fn legacy_v2_audit_events_upgrade_to_v3_backfills_valid_hash_chain() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("legacy-v2.db");

        // Build a genuine V2 database (without sequence/prev_hash/entry_hash columns) containing
        // two pre-existing audit rows.
        {
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(opts)
                .await
                .unwrap();

            sqlx::query(
                "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at TEXT NOT NULL);",
            )
            .execute(&pool)
            .await
            .unwrap();

            for migration in &schema::MIGRATIONS[..2] {
                for stmt in migration.statements {
                    sqlx::query(stmt).execute(&pool).await.unwrap();
                }
                sqlx::query(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                )
                .bind(i64::from(migration.version))
                .bind(migration.name)
                .bind(format_timestamp(Utc::now()))
                .execute(&pool)
                .await
                .unwrap();
            }

            let base = Utc::now();
            for (idx, action) in ["legacy.first", "legacy.second"].iter().enumerate() {
                let id = format!("00000000-0000-4000-8000-00000000000{}", idx + 1);
                let ts =
                    format_timestamp(base + ChronoDuration::seconds(i64::try_from(idx).unwrap()));
                sqlx::query(
                    "\
INSERT INTO audit_events (id, timestamp, enclave, hand_id, actor, action, outcome, metadata_json)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .bind(id)
                .bind(ts)
                .bind("default")
                .bind(Some("h1"))
                .bind("legacy-actor")
                .bind(*action)
                .bind("ok")
                .bind(r#"{"legacy":true}"#)
                .execute(&pool)
                .await
                .unwrap();
            }

            pool.close().await;
        }

        // Opening via VaultStore must apply V3 migration, backfill hash chain, and accept new rows.
        let store = VaultStore::open(&db_path).await.unwrap();
        assert_eq!(
            schema::current_schema_version(store.pool()).await.unwrap(),
            schema::VAULT_SCHEMA_VERSION
        );

        let backfilled = store.list_signed_audit_entries().await.unwrap();
        assert_eq!(backfilled.len(), 2);
        assert_eq!(backfilled[0].sequence, 0);
        assert_eq!(backfilled[1].sequence, 1);
        assert_eq!(backfilled[0].record.action, "legacy.first");
        assert_eq!(backfilled[1].record.action, "legacy.second");
        assert!(
            crate::audit_export::verify_hash_chain_segment(&backfilled, true).is_valid(),
            "backfilled legacy audit chain must verify cleanly"
        );

        let post_upgrade = AuditRecord::new(
            "default",
            Some(HandId::new("h2")),
            "post-upgrade@test",
            "post.upgrade",
            "ok",
            serde_json::json!({ "migrated": true }),
        );
        store.insert_audit_record(&post_upgrade).await.unwrap();

        let all = store.list_signed_audit_entries().await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].sequence, 2);
        assert_eq!(all[2].prev_hash, backfilled[1].entry_hash);
        assert!(
            crate::audit_export::verify_hash_chain_segment(&all, true).is_valid(),
            "post-upgrade appended entry must chain cleanly off backfilled rows"
        );
    }
}
