//! Embedded, idempotent SQLite WAL PRAGMA configuration and DDL migrations.

use chrono::{DateTime, SecondsFormat, Utc};
use sahasra_core::{AuditRecord, HandId, SahasraError, SahasraResult};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use tracing::debug;

use crate::audit_export::{GENESIS_PREV_HASH, sign_audit_entry};

/// Current embedded schema version for `sahasra-vault`.
pub const VAULT_SCHEMA_VERSION: u32 = 4;

/// SQLite connection and database PRAGMAs applied on every vault connection.
pub const PRAGMA_STATEMENTS: &[&str] = &[
    "PRAGMA journal_mode = WAL;",
    "PRAGMA synchronous = NORMAL;",
    "PRAGMA foreign_keys = ON;",
    "PRAGMA busy_timeout = 5000;",
];

/// Declarative, idempotent SQLite schema migration entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    /// Strictly increasing schema migration version number.
    pub version: u32,
    /// Short stable identifier recorded in `schema_migrations`.
    pub name: &'static str,
    /// Ordered idempotent DDL statements belonging to this migration.
    pub statements: &'static [&'static str],
}

const CREATE_MIGRATIONS_TABLE_SQL: &str = "\
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at TEXT NOT NULL
);";

const V1_STATEMENTS: &[&str] = &[
    "\
CREATE TABLE IF NOT EXISTS enclaves (
    name TEXT PRIMARY KEY,
    config_toml TEXT NOT NULL,
    policy_mode TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);",
    "\
CREATE TABLE IF NOT EXISTS hands (
    hand_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enclave TEXT NOT NULL,
    kind TEXT NOT NULL,
    engine_mode TEXT NOT NULL,
    engine TEXT NOT NULL,
    interaction_mode TEXT NOT NULL,
    state TEXT NOT NULL,
    url TEXT,
    title TEXT,
    rss_mb INTEGER NOT NULL,
    pid INTEGER,
    snapshot_rev INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);",
    "CREATE INDEX IF NOT EXISTS idx_hands_enclave ON hands (enclave);",
    "CREATE INDEX IF NOT EXISTS idx_hands_state ON hands (state);",
    "CREATE INDEX IF NOT EXISTS idx_hands_enclave_state ON hands (enclave, state);",
    "\
CREATE TABLE IF NOT EXISTS session_checkpoints (
    hand_id TEXT PRIMARY KEY,
    enclave TEXT NOT NULL,
    url TEXT NOT NULL,
    cookies_json TEXT NOT NULL,
    local_storage_json TEXT NOT NULL,
    metadata_json TEXT NOT NULL,
    saved_at TEXT NOT NULL
);",
    "CREATE INDEX IF NOT EXISTS idx_session_checkpoints_enclave ON session_checkpoints (enclave);",
    "\
CREATE TABLE IF NOT EXISTS audit_events (
    id TEXT PRIMARY KEY,
    timestamp TEXT NOT NULL,
    enclave TEXT NOT NULL,
    hand_id TEXT,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    outcome TEXT NOT NULL,
    metadata_json TEXT NOT NULL
);",
    "CREATE INDEX IF NOT EXISTS idx_audit_events_timestamp ON audit_events (timestamp DESC);",
    "CREATE INDEX IF NOT EXISTS idx_audit_events_enclave_timestamp ON audit_events (enclave, timestamp DESC);",
    "\
CREATE TABLE IF NOT EXISTS swarm_runs (
    swarm_id TEXT PRIMARY KEY,
    status_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);",
    "CREATE INDEX IF NOT EXISTS idx_swarm_runs_updated_at ON swarm_runs (updated_at DESC);",
];

