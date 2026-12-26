//! SQLite WAL persistence, Session Resume checkpoints, audit event storage,
//! tamper-evident audit hash-chain export, and pluggable secret store abstractions for Sahasra.

pub mod audit_export;
pub mod operations;
pub mod schema;
pub mod secrets;
pub mod store;

pub use audit_export::{
    AuditChainSummary, ChainTamperFailure, ChainTamperKind, ChainVerificationReport,
    GENESIS_PREV_HASH, REDACTED_VALUE, SignedAuditEntry, build_hash_chain, compute_sha256_hex,
    export_audit_csv, export_audit_jsonl, redact_audit_metadata, sign_audit_entry,
    summarize_hash_chain, verify_hash_chain, verify_hash_chain_segment,
    verify_hash_chain_with_summary,
};
pub use schema::{
    MIGRATIONS, Migration, PRAGMA_STATEMENTS, VAULT_SCHEMA_VERSION, apply_pragmas,
    current_schema_version, run_migrations,
};
pub use secrets::{
    DEFAULT_ENV_SECRET_PREFIX, ENCLAVES_SECRET_SCOPE, EnvSecretStore, LayeredSecretStore,
    MemorySecretStore, SecretStore, VAULT_URI_SCHEME, VaultRef, resolve_template_slots,
};
pub use store::{SessionCheckpoint, SqliteAuditSink, VaultStore};
