//! Unified error taxonomy and HTTP/exit-code mapping for Sahasra.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::commercial::{CommercialFeature, Edition};
use crate::domain::HandState;

/// Machine-readable error codes emitted across CLI, REST, WebSocket, and MCP layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidConfig,
    EnclaveNotFound,
    HandNotFound,
    NetworkRequestNotFound,
    InvalidStateTransition,
    RamBudgetExceeded,
    BrowserNotFound,
    ProtocolError,
    TargetNotActionable,
    ValueMismatch,
    ConfirmationFailed,
    PreconditionFailed,
    OperationConflict,
    OperationNotFound,
    VaultError,
    NetworkBlocked,
    PolicyDenied,
    LicenseRequired,
    InvalidLicense,
    Internal,
}

impl ErrorCode {
    /// Returns the canonical `SCREAMING_SNAKE_CASE` wire code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidConfig => "INVALID_CONFIG",
            Self::EnclaveNotFound => "ENCLAVE_NOT_FOUND",
            Self::HandNotFound => "HAND_NOT_FOUND",
            Self::NetworkRequestNotFound => "NETWORK_REQUEST_NOT_FOUND",
            Self::InvalidStateTransition => "INVALID_STATE_TRANSITION",
            Self::RamBudgetExceeded => "RAM_BUDGET_EXCEEDED",
            Self::BrowserNotFound => "BROWSER_NOT_FOUND",
            Self::ProtocolError => "PROTOCOL_ERROR",
            Self::TargetNotActionable => "TARGET_NOT_ACTIONABLE",
            Self::ValueMismatch => "VALUE_MISMATCH",
            Self::ConfirmationFailed => "CONFIRMATION_FAILED",
            Self::PreconditionFailed => "PRECONDITION_FAILED",
            Self::OperationConflict => "OPERATION_CONFLICT",
            Self::OperationNotFound => "OPERATION_NOT_FOUND",
            Self::VaultError => "VAULT_ERROR",
            Self::NetworkBlocked => "NETWORK_BLOCKED",
            Self::PolicyDenied => "POLICY_DENIED",
            Self::LicenseRequired => "LICENSE_REQUIRED",
            Self::InvalidLicense => "INVALID_LICENSE",
            Self::Internal => "INTERNAL",
        }
    }

    /// Maps this error code to a standard HTTP status code.
    pub const fn http_status(self) -> u16 {
        match self {
            Self::InvalidConfig => 400,
            Self::InvalidLicense => 401,
            Self::LicenseRequired => 402,
            Self::NetworkBlocked | Self::PolicyDenied => 403,
            Self::EnclaveNotFound
            | Self::HandNotFound
            | Self::NetworkRequestNotFound
            | Self::OperationNotFound => 404,
            Self::InvalidStateTransition
            | Self::TargetNotActionable
            | Self::ValueMismatch
            | Self::ConfirmationFailed
            | Self::OperationConflict => 409,
            Self::PreconditionFailed => 412,
            Self::RamBudgetExceeded => 429,
            Self::ProtocolError => 502,
            Self::BrowserNotFound => 503,
            Self::VaultError | Self::Internal => 500,
        }
    }

    /// Maps this error code to the canonical MVP CLI exit code (`docs/05` §2.1 & `docs/06` §3.5).
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::InvalidConfig | Self::InvalidLicense => 2,
            Self::EnclaveNotFound
            | Self::HandNotFound
            | Self::NetworkRequestNotFound
            | Self::OperationNotFound => 4,
            Self::RamBudgetExceeded => 5,
            Self::PolicyDenied | Self::NetworkBlocked => 6,
            Self::BrowserNotFound
            | Self::ProtocolError
            | Self::TargetNotActionable
            | Self::ValueMismatch
            | Self::ConfirmationFailed
            | Self::PreconditionFailed
            | Self::OperationConflict => 7,
            Self::LicenseRequired => 8,
            Self::InvalidStateTransition | Self::VaultError | Self::Internal => 1,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Unified domain, configuration, protocol, policy, and licensing error type.