const V2_STATEMENTS: &[&str] = &[
    "\
CREATE TABLE IF NOT EXISTS rbac_tokens (
    token_id TEXT PRIMARY KEY,
    principal TEXT NOT NULL,
    role TEXT NOT NULL,
    allowed_enclaves_json TEXT NOT NULL,
    token_sha256_hex TEXT NOT NULL UNIQUE,
    issued_at TEXT NOT NULL,
    expires_at TEXT,
    revoked INTEGER NOT NULL DEFAULT 0
);",
    "CREATE INDEX IF NOT EXISTS idx_rbac_tokens_sha256 ON rbac_tokens (token_sha256_hex);",
    "\
CREATE TABLE IF NOT EXISTS fleet_nodes (
    node_id TEXT PRIMARY KEY,
    spec_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);",
];

const V3_STATEMENTS: &[&str] = &[
    "ALTER TABLE audit_events ADD COLUMN sequence INTEGER;",
    "ALTER TABLE audit_events ADD COLUMN prev_hash TEXT;",
    "ALTER TABLE audit_events ADD COLUMN entry_hash TEXT;",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_audit_events_sequence ON audit_events (sequence) WHERE sequence IS NOT NULL;",
];

// Keep reservations after Hand teardown. IDs must remain consumed on restart
// and when a Hand name is reused.
const V4_STATEMENTS: &[&str] = &["CREATE TABLE IF NOT EXISTS browser_operations (
        principal TEXT NOT NULL,
        operation_id TEXT NOT NULL,
        hand_id TEXT NOT NULL,
        requested_hand TEXT NOT NULL,
        enclave TEXT NOT NULL,
        progress_json TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        PRIMARY KEY (principal, operation_id)
    ) WITHOUT ROWID;"];

/// Ordered list of embedded SQLite schema migrations applied by [`run_migrations`].
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_vault_schema",
        statements: V1_STATEMENTS,
    },
    Migration {
        version: 2,
        name: "rbac_tokens_and_fleet_nodes",
        statements: V2_STATEMENTS,
    },
    Migration {
        version: 3,
        name: "audit_events_hash_chain",
        statements: V3_STATEMENTS,
    },
    Migration {
        version: 4,
        name: "browser_operation_receipts",
        statements: V4_STATEMENTS,
    },
];

/// Applies the canonical SQLite WAL, synchronous, foreign key, and busy timeout PRAGMAs.
pub async fn apply_pragmas(pool: &SqlitePool) -> SahasraResult<()> {
    for stmt in PRAGMA_STATEMENTS {
        sqlx::query(stmt).execute(pool).await.map_err(|err| {
            SahasraError::VaultError(format!("failed to execute SQLite pragma `{stmt}`: {err}"))
        })?;
    }
    Ok(())
}

/// Runs all embedded DDL migrations idempotently against `pool`.
pub async fn run_migrations(pool: &SqlitePool) -> SahasraResult<()> {
    apply_pragmas(pool).await?;

    sqlx::query(CREATE_MIGRATIONS_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to create schema_migrations table: {err}"))
        })?;

    for migration in MIGRATIONS {
        let version_i64 = i64::from(migration.version);
        let already_applied =
            sqlx::query("SELECT 1 FROM schema_migrations WHERE version = ?1 LIMIT 1")
                .bind(version_i64)
                .fetch_optional(pool)
                .await
                .map_err(|err| {
                    SahasraError::VaultError(format!(
                        "failed to query migration version {}: {err}",
                        migration.version
                    ))
                })?
                .is_some();

        if already_applied {
            continue;
        }

        let mut tx = pool.begin().await.map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to start transaction for migration v{} ({}): {err}",
                migration.version, migration.name
            ))
        })?;

        for stmt in migration.statements {
            sqlx::query(stmt).execute(&mut *tx).await.map_err(|err| {
                SahasraError::VaultError(format!(
                    "failed to apply migration v{} ({}): {err}",
                    migration.version, migration.name
                ))
            })?;
        }

        if migration.version == 3 {
            backfill_legacy_audit_hash_chain(&mut tx).await?;
        }

        let applied_at = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
        )
        .bind(version_i64)
        .bind(migration.name)
        .bind(applied_at)
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to record migration v{} ({}): {err}",
                migration.version, migration.name
            ))
        })?;

        tx.commit().await.map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to commit migration v{} ({}): {err}",
                migration.version, migration.name
            ))
        })?;

        debug!(
            version = migration.version,
            name = migration.name,
            "applied vault SQLite schema migration"
        );
    }

    Ok(())
}

