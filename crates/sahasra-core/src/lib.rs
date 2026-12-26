//! Zero-IO domain models, TOML schemas, control plane DTOs, Open-Core extension traits,
//! and offline Ed25519 entitlement contracts for Sahasra.

pub mod browser_dialogs;
pub mod commercial;
pub mod config;
pub mod domain;
pub mod downloads;
pub mod error;
pub mod execution;
pub mod ext;
pub mod fleet;
pub mod network_detail;
pub mod protocol;
pub mod rbac;
pub mod tabs;

pub use commercial::{
    CommercialFeature, DEFAULT_LICENSE_KEY_ID, DEFAULT_LICENSE_VERIFYING_KEY_BYTES, Edition,
    EntitlementDecision, EntitlementGate, LICENSE_TEXT_PREFIX, LicenseClaims, LicenseKeyRing,
    LicenseStatusResponse, MAX_LICENSE_FILE_BYTES, SignedLicense, load_license_file,
    save_license_file,
};
pub use config::{
    AuditLogLevel, CURRENT_SCHEMA_VERSION, EnclaveConfig, EnclaveSection, EngineSection,
    GlobalConfig, MigrationPolicy, NetworkSection, PolicySection, RoutingMode, SahasraPaths,
    SwarmMeta, SwarmTaskFile, SwarmTaskSpec, validate_enclave_name,
};
pub use domain::{
    BrowserEngine, EnclavePolicyMode, EngineMode, HandId, HandKind, HandState, HandSummary,
    InteractionMode, IsolationLevel,
};
pub use error::{ErrorCode, SahasraError, SahasraResult};
pub use execution::{
    ExecuteRequest, ExecuteResponse, ExecutionEvidence, ExecutionOutcome, ExecutionProgress,
    validate_operation_id,
};
pub use ext::{
    AuditRecord, AuditSink, AuthContext, AuthProvider, CallerSource, DefaultPolicyHook,
    LocalOnlyOverflowScheduler, LocalUidAuthProvider, NoopAuditSink, OverflowMode,
    OverflowScheduler, OverflowTarget, PlacementRequest, PolicyAction, PolicyDecision,
    PolicyEnforcementHook,
};
pub use fleet::{
    CloudNodeHealth, CloudNodeSpec, CloudOverflowScheduler, FleetPlacementDecision, FleetSnapshot,
};
pub use protocol::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, AxStates, CheckedState,
    ClickButton, ClickModifier, ConsoleEntry, ConsoleLogResponse, ConsoleQuery, CreateHandRequest,
    DaemonEvent, HealthResponse, NavigateAction, NavigateRequest, NavigateResponse, NetworkEntry,
    NetworkLogResponse, NetworkQuery, PdfExportRequest, PdfExportResponse, ScreenshotRequest,
    ScreenshotResponse, SelectorState, SnapshotMode, SnapshotNode, SnapshotRequest,
    SnapshotResponse, SwarmRunRequest, SwarmRunStatus, SwarmTaskResult, SwarmTaskState,
    TakeoverRequest,
};
pub use rbac::{
    ApiTokenRecord, BearerTokenAuthProvider, RbacPermission, RbacPolicyHook, RbacRole, ct_eq,
    required_permission_for_action, resolve_highest_role, sha256_bytes, sha256_hex,
    try_resolve_highest_role,
};
