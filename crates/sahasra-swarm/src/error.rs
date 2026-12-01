use sahasra_core::{CommercialFeature, Edition, HandId, SahasraError};
use thiserror::Error;

/// Unified error taxonomy for `sahasra-swarm` scheduling, DAG orchestration,
/// checkpoint persistence, variable templating, and multi-cursor synchronization.
#[derive(Debug, Error)]
pub enum SwarmError {
    #[error("core error: {0}")]
    Core(#[from] SahasraError),

    #[error("invalid swarm configuration: {0}")]
    InvalidConfig(String),

    #[error("swarm run not found: {0}")]
    SwarmNotFound(String),

    #[error("swarm run `{0}` was cancelled")]
    Cancelled(String),

    #[error("task `{task_id}` timed out after {timeout_ms}ms")]
    TaskTimeout { task_id: String, timeout_ms: u64 },

    #[error("task `{task_id}` failed after {attempts} attempt(s): {message}")]
    TaskExecutionFailed {
        task_id: String,
        attempts: u32,
        message: String,
    },

    #[error(
        "entitlement limit exceeded for `{feature}` (edition: {current_edition}, limit: {limit}, requested: {requested}): {hint}"
    )]
    EntitlementLimitExceeded {
        feature: CommercialFeature,
        current_edition: Edition,
        limit: usize,
        requested: usize,
        hint: String,
    },

    #[error("workflow DAG contains a cycle: {0}")]
    DagCycleDetected(String),

    #[error("workflow DAG node not found: {0}")]
    DagNodeNotFound(String),

    #[error("workflow DAG validation error: {0}")]
    DagValidation(String),

    #[error("approval gate `{node_id}` is awaiting human decision: {prompt}")]
    ApprovalRequired { node_id: String, prompt: String },

    #[error("approval gate `{node_id}` was rejected: {reason}")]
    ApprovalRejected { node_id: String, reason: String },

    #[error("checkpoint error: {0}")]
    CheckpointError(String),

    #[error("missing template variable `{variable}` in template `{redacted_template}`")]
    MissingTemplateVariable {
        variable: String,
        redacted_template: String,
    },

    #[error("invalid template syntax: {0}")]
    InvalidTemplateSyntax(String),

    #[error("multi-cursor sync group not found: {0}")]
    SyncGroupNotFound(String),

    #[error("multi-cursor hand `{hand_id}` not registered in group `{group_id}`")]
    SyncHandNotFound { group_id: String, hand_id: HandId },

    #[error("multi-cursor policy denied for enclave `{enclave}`: {reason}")]
    MultiCursorPolicyDenied { enclave: String, reason: String },
}

/// Convenience result alias backed by [`SwarmError`].
pub type SwarmResult<T> = Result<T, SwarmError>;

impl SwarmError {
    /// Returns `true` if a failed execution error may succeed on retry.
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Core(err) => err.is_retryable(),
            Self::TaskTimeout { .. } | Self::TaskExecutionFailed { .. } => true,
            _ => false,
        }
    }
}
