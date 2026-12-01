//! SQLite WAL persistence, Session Resume checkpoints, audit event storage,
//! and pluggable secret store abstractions for Sahasra.

pub mod schema;
pub mod secrets;
pub mod store;

pub use schema::{
    MIGRATIONS, Migration, PRAGMA_STATEMENTS, VAULT_SCHEMA_VERSION, apply_pragmas,
    current_schema_version, run_migrations,
};
pub use secrets::{
    DEFAULT_ENV_SECRET_PREFIX, EnvSecretStore, LayeredSecretStore, MemorySecretStore, SecretStore,
    VAULT_URI_SCHEME, VaultRef, resolve_template_slots,
};
pub use store::{SessionCheckpoint, SqliteAuditSink, VaultStore};