fn decode_legacy_audit_row(row: &sqlx::sqlite::SqliteRow) -> SahasraResult<(i64, AuditRecord)> {
    let rowid: i64 = row
        .try_get("rowid")
        .map_err(|err| SahasraError::VaultError(format!("failed to decode audit rowid: {err}")))?;
    let id_raw: String = row
        .try_get("id")
        .map_err(|err| SahasraError::VaultError(format!("failed to decode audit id: {err}")))?;
    let ts_raw: String = row.try_get("timestamp").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode audit timestamp: {err}"))
    })?;
    let enclave: String = row.try_get("enclave").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode audit enclave: {err}"))
    })?;
    let hand_id_raw: Option<String> = row.try_get("hand_id").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode audit hand_id: {err}"))
    })?;
    let actor: String = row
        .try_get("actor")
        .map_err(|err| SahasraError::VaultError(format!("failed to decode audit actor: {err}")))?;
    let action: String = row
        .try_get("action")
        .map_err(|err| SahasraError::VaultError(format!("failed to decode audit action: {err}")))?;
    let outcome: String = row.try_get("outcome").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode audit outcome: {err}"))
    })?;
    let metadata_json: String = row.try_get("metadata_json").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode audit metadata_json: {err}"))
    })?;

    let id = serde_json::from_value(serde_json::Value::String(id_raw.clone())).map_err(|err| {
        SahasraError::VaultError(format!(
            "invalid legacy audit UUID `{id_raw}` during v3 migration: {err}"
        ))
    })?;
    let timestamp = DateTime::parse_from_rfc3339(&ts_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "invalid legacy audit timestamp `{ts_raw}` during v3 migration: {err}"
            ))
        })?;
    let metadata = serde_json::from_str(&metadata_json).map_err(|err| {
        SahasraError::VaultError(format!(
            "invalid legacy audit metadata_json for `{id_raw}` during v3 migration: {err}"
        ))
    })?;

    Ok((
        rowid,
        AuditRecord {
            id,
            timestamp,
            enclave,
            hand_id: hand_id_raw.map(HandId::new),
            actor,
            action,
            outcome,
            metadata,
        },
    ))
}

async fn backfill_legacy_audit_hash_chain(tx: &mut Transaction<'_, Sqlite>) -> SahasraResult<()> {
    let rows = sqlx::query(
        "\
SELECT rowid, id, timestamp, enclave, hand_id, actor, action, outcome, metadata_json
FROM audit_events
WHERE sequence IS NULL
ORDER BY timestamp ASC, rowid ASC",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to query legacy audit rows during v3 migration: {err}"
        ))
    })?;

    if rows.is_empty() {
        return Ok(());
    }

    let mut next_seq: u64 = 0;
    let mut prev_hash = GENESIS_PREV_HASH.to_owned();

    for row in rows {
        let (rowid, record) = decode_legacy_audit_row(&row)?;
        let id_str = record.id.to_string();
        let signed = sign_audit_entry(next_seq, &prev_hash, &record);
        let redacted_json = serde_json::to_string(&signed.record.metadata).map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to serialize redacted metadata during v3 migration: {err}"
            ))
        })?;
        let seq_i64 = i64::try_from(signed.sequence).map_err(|err| {
            SahasraError::VaultError(format!(
                "audit sequence overflow during v3 migration: {err}"
            ))
        })?;

        sqlx::query(
            "\
UPDATE audit_events
SET metadata_json = ?1, sequence = ?2, prev_hash = ?3, entry_hash = ?4
WHERE rowid = ?5",
        )
        .bind(&redacted_json)
        .bind(seq_i64)
        .bind(&signed.prev_hash)
        .bind(&signed.entry_hash)
        .bind(rowid)
        .execute(&mut **tx)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!(
                "failed to backfill hash chain for legacy audit row `{id_str}`: {err}"
            ))
        })?;

        prev_hash = signed.entry_hash;
        next_seq = next_seq.saturating_add(1);
    }

    Ok(())
}