#[derive(Debug, Error)]
pub enum SahasraError {
    #[error("{source}")]
    ExecutionFailed {
        source: Box<Self>,
        progress: Box<crate::ExecutionProgress>,
    },

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("enclave not found: {0}")]
    EnclaveNotFound(String),

    #[error("hand not found: {0}")]
    HandNotFound(String),

    #[error("network request is not retained on the current Hand target")]
    NetworkRequestNotFound,

    #[error("invalid hand state transition from `{from}` to `{to}`")]
    InvalidStateTransition { from: HandState, to: HandState },

    #[error(
        "RAM budget exceeded: requested {requested_mb} MiB, currently using {used_mb} MiB of {limit_mb} MiB limit"
    )]
    RamBudgetExceeded {
        requested_mb: u64,
        used_mb: u64,
        limit_mb: u64,
    },

    #[error("browser engine not found: {0}")]
    BrowserNotFound(String),

    #[error("protocol error: {0}")]
    ProtocolError(String),

    #[error("target is not actionable: {0}")]
    TargetNotActionable(String),

    /// The initial limit check runs before focus, selection or editing.
    #[error("target is not actionable: replacement text exceeds maxlength")]
    InputTooLong,

    #[error("target did not retain the requested text after input")]
    ValueMismatch,

    #[error("the requested browser state was not confirmed")]
    ConfirmationFailed,

    #[error("browser action precondition failed: {0}")]
    PreconditionFailed(String),

    #[error("operation ID already used; inspect its outcome before taking any further action")]
    OperationConflict,

    #[error("no operation record was found for this Hand and principal")]
    OperationNotFound,

    #[error("vault error: {0}")]
    VaultError(String),

    #[error("network blocked: {0}")]
    NetworkBlocked(String),

    #[error("policy denied: {0}")]
    PolicyDenied(String),

    #[error(
        "feature `{feature}` requires {required_edition} edition (current: {current_edition}): {hint}"
    )]
    LicenseRequired {
        feature: CommercialFeature,
        required_edition: Edition,
        current_edition: Edition,
        hint: String,
    },

    #[error("invalid license: {0}")]
    InvalidLicense(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl SahasraError {
    /// Returns the stable machine-readable [`ErrorCode`] for this error.
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::ExecutionFailed { source, .. } => source.code(),
            Self::InvalidConfig(_) => ErrorCode::InvalidConfig,
            Self::EnclaveNotFound(_) => ErrorCode::EnclaveNotFound,
            Self::HandNotFound(_) => ErrorCode::HandNotFound,
            Self::NetworkRequestNotFound => ErrorCode::NetworkRequestNotFound,
            Self::InvalidStateTransition { .. } => ErrorCode::InvalidStateTransition,
            Self::RamBudgetExceeded { .. } => ErrorCode::RamBudgetExceeded,
            Self::BrowserNotFound(_) => ErrorCode::BrowserNotFound,
            Self::ProtocolError(_) => ErrorCode::ProtocolError,
            Self::TargetNotActionable(_) | Self::InputTooLong => ErrorCode::TargetNotActionable,
            Self::ValueMismatch => ErrorCode::ValueMismatch,
            Self::ConfirmationFailed => ErrorCode::ConfirmationFailed,
            Self::PreconditionFailed(_) => ErrorCode::PreconditionFailed,
            Self::OperationConflict => ErrorCode::OperationConflict,
            Self::OperationNotFound => ErrorCode::OperationNotFound,
            Self::VaultError(_) => ErrorCode::VaultError,
            Self::NetworkBlocked(_) => ErrorCode::NetworkBlocked,
            Self::PolicyDenied(_) => ErrorCode::PolicyDenied,
            Self::LicenseRequired { .. } => ErrorCode::LicenseRequired,
            Self::InvalidLicense(_) => ErrorCode::InvalidLicense,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }

    /// Returns the corresponding HTTP status code for control-plane REST responses.
    pub const fn http_status(&self) -> u16 {
        self.code().http_status()
    }

    /// Returns whether retrying the operation later may succeed without config changes.
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RamBudgetExceeded { .. } | Self::ProtocolError(_)
        )
    }

    /// Returns an actionable user/agent recovery hint when available.
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::ExecutionFailed { source, progress } => {
                if progress.outcome == crate::ExecutionOutcome::NotStarted {
                    source.hint()
                } else {
                    Some("Do not replay. Inspect the operation and read the current page to reconcile the completed steps.".into())
                }
            }
            Self::RamBudgetExceeded { .. } => Some(
                "Hibernate an idle hand with `sahasra hand hibernate <id>` or raise `max_ram_mb`."
                    .to_owned(),
            ),
            Self::BrowserNotFound(_) => Some(
                "Install Chromium/Chrome or configure `chromium_bin` / `SAHASRA_CHROMIUM_BIN`."
                    .to_owned(),
            ),
            Self::TargetNotActionable(_) | Self::InputTooLong => Some(
                "Inspect the page with hand_snapshot and resolve the blocked control before trying again.".to_owned(),
            ),
            Self::ValueMismatch | Self::ConfirmationFailed | Self::OperationConflict => Some(
                "Do not repeat the write. Check the operation and read back the saved state.".to_owned(),
            ),
            Self::PreconditionFailed(_) => Some(
                "Refresh the snapshot and verify the current page and target before acting.".to_owned(),
            ),
            Self::LicenseRequired { hint, .. } => Some(hint.clone()),
            Self::InvalidLicense(_) => {
                Some("Verify your `SAHASRA-LIC-V1` license key or renew if expired.".to_owned())
            }
            _ => None,
        }
    }
}

