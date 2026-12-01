//! CLI error taxonomy and canonical MVP exit-code mapping (`docs/05` §2.1 & `docs/06` §3.5).

use std::path::PathBuf;

use sahasra_core::{ApiErrorBody, SahasraError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Execution succeeded.
pub const EXIT_OK: i32 = 0;
/// Generic runtime error or unexpected internal failure.
pub const EXIT_RUNTIME_ERR: i32 = 1;
/// Invalid CLI arguments, invalid TOML, invalid license, or reserved MVP command.
pub const EXIT_USAGE_OR_CONFIG: i32 = 2;
/// `sahasrad` daemon is not running or UDS connection/permission failed.
pub const EXIT_DAEMON_UNREACHABLE: i32 = 3;
/// Target Hand, Swarm, or Enclave was not found.
pub const EXIT_NOT_FOUND: i32 = 4;
/// Global RAM budget or maximum concurrent Hand limit exceeded.
pub const EXIT_BUDGET_REJECTED: i32 = 5;
/// Policy gate denial (`human_only` / `supervised` / network block) or active Takeover lock.
pub const EXIT_POLICY_OR_TAKEOVER: i32 = 6;
/// Browser engine unavailable, CDP protocol failure, or execution timeout.
pub const EXIT_ENGINE_TIMEOUT: i32 = 7;
/// Commercial feature requires a higher edition license (`Pro` / `Team` / `CloudHybrid`).
pub const EXIT_LICENSE_REQUIRED: i32 = 8;
/// Interrupted by `SIGINT` / `Ctrl+C`.
pub const EXIT_SIGINT: i32 = 130;

/// Structured JSON error representation emitted by `sahasra --json` on failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliErrorBody {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub retryable: bool,
}

impl From<&ApiErrorBody> for CliErrorBody {
    fn from(body: &ApiErrorBody) -> Self {
        Self {
            code: body.code.as_str().to_owned(),
            message: body.message.clone(),
            hint: body.hint.clone(),
            retryable: body.retryable,
        }
    }
}

/// Unified error type across CLI parsing/validation, UDS HTTP transport, MCP bridge, and TUI.
#[derive(Debug, Error)]
pub enum CliError {
    /// Failed to connect to or communicate with `sahasrad` over the Unix Domain Socket.
    #[error("daemon unreachable at `{}`: {message}", socket.display())]
    DaemonUnreachable { socket: PathBuf, message: String },

    /// Structured error returned inside an [`sahasra_core::ApiEnvelope`] by `sahasrad`.
    #[error("{}: {}", .0.code, .0.message)]
    Server(ApiErrorBody),

    /// Domain, config, or license error originating locally from `sahasra-core`.
    #[error(transparent)]
    Core(#[from] SahasraError),

    /// CLI usage/config error, MVP engine restriction, or reserved Phase 4–6 command.
    #[error("{message}")]
    UsageOrConfig {
        code: String,
        message: String,
        hint: Option<String>,
    },

    /// Operation interrupted by `Ctrl+C` / `SIGINT`.
    #[error("interrupted by user (SIGINT)")]
    Interrupted,

    /// General local I/O or runtime failure.
    #[error("{0}")]
    Runtime(String),
}

impl CliError {
    /// Creates a [`CliError::UsageOrConfig`] error with an optional actionable hint.
    pub fn usage(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: Option<String>,
    ) -> Self {
        Self::UsageOrConfig {
            code: code.into(),
            message: message.into(),
            hint,
        }
    }

    /// Creates a [`CliError::UsageOrConfig`] error for a reserved Phase 4–6 subcommand.
    pub fn reserved_command(command: &str, phase: &str, description: &str) -> Self {
        Self::UsageOrConfig {
            code: "NOT_IMPLEMENTED_IN_MVP".to_owned(),
            message: format!(
                "`sahasra {command}` is reserved for {phase} ({description}) and is not enabled in this MVP build."
            ),
            hint: Some(
                "See `docs/05-mvp-specification.md` §2.3 for the Phase 4-6 roadmap.".to_owned(),
            ),
        }
    }

    /// Creates a [`CliError::UsageOrConfig`] error rejecting `--engine eco` in MVP.
    pub fn eco_engine_not_enabled() -> Self {
        Self::UsageOrConfig {
            code: "ENGINE_NOT_ENABLED_IN_MVP".to_owned(),
            message: "engine mode `eco` is planned for Phase 5 and is not enabled in MVP; use `--engine full`."
                .to_owned(),
            hint: Some(
                "Re-run with `--engine full` (Chromium CDP, default in MVP).".to_owned(),
            ),
        }
    }

    /// Maps this error to its canonical Sahasra CLI process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::DaemonUnreachable { .. } => EXIT_DAEMON_UNREACHABLE,
            Self::Server(body) => body.code.exit_code(),
            Self::Core(err) => err.code().exit_code(),
            Self::UsageOrConfig { .. } => EXIT_USAGE_OR_CONFIG,
            Self::Interrupted => EXIT_SIGINT,
            Self::Runtime(_) => EXIT_RUNTIME_ERR,
        }
    }

    /// Converts this error into a machine-readable [`CliErrorBody`] for `--json` output.
    pub fn to_error_body(&self) -> CliErrorBody {
        match self {
            Self::DaemonUnreachable { socket, message } => CliErrorBody {
                code: "DAEMON_UNREACHABLE".to_owned(),
                message: format!("daemon unreachable at `{}`: {message}", socket.display()),
                hint: Some(
                    "Start the daemon with `sahasra start` or verify `--socket` / `SAHASRA_SOCKET`."
                        .to_owned(),
                ),
                retryable: true,
            },
            Self::Server(body) => CliErrorBody::from(body),
            Self::Core(err) => CliErrorBody::from(&ApiErrorBody::from(err)),
            Self::UsageOrConfig {
                code,
                message,
                hint,
            } => CliErrorBody {
                code: code.clone(),
                message: message.clone(),
                hint: hint.clone(),
                retryable: false,
            },
            Self::Interrupted => CliErrorBody {
                code: "INTERRUPTED".to_owned(),
                message: "interrupted by user (SIGINT)".to_owned(),
                hint: None,
                retryable: false,
            },
            Self::Runtime(message) => CliErrorBody {
                code: "INTERNAL".to_owned(),
                message: message.clone(),
                hint: None,
                retryable: false,
            },
        }
    }
}