/// Queries the highest applied schema migration version, or `0` if none exist.
pub async fn current_schema_version(pool: &SqlitePool) -> SahasraResult<u32> {
    let row = sqlx::query("SELECT COALESCE(MAX(version), 0) AS version FROM schema_migrations")
        .fetch_one(pool)
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("failed to read current schema version: {err}"))
        })?;

    let raw: i64 = row.try_get("version").map_err(|err| {
        SahasraError::VaultError(format!("failed to decode schema version: {err}"))
    })?;

    u32::try_from(raw).map_err(|err| {
        SahasraError::VaultError(format!("invalid schema version `{raw}` in database: {err}"))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::store::VaultStore;

    #[tokio::test]
    async fn file_vault_applies_all_pragmas_and_expected_tables() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("pragmas.db");
        let store = VaultStore::open(&db_path).await.unwrap();
        let pool = store.pool();

        let journal_mode: String = sqlx::query("PRAGMA journal_mode;")
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(journal_mode.to_lowercase(), "wal");

        // SQLite encodes synchronous = NORMAL as 1.
        let synchronous: i64 = sqlx::query("PRAGMA synchronous;")
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(synchronous, 1);

        let foreign_keys: i64 = sqlx::query("PRAGMA foreign_keys;")
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(foreign_keys, 1);

        let busy_timeout: i64 = sqlx::query("PRAGMA busy_timeout;")
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(busy_timeout, 5000);

        let rows =
            sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name ASC")
                .fetch_all(pool)
                .await
                .unwrap();
        let tables: Vec<String> = rows
            .into_iter()
            .map(|row| row.try_get::<String, _>("name").unwrap())
            .collect();

        for expected in [
            "audit_events",
            "enclaves",
            "fleet_nodes",
            "hands",
            "rbac_tokens",
            "schema_migrations",
            "session_checkpoints",
            "swarm_runs",
        ] {
            assert!(
                tables.iter().any(|table| table == expected),
                "expected table `{expected}` in {tables:?}"
            );
        }

        // Running migrations repeatedly stays idempotent at VAULT_SCHEMA_VERSION.
        run_migrations(pool).await.unwrap();
        assert_eq!(
            current_schema_version(pool).await.unwrap(),
            VAULT_SCHEMA_VERSION
        );
    }

    #[tokio::test]
    async fn existing_v1_database_upgrades_cleanly_to_v2() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("v1-upgrade.db");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
        sqlx::query(CREATE_MIGRATIONS_TABLE_SQL)
            .execute(&pool)
            .await
            .unwrap();
        for stmt in V1_STATEMENTS {
            sqlx::query(stmt).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, 'initial_vault_schema', '2026-01-01T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(current_schema_version(&pool).await.unwrap(), 1);
        pool.close().await;

        let upgraded = VaultStore::open(&db_path).await.unwrap();
        assert_eq!(
            current_schema_version(upgraded.pool()).await.unwrap(),
            VAULT_SCHEMA_VERSION
        );
        let tables: Vec<String> =
            sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name ASC")
                .fetch_all(upgraded.pool())
                .await
                .unwrap()
                .into_iter()
                .map(|row| row.try_get::<String, _>("name").unwrap())
                .collect();
        assert!(tables.contains(&"rbac_tokens".to_owned()));
        assert!(tables.contains(&"fleet_nodes".to_owned()));
    }
}