/// Convenience result alias backed by [`SahasraError`].
pub type SahasraResult<T> = std::result::Result<T, SahasraError>;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_and_http_statuses_are_consistent() {
        let cases: Vec<(SahasraError, ErrorCode, u16)> = vec![
            (
                SahasraError::InvalidConfig("bad".into()),
                ErrorCode::InvalidConfig,
                400,
            ),
            (
                SahasraError::EnclaveNotFound("qa".into()),
                ErrorCode::EnclaveNotFound,
                404,
            ),
            (
                SahasraError::HandNotFound("h9".into()),
                ErrorCode::HandNotFound,
                404,
            ),
            (
                SahasraError::InvalidStateTransition {
                    from: HandState::Closed,
                    to: HandState::Running,
                },
                ErrorCode::InvalidStateTransition,
                409,
            ),
            (
                SahasraError::RamBudgetExceeded {
                    requested_mb: 512,
                    used_mb: 1800,
                    limit_mb: 2048,
                },
                ErrorCode::RamBudgetExceeded,
                429,
            ),
            (
                SahasraError::BrowserNotFound("chromium".into()),
                ErrorCode::BrowserNotFound,
                503,
            ),
            (
                SahasraError::ProtocolError("cdp timeout".into()),
                ErrorCode::ProtocolError,
                502,
            ),
            (
                SahasraError::VaultError("keychain locked".into()),
                ErrorCode::VaultError,
                500,
            ),
            (
                SahasraError::NetworkBlocked("deny_domains".into()),
                ErrorCode::NetworkBlocked,
                403,
            ),
            (
                SahasraError::PolicyDenied("human_only".into()),
                ErrorCode::PolicyDenied,
                403,
            ),
            (
                SahasraError::LicenseRequired {
                    feature: CommercialFeature::DeskAdvancedSwarmGrid,
                    required_edition: Edition::Pro,
                    current_edition: Edition::Community,
                    hint: "upgrade".into(),
                },
                ErrorCode::LicenseRequired,
                402,
            ),
            (
                SahasraError::InvalidLicense("bad signature".into()),
                ErrorCode::InvalidLicense,
                401,
            ),
            (
                SahasraError::Internal("boom".into()),
                ErrorCode::Internal,
                500,
            ),
        ];

        for (err, expected_code, expected_status) in cases {
            assert_eq!(err.code(), expected_code);
            assert_eq!(err.http_status(), expected_status);
            assert!(!err.to_string().is_empty());
        }
    }

    #[test]
    fn blocked_target_is_distinct_from_a_retryable_engine_error() {
        let err = SahasraError::TargetNotActionable("target is disabled".into());
        assert_eq!(err.code().as_str(), "TARGET_NOT_ACTIONABLE");
        assert_eq!(err.http_status(), 409);
        assert!(!err.is_retryable());
        assert!(err.hint().is_some());
    }

    #[test]
    fn error_code_serializes_screaming_snake_case() {
        let raw = serde_json::to_string(&ErrorCode::RamBudgetExceeded).unwrap();
        assert_eq!(raw, "\"RAM_BUDGET_EXCEEDED\"");
        let parsed: ErrorCode = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, ErrorCode::RamBudgetExceeded);
    }
}
