//! Zero-IO domain models, TOML schemas, control plane DTOs, Open-Core extension traits,
//! and offline Ed25519 entitlement contracts for Sahasra.

pub mod commercial;
pub mod config;
pub mod domain;
pub mod error;
pub mod ext;
pub mod protocol;

pub use commercial::{
    CommercialFeature, Edition, EntitlementDecision, EntitlementGate, LICENSE_TEXT_PREFIX,
    LicenseClaims, LicenseStatusResponse, SignedLicense,
};
pub use config::{
    AuditLogLevel, CURRENT_SCHEMA_VERSION, EnclaveConfig, EnclaveSection, EngineSection,
    GlobalConfig, MigrationPolicy, NetworkSection, PolicySection, RoutingMode, SahasraPaths,
    SwarmMeta, SwarmTaskFile, SwarmTaskSpec,
};
pub use domain::{
    BrowserEngine, EnclavePolicyMode, EngineMode, HandId, HandKind, HandState, HandSummary,
    InteractionMode, IsolationLevel,
};
pub use error::{ErrorCode, SahasraError, SahasraResult};
pub use ext::{
    AuditRecord, AuditSink, AuthContext, AuthProvider, CallerSource, DefaultPolicyHook,
    LocalOnlyOverflowScheduler, LocalUidAuthProvider, NoopAuditSink, OverflowMode,
    OverflowScheduler, OverflowTarget, PlacementRequest, PolicyAction, PolicyDecision,
    PolicyEnforcementHook,
};
pub use protocol::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, CreateHandRequest, DaemonEvent,
    HealthResponse, SnapshotMode, SnapshotNode, SnapshotRequest, SnapshotResponse, SwarmRunRequest,
    SwarmRunStatus, SwarmTaskResult, SwarmTaskState, TakeoverRequest,
};
