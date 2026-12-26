//! Single-Hand execution contracts. Evidence describes the page, never a site's
//! internal database. An operation ID reserves one attempt, including failures.

use serde::{Deserialize, Serialize};

use crate::{ActKind, ActRequest, ActResponse, ErrorCode, SahasraError, SahasraResult};

// Omission opts out of a guard. An explicit null is a client error and must
// never silently turn a conditional write into an unconditional one.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

/// POST /v1/hands/{id}/execute. Guards and the first requested diff run under
/// the same Hand operation lock as the actions. Old daemons have no such route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "The wire DTO keeps the existing independent MCP and SDK snapshot switches flat"
)]
pub struct ExecuteRequest {
    pub actions: Vec<ActKind>,
    /// Optional unique, caller-generated key. Keep it for read-only reconciliation.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_id: Option<String>,
    /// Absolute UTC cutoff for starting this execution. Never interrupts an
    /// already started batch. Local clients and daemon share a wall clock.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub dispatch_before_unix_ms: Option<u64>,
    /// Reject a stale full-page snapshot before the first action.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_rev: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_tab_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_url: Option<String>,
    /// Diff cursor only. It must never be interpreted as a precondition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rev: Option<u64>,
    #[serde(default)]
    pub return_diff: bool,
    /// Include the complete structured diff for SDKs that consume nodes.
    #[serde(default)]
    pub return_snapshot: bool,
    #[serde(default)]
    pub include_text: bool,
    #[serde(default)]
    pub include_iframes: bool,
    /// A unique piece of visible receipt text, absent when dispatch begins.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect_text: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect_timeout_ms: Option<u64>,
}

impl From<ActRequest> for ExecuteRequest {
    fn from(req: ActRequest) -> Self {
        Self {
            actions: req.actions,
            ..Self::default()
        }
    }
}

impl ExecuteRequest {
    pub fn validate(&self) -> SahasraResult<()> {
        if self.actions.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "act request must contain at least one action".into(),
            ));
        }
        if let Some(id) = &self.operation_id {
            validate_operation_id(id)?;
        }
        if self.return_snapshot && !self.return_diff {
            return Err(SahasraError::InvalidConfig(
                "return_snapshot requires return_diff".into(),
            ));
        }
        if self.if_rev == Some(0)
            || [&self.if_url, &self.if_tab_id, &self.expect_text]
                .into_iter()
                .flatten()
                .any(|s| s.trim().is_empty())
        {
            return Err(SahasraError::InvalidConfig(
                "an execution guard or expectation must not be empty".into(),
            ));
        }
        if let Some(ms) = self.expect_timeout_ms
            && (self.expect_text.is_none() || !(50..=30_000).contains(&ms))
        {
            return Err(SahasraError::InvalidConfig(
                "expect_timeout_ms requires expect_text and must be in 50..=30000".into(),
            ));
        }
        for action in &self.actions {
            action
                .validate_options()
                .map_err(|msg| SahasraError::InvalidConfig(msg.into()))?;
        }
        Ok(())
    }

    /// A simulated engine cannot silently ignore an execution guarantee.
    pub const fn requires_live_execution(&self) -> bool {
        self.operation_id.is_some()
            || self.dispatch_before_unix_ms.is_some()
            || self.if_rev.is_some()
            || self.if_url.is_some()
            || self.if_tab_id.is_some()
            || self.expect_text.is_some()
    }
}

pub fn validate_operation_id(id: &str) -> SahasraResult<()> {
    if !(1..=96).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SahasraError::InvalidConfig(
            "operation_id must be 1..=96 ASCII letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(())
}

/// Terminal 'confirmed' indicates a UI predicate only. Unknown includes a
/// process dying after reservation or during a browser command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcome {
    #[default]
    NotStarted,
    Dispatched,
    Confirmed,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionEvidence {
    ReceiptText,
    Value,
    Text,
    Url,
    Selector,
}

/// Redacted, persistable prefix. Steps are numbered from 1. A failed step
/// can itself have side effects. Never automatically replay a prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Original operation scope, even if a new Hand now owns the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    pub outcome: ExecutionOutcome,
    pub completed_steps: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ExecutionEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteResponse {
    #[serde(flatten)]
    pub act: ActResponse,
    pub execution: ExecutionProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<crate::SnapshotResponse>,
}
