//! Phase 4–6 control-plane DTOs and services for `sahasrad`:
//! - Hand hibernation and cross-engine migration contracts ([`HibernateRequest`],
//!   [`HibernateResponse`], [`MigrateRequest`], [`MigrationReport`])
//! - `petgraph`-backed workflow DAG execution with browser, CLI, and approval-gate nodes
//!   ([`DagService`])
//! - Secret-redacting Multi-Cursor synchronization service ([`MultiCursorService`])
//! - Live per-enclave loopback HTTP/CONNECT proxy lifecycle management ([`EnclaveProxyManager`])
//! - Graceful daemon shutdown DTOs ([`ShutdownRequest`], [`ShutdownResponse`]) and unified
//!   orchestration facade ([`Phase456Manager`])

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock as StdRwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sahasra_core::{
    ActKind, AuditRecord, AuditSink, AuthContext, AuthProvider, BrowserEngine, CallerSource,
    DaemonEvent, EnclaveConfig, EngineMode, HandId, HandKind, HandState, PolicyAction,
    PolicyDecision, PolicyEnforcementHook, RoutingMode, SahasraError, SahasraResult, SnapshotNode,
    validate_enclave_name,
};
use sahasra_net::{LoopbackProxyConfig, LoopbackProxyServer, UpstreamProxyConfig};
use sahasra_swarm::{
    BoxFuture, DEFAULT_SYNC_CHANNEL_CAPACITY, DagCheckpoint, DagNodeKind, DagNodeSpec,
    DagNodeStatus, DagRunOutcome, DagRunState, DagRunner, FollowerDeliveryStatus, FollowerReceipt,
    HandTaskExecutor, HandTaskInput, HandTaskOutput, MultiCursorBus, MultiCursorDispatch,
    REDACTED_PLACEHOLDER, SemanticAction, SemanticTarget, SwarmError, SwarmResult, SyncGroupConfig,
    TemplateRenderer, VariableContext, WorkflowDag,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock, broadcast};

use crate::integrations::NetPolicyGuard;
use crate::phase7_control::RequestAuthContext;

const MAX_DAG_WAIT_ACTION_MS: u64 = 2_000;
const MAX_CLI_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_CLI_ENV_ENTRIES: usize = 256;
const MAX_CLI_ENV_VALUE_BYTES: usize = 256 * 1024;
const DEFAULT_DAG_CONCURRENCY: usize = 4;

const fn default_dag_concurrency() -> usize {
    DEFAULT_DAG_CONCURRENCY
}

const fn default_true() -> bool {
    true
}

fn redacted_map_debug(map: &BTreeMap<String, String>) -> BTreeMap<&str, &str> {
    map.keys()
        .map(|key| (key.as_str(), REDACTED_PLACEHOLDER))
        .collect()
}

// -----------------------------------------------------------------------------
// 1. Hibernate DTOs
// -----------------------------------------------------------------------------

/// Request DTO for `POST /v1/hands/{id}/hibernate`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HibernateRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// Response DTO for `POST /v1/hands/{id}/hibernate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HibernateResponse {
    pub hand_id: HandId,
    pub previous_state: HandState,
    pub state: HandState,
    pub child_processes: usize,
    pub rss_mb: u64,
    pub checkpoint_saved: bool,
    pub url: Option<String>,
    pub cookies_saved: usize,
    pub local_storage_keys: usize,
}

// -----------------------------------------------------------------------------
// 2. Cross-Engine Migration DTOs
// -----------------------------------------------------------------------------

/// Request DTO for `POST /v1/hands/{id}/migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateRequest {
    #[serde(alias = "to_mode", alias = "mode")]
    pub target_mode: EngineMode,
    #[serde(default, alias = "to_engine", alias = "engine")]
    pub target_engine: Option<BrowserEngine>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Structured migration report returned by `POST /v1/hands/{id}/migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    pub hand_id: HandId,
    pub from_mode: EngineMode,
    pub to_mode: EngineMode,
    pub from_engine: BrowserEngine,
    pub to_engine: BrowserEngine,
    pub url: Option<String>,
    pub url_preserved: bool,
    pub cookies_migrated: usize,
    pub cookies_total: usize,
    pub local_storage_migrated: usize,
    pub local_storage_total: usize,
    pub dom_state_preserved: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Honest warnings describing non-migratable browser state (e.g. IndexedDB / ServiceWorker).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Machine-readable identifiers for state classes that are not migrated across engines.
    #[serde(default)]
    pub non_migratable_items: Vec<String>,
}

impl MigrationReport {
    /// Returns honest default `(warnings, non_migratable_items)` for a cross-engine migration.
    pub fn default_non_migratable(noop: bool) -> (Vec<String>, Vec<String>) {
        if noop {
            (Vec::new(), Vec::new())
        } else {
            (
                vec![
                    "IndexedDB and ServiceWorker registrations are not migrated across browser engine transitions"
                        .to_owned(),
                ],
                vec!["indexeddb".to_owned(), "service_worker".to_owned()],
            )
        }
    }
}

// -----------------------------------------------------------------------------
// 3. Workflow DAG DTOs & Service
// -----------------------------------------------------------------------------

/// Declarative node specification submitted to `POST /v1/dags/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeSpecDto {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub actions: Vec<ActKind>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub required_reviewers: u32,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub retry_max: u32,
}

/// Request DTO for `POST /v1/dags/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagRunRequest {
    #[serde(alias = "workflow_name")]
    pub name: String,
    #[serde(default = "default_dag_concurrency")]
    pub concurrency: usize,
    #[serde(default)]
    pub enclave: Option<String>,
    pub nodes: Vec<DagNodeSpecDto>,
}

/// Request DTO for `POST /v1/dags/runs/{id}/approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagApproveRequest {
    pub node_id: String,
    #[serde(default = "default_true")]
    pub approved: bool,
    #[serde(default)]
    pub reviewer: Option<String>,
    #[serde(default, alias = "reason")]
    pub note: Option<String>,
}

/// Request DTO for `POST /v1/dags/runs/{id}/resume`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DagResumeRequest {
    #[serde(default)]
    pub concurrency: Option<usize>,
}

/// Per-node status snapshot included inside [`DagRunSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeStatusDto {
    pub node_id: String,
    pub kind: String,
    pub status: DagNodeStatus,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<HandId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

/// Structured summary of a workflow DAG run returned by `/v1/dags/runs*` endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagRunSummary {
    pub run_id: String,
    pub workflow_name: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enclaves: Vec<String>,
    #[serde(default)]
    pub pending_gates: Vec<String>,
    #[serde(default)]
    pub failed_nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_gate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    pub total_nodes: usize,
    pub completed_nodes: usize,
    pub executed_waves: Vec<Vec<String>>,
    pub nodes: Vec<DagNodeStatusDto>,
    pub checkpoint: DagCheckpoint,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

struct DagExecContext<'a> {
    auth: &'a AuthContext,
    caller_source: CallerSource,
    enclave_cfg: &'a EnclaveConfig,
    enclave: &'a str,
    hand_id: &'a HandId,
}

struct DagNodeExecutor {
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    net_guard: Arc<NetPolicyGuard>,
    auth_provider: Arc<dyn AuthProvider>,
    audit_sink: Arc<dyn AuditSink>,
    next_hand_seq: Arc<AtomicU64>,
    caller: Option<RequestAuthContext>,
}

impl fmt::Debug for DagNodeExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DagNodeExecutor")
            .field("net_guard", &self.net_guard)
            .field("next_hand_seq", &self.next_hand_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl DagNodeExecutor {
    fn new(
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        net_guard: Arc<NetPolicyGuard>,
        auth_provider: Arc<dyn AuthProvider>,
        audit_sink: Arc<dyn AuditSink>,
        next_hand_seq: Arc<AtomicU64>,
        caller: Option<RequestAuthContext>,
    ) -> Self {
        Self {
            policy_hook,
            net_guard,
            auth_provider,
            audit_sink,
            next_hand_seq,
            caller,
        }
    }

    async fn enforce_policy(
        &self,
        auth: &AuthContext,
        caller_source: CallerSource,
        enclave_cfg: &EnclaveConfig,
        action: &PolicyAction,
    ) -> SwarmResult<()> {
        match self
            .policy_hook
            .enforce(auth, caller_source, enclave_cfg, action)
            .await
            .map_err(SwarmError::Core)?
        {
            PolicyDecision::Allow => Ok(()),
            PolicyDecision::Deny { reason } | PolicyDecision::RequireApproval { reason } => {
                Err(SwarmError::Core(SahasraError::PolicyDenied(reason)))
            }
        }
    }

    async fn execute_inner(&self, input: HandTaskInput) -> SwarmResult<HandTaskOutput> {
        let (auth, caller_source) = match &self.caller {
            Some(req_auth) => {
                req_auth
                    .require_enclave(&input.enclave)
                    .map_err(SwarmError::Core)?;
                (req_auth.auth.clone(), req_auth.caller_source)
            }
            None => (
                self.auth_provider
                    .authenticate(None)
                    .await
                    .map_err(SwarmError::Core)?,
                CallerSource::HumanLocal,
            ),
        };
        let enclave_cfg = self.net_guard.resolve_enclave(&input.enclave).await;

        self.enforce_policy(
            &auth,
            caller_source,
            &enclave_cfg,
            &PolicyAction::CreateHand,
        )
        .await?;

        let seq = self
            .next_hand_seq
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let hand_id = HandId::new(format!("dag-h{seq}"));
        let ctx = DagExecContext {
            auth: &auth,
            caller_source,
            enclave_cfg: &enclave_cfg,
            enclave: &input.enclave,
            hand_id: &hand_id,
        };

        match input.kind {
            HandKind::Browser => self.execute_browser_node(&ctx, &input).await,
            HandKind::Cli => self.execute_cli_node(&ctx, &input).await,
            other => Err(SwarmError::InvalidConfig(format!(
                "unsupported DAG node hand kind `{other}` on node `{}`",
                input.task_id
            ))),
        }
    }

    async fn execute_browser_node(
        &self,
        ctx: &DagExecContext<'_>,
        input: &HandTaskInput,
    ) -> SwarmResult<HandTaskOutput> {
        let mut final_url = "about:blank".to_owned();
        let mut snapshot_rev = 1_u64;

        if let Some(raw_url) = input.url.as_deref() {
            let trimmed = raw_url.trim();
            if !trimmed.is_empty() {
                self.enforce_navigation(ctx, trimmed).await?;
                trimmed.clone_into(&mut final_url);
            }
        }

        for action in &input.actions {
            self.apply_browser_action(ctx, action, &mut final_url, &mut snapshot_rev)
                .await?;
        }

        let audit = AuditRecord::new(
            ctx.enclave,
            Some(ctx.hand_id.clone()),
            &ctx.auth.principal,
            "dag.node.browser",
            "ok",
            serde_json::json!({
                "task_id": input.task_id,
                "url": final_url,
                "snapshot_rev": snapshot_rev,
            }),
        );
        self.audit_sink
            .record(&audit)
            .await
            .map_err(SwarmError::Core)?;

        let mut artifacts = BTreeMap::new();
        artifacts.insert("url".to_owned(), serde_json::json!(final_url));
        artifacts.insert("snapshot_rev".to_owned(), serde_json::json!(snapshot_rev));

        Ok(HandTaskOutput {
            hand_id: ctx.hand_id.clone(),
            url: Some(final_url.clone()),
            snapshot_rev: Some(snapshot_rev),
            output: Some(format!("ok: {final_url}")),
            artifacts,
        })
    }

    async fn execute_cli_node(
        &self,
        ctx: &DagExecContext<'_>,
        input: &HandTaskInput,
    ) -> SwarmResult<HandTaskOutput> {
        let Some(command) = input.command.as_deref() else {
            return Err(SwarmError::InvalidConfig(format!(
                "cli DAG node `{}` is missing command arguments",
                input.task_id
            )));
        };
        let Some((program_raw, args)) = command.split_first() else {
            return Err(SwarmError::InvalidConfig(format!(
                "cli DAG node `{}` must specify a non-empty command",
                input.task_id
            )));
        };
        let program = program_raw.trim();
        if program.is_empty() || program.contains('\0') {
            return Err(SwarmError::InvalidConfig(format!(
                "cli DAG node `{}` has an invalid program name",
                input.task_id
            )));
        }

        validate_cli_env(&input.task_id, &input.env)?;

        self.enforce_policy(
            ctx.auth,
            ctx.caller_source,
            ctx.enclave_cfg,
            &PolicyAction::ExecuteAction {
                action_name: format!("cli:{program}"),
                url: None,
            },
        )
        .await?;

        let exec =
            run_cli_subprocess(program, args, &input.env, &input.task_id, input.attempt).await?;
        self.record_cli_audit(ctx, &input.task_id, program, exec.exit_code, exec.success)
            .await;

        if !exec.success {
            let detail = if exec.stderr_text.is_empty() {
                format!(
                    "cli command `{program}` exited with status {}",
                    exec.exit_code
                )
            } else {
                format!(
                    "cli command `{program}` exited with status {}: {}",
                    exec.exit_code, exec.stderr_text
                )
            };
            return Err(SwarmError::TaskExecutionFailed {
                task_id: input.task_id.clone(),
                attempts: input.attempt,
                message: detail,
            });
        }

        let mut artifacts = BTreeMap::new();
        artifacts.insert("exit_code".to_owned(), serde_json::json!(exec.exit_code));
        if !exec.stderr_text.is_empty() {
            artifacts.insert("stderr".to_owned(), serde_json::json!(exec.stderr_text));
        }
        if exec.truncated {
            artifacts.insert("truncated".to_owned(), serde_json::Value::Bool(true));
        }

        Ok(HandTaskOutput {
            hand_id: ctx.hand_id.clone(),
            url: None,
            snapshot_rev: None,
            output: Some(exec.stdout_text),
            artifacts,
        })
    }

    async fn record_cli_audit(
        &self,
        ctx: &DagExecContext<'_>,
        task_id: &str,
        program: &str,
        exit_code: i32,
        success: bool,
    ) {
        let outcome = if success { "ok" } else { "error" };
        let audit = AuditRecord::new(
            ctx.enclave,
            Some(ctx.hand_id.clone()),
            &ctx.auth.principal,
            "dag.node.cli",
            outcome,
            serde_json::json!({
                "task_id": task_id,
                "program": program,
                "exit_code": exit_code,
            }),
        );
        if let Err(audit_err) = self.audit_sink.record(&audit).await {
            tracing::warn!(
                hand_id = %ctx.hand_id,
                task_id,
                error = %audit_err,
                "failed to persist CLI DAG node audit record"
            );
        }
    }

    async fn enforce_navigation(&self, ctx: &DagExecContext<'_>, url: &str) -> SwarmResult<()> {
        self.enforce_policy(
            ctx.auth,
            ctx.caller_source,
            ctx.enclave_cfg,
            &PolicyAction::Navigate {
                url: url.to_owned(),
            },
        )
        .await?;

        match self
            .net_guard
            .check_url(
                ctx.enclave,
                url,
                Some(ctx.hand_id.clone()),
                &ctx.auth.principal,
            )
            .await
        {
            Ok((_, audit)) => {
                self.audit_sink
                    .record(&audit)
                    .await
                    .map_err(SwarmError::Core)?;
                Ok(())
            }
            Err((blocked_err, audit)) => {
                if let Err(audit_err) = self.audit_sink.record(&audit).await {
                    tracing::warn!(
                        hand_id = %ctx.hand_id,
                        enclave = %ctx.enclave,
                        error = %audit_err,
                        "failed to persist blocked network audit record for DAG browser node"
                    );
                }
                Err(SwarmError::Core(blocked_err))
            }
        }
    }

    async fn enforce_execute_action(
        &self,
        ctx: &DagExecContext<'_>,
        action_name: &str,
        current_url: &str,
    ) -> SwarmResult<()> {
        self.enforce_policy(
            ctx.auth,
            ctx.caller_source,
            ctx.enclave_cfg,
            &PolicyAction::ExecuteAction {
                action_name: action_name.to_owned(),
                url: Some(current_url.to_owned()),
            },
        )
        .await
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one exhaustive arm per protocol action"
    )]
    async fn apply_browser_action(
        &self,
        ctx: &DagExecContext<'_>,
        action: &ActKind,
        final_url: &mut String,
        snapshot_rev: &mut u64,
    ) -> SwarmResult<()> {
        match action {
            ActKind::Drag { .. } => Err(SwarmError::Core(SahasraError::ProtocolError(
                "drag is not supported by the simulated DAG browser engine".to_owned(),
            ))),
            ActKind::PointerClick { .. }
            | ActKind::FillDigits { .. }
            | ActKind::WaitForValue { .. }
            | ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Focus { .. }
            | ActKind::DoubleClick { .. } => Err(SwarmError::Core(SahasraError::ProtocolError(
                "native form actions are not supported by the simulated DAG browser engine"
                    .to_owned(),
            ))),
            ActKind::Navigate { url } => {
                let target = url.trim();
                if target.is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "navigate action requires a non-empty url".to_owned(),
                    )));
                }
                self.enforce_navigation(ctx, target).await?;
                target.clone_into(final_url);
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitMs { ms } => {
                self.enforce_execute_action(ctx, "wait_ms", final_url)
                    .await?;
                if *ms > 0 {
                    tokio::time::sleep(Duration::from_millis((*ms).min(MAX_DAG_WAIT_ACTION_MS)))
                        .await;
                }
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Click { .. } => {
                self.enforce_execute_action(ctx, "click", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Type { .. } => {
                self.enforce_execute_action(ctx, "type", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Key { key } => {
                if key.trim().is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "key action requires a non-empty key name".to_owned(),
                    )));
                }
                self.enforce_execute_action(ctx, "key", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Eval { expression } => {
                if expression.trim().is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "eval action requires a non-empty expression".to_owned(),
                    )));
                }
                self.enforce_execute_action(ctx, "eval", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Hover { .. } => {
                self.enforce_execute_action(ctx, "hover", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Select { .. } => {
                self.enforce_execute_action(ctx, "select", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Scroll { .. } => {
                self.enforce_execute_action(ctx, "scroll", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForText { .. } => {
                self.enforce_execute_action(ctx, "wait_for_text", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForUrl { .. } => {
                self.enforce_execute_action(ctx, "wait_for_url", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForSelector { .. } => {
                self.enforce_execute_action(ctx, "wait_for_selector", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Upload { .. } => {
                self.enforce_execute_action(ctx, "upload", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
        }
    }
}

impl HandTaskExecutor for DagNodeExecutor {
    fn execute(&self, input: HandTaskInput) -> BoxFuture<'_, SwarmResult<HandTaskOutput>> {
        Box::pin(self.execute_inner(input))
    }
}

struct CliExecResult {
    success: bool,
    exit_code: i32,
    stdout_text: String,
    stderr_text: String,
    truncated: bool,
}

async fn run_cli_subprocess(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    task_id: &str,
    attempt: u32,
) -> SwarmResult<CliExecResult> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|err| SwarmError::TaskExecutionFailed {
        task_id: task_id.to_owned(),
        attempts: attempt,
        message: format!("failed to spawn cli command `{program}`: {err}"),
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (stdout_res, stderr_res) = tokio::join!(
        read_optional_stream_bounded(stdout_pipe, MAX_CLI_OUTPUT_BYTES),
        read_optional_stream_bounded(stderr_pipe, MAX_CLI_OUTPUT_BYTES),
    );

    let (stdout_bytes, stdout_truncated) =
        stdout_res.map_err(|err| SwarmError::TaskExecutionFailed {
            task_id: task_id.to_owned(),
            attempts: attempt,
            message: format!("failed reading stdout from `{program}`: {err}"),
        })?;
    let (stderr_bytes, stderr_truncated) =
        stderr_res.map_err(|err| SwarmError::TaskExecutionFailed {
            task_id: task_id.to_owned(),
            attempts: attempt,
            message: format!("failed reading stderr from `{program}`: {err}"),
        })?;

    let status = child
        .wait()
        .await
        .map_err(|err| SwarmError::TaskExecutionFailed {
            task_id: task_id.to_owned(),
            attempts: attempt,
            message: format!("failed waiting for cli command `{program}`: {err}"),
        })?;

    Ok(CliExecResult {
        success: status.success(),
        exit_code: status.code().unwrap_or(-1),
        stdout_text: String::from_utf8_lossy(&stdout_bytes)
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
        stderr_text: String::from_utf8_lossy(&stderr_bytes)
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
        truncated: stdout_truncated || stderr_truncated,
    })
}

fn validate_cli_env(task_id: &str, env: &BTreeMap<String, String>) -> SwarmResult<()> {
    if env.len() > MAX_CLI_ENV_ENTRIES {
        return Err(SwarmError::InvalidConfig(format!(
            "cli DAG node `{task_id}` exceeds maximum environment variable count ({MAX_CLI_ENV_ENTRIES})"
        )));
    }
    for (key, value) in env {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(SwarmError::InvalidConfig(format!(
                "cli DAG node `{task_id}` contains an invalid environment variable name `{key}`"
            )));
        }
        if value.contains('\0') || value.len() > MAX_CLI_ENV_VALUE_BYTES {
            return Err(SwarmError::InvalidConfig(format!(
                "cli DAG node `{task_id}` contains an invalid or oversized value for env `{key}`"
            )));
        }
    }
    Ok(())
}

async fn read_optional_stream_bounded<R: AsyncRead + Unpin>(
    stream: Option<R>,
    max_bytes: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let Some(mut reader) = stream else {
        return Ok((Vec::new(), false));
    };
    let mut buf = Vec::new();
    let mut truncated = false;
    let mut chunk = [0_u8; 4096];
    loop {
        let read_len = reader.read(&mut chunk).await?;
        if read_len == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining > 0 {
            let take = read_len.min(remaining);
            buf.extend_from_slice(&chunk[..take]);
            if take < read_len {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((buf, truncated))
}

#[derive(Debug, Clone)]
struct StoredDagRun {
    dag: WorkflowDag,
    enclaves: Vec<String>,
    concurrency: usize,
    state: DagRunState,
    executed_waves: Vec<Vec<String>>,
    checkpoint: DagCheckpoint,
    op_lock: Arc<Mutex<()>>,
}

/// Control-plane service managing [`WorkflowDag`] execution, checkpointing, and human approval gates.
pub struct DagService {
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    net_guard: Arc<NetPolicyGuard>,
    auth_provider: Arc<dyn AuthProvider>,
    audit_sink: Arc<dyn AuditSink>,
    next_hand_seq: Arc<AtomicU64>,
    events: broadcast::Sender<DaemonEvent>,
    runs: RwLock<BTreeMap<String, StoredDagRun>>,
    checkpoint_dir: Option<PathBuf>,
}

impl fmt::Debug for DagService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DagService")
            .field("net_guard", &self.net_guard)
            .field("checkpoint_dir", &self.checkpoint_dir)
            .finish_non_exhaustive()
    }
}

impl DagService {
    /// Creates a new [`DagService`] wired to the daemon event bus, policy hook, network guard,
    /// auth provider, and audit sink.
    pub fn new(
        events: broadcast::Sender<DaemonEvent>,
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        net_guard: Arc<NetPolicyGuard>,
        auth_provider: Arc<dyn AuthProvider>,
        audit_sink: Arc<dyn AuditSink>,
    ) -> Self {
        Self {
            policy_hook,
            net_guard,
            auth_provider,
            audit_sink,
            next_hand_seq: Arc::new(AtomicU64::new(0)),
            events,
            runs: RwLock::new(BTreeMap::new()),
            checkpoint_dir: None,
        }
    }

    fn make_executor(&self, caller: Option<RequestAuthContext>) -> Arc<dyn HandTaskExecutor> {
        Arc::new(DagNodeExecutor::new(
            Arc::clone(&self.policy_hook),
            Arc::clone(&self.net_guard),
            Arc::clone(&self.auth_provider),
            Arc::clone(&self.audit_sink),
            Arc::clone(&self.next_hand_seq),
            caller,
        ))
    }

    /// Configures an optional directory for atomic `<run_id>.dag.json` checkpoint persistence.
    pub fn with_checkpoint_dir(mut self, dir: PathBuf) -> Self {
        self.checkpoint_dir = Some(dir);
        self
    }

    /// Returns the configured durable DAG checkpoint directory, if any.
    pub fn checkpoint_dir(&self) -> Option<&Path> {
        self.checkpoint_dir.as_deref()
    }

    fn checkpoint_path(&self, run_id: &str) -> SahasraResult<Option<PathBuf>> {
        validate_checkpoint_run_id(run_id)?;
        Ok(self
            .checkpoint_dir
            .as_ref()
            .map(|dir| dir.join(format!("{run_id}.dag.json"))))
    }

    async fn persist_checkpoint(&self, checkpoint: &DagCheckpoint) -> SahasraResult<()> {
        let Some(path) = self.checkpoint_path(&checkpoint.run_id)? else {
            return Ok(());
        };
        let checkpoint = checkpoint.clone();
        tokio::task::spawn_blocking(move || checkpoint.save_to_path(&path))
            .await
            .map_err(|err| {
                SahasraError::VaultError(format!("DAG checkpoint persistence task failed: {err}"))
            })?
            .map_err(map_dag_runtime_error)
    }

    async fn load_checkpoint_if_present(
        &self,
        run_id: &str,
    ) -> SahasraResult<Option<DagCheckpoint>> {
        let Some(path) = self.checkpoint_path(run_id)? else {
            return Ok(None);
        };
        let expected_run_id = run_id.to_owned();
        tokio::task::spawn_blocking(move || {
            if !path.is_file() {
                return Ok(None);
            }
            let loaded = DagCheckpoint::load_from_path(&path).map_err(map_dag_runtime_error)?;
            if loaded.run_id != expected_run_id {
                return Err(SahasraError::VaultError(format!(
                    "persisted DAG checkpoint `{}` belongs to run `{}`, expected `{expected_run_id}`",
                    path.display(),
                    loaded.run_id
                )));
            }
            Ok(Some(loaded))
        })
        .await
        .map_err(|err| {
            SahasraError::VaultError(format!("DAG checkpoint load task failed: {err}"))
        })?
    }

    /// Validates, compiles, and executes a workflow DAG request until completion, failure,
    /// rejection, or an awaiting approval gate.
    pub async fn start_run(
        &self,
        req: DagRunRequest,
        default_enclave: &str,
    ) -> SahasraResult<DagRunSummary> {
        self.start_run_with_caller(req, default_enclave, None).await
    }

    /// Validates, compiles, and executes a workflow DAG request under an optional authenticated
    /// [`RequestAuthContext`].
    pub async fn start_run_with_caller(
        &self,
        req: DagRunRequest,
        default_enclave: &str,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        if req.concurrency == 0 {
            return Err(SahasraError::InvalidConfig(
                "DAG concurrency must be at least 1".to_owned(),
            ));
        }

        let effective_enclave = req
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let trimmed = default_enclave.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
            .unwrap_or("default");
        validate_enclave_name(effective_enclave)?;

        let mut participating = BTreeSet::new();
        participating.insert(effective_enclave.to_owned());

        let mut specs = Vec::with_capacity(req.nodes.len());
        for node_dto in req.nodes {
            if let Some(node_enclave) = node_dto
                .enclave
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                validate_enclave_name(node_enclave)?;
                participating.insert(node_enclave.to_owned());
            }
            let spec = convert_dag_node_dto(node_dto, effective_enclave)?;
            match &spec.kind {
                DagNodeKind::Browser { enclave, .. } | DagNodeKind::Cli { enclave, .. } => {
                    participating.insert(enclave.clone());
                }
                DagNodeKind::ApprovalGate { .. } => {}
            }
            specs.push(spec);
        }

        let enclaves: Vec<String> = participating.into_iter().collect();
        if let Some(ref req_auth) = caller {
            for enclave in &enclaves {
                req_auth.require_enclave(enclave)?;
                let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
                match self
                    .policy_hook
                    .enforce(
                        &req_auth.auth,
                        req_auth.caller_source,
                        &enclave_cfg,
                        &PolicyAction::CreateHand,
                    )
                    .await?
                {
                    PolicyDecision::Allow => {}
                    PolicyDecision::Deny { reason }
                    | PolicyDecision::RequireApproval { reason } => {
                        return Err(SahasraError::PolicyDenied(reason));
                    }
                }
            }
        }

        let dag = WorkflowDag::from_nodes(req.name, specs).map_err(map_dag_build_error)?;
        let runner = DagRunner::new(self.make_executor(caller), req.concurrency)
            .map_err(map_dag_build_error)?
            .with_event_sender(self.events.clone());

        let outcome = runner.execute(&dag).await.map_err(map_dag_runtime_error)?;
        self.persist_checkpoint(&outcome.checkpoint).await?;
        let stored = stored_run_from_outcome(dag, enclaves, req.concurrency, outcome);
        let summary = build_dag_run_summary(&stored);
        let run_id = summary.run_id.clone();

        {
            let mut runs = self.runs.write().await;
            runs.insert(run_id, stored);
        }

        Ok(summary)
    }

    /// Lists all tracked workflow DAG runs ordered newest-first (tie-broken by `run_id`).
    pub async fn list_runs(&self) -> Vec<DagRunSummary> {
        let mut summaries: Vec<DagRunSummary> = {
            let runs = self.runs.read().await;
            runs.values().map(build_dag_run_summary).collect()
        };
        summaries.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.run_id.cmp(&b.run_id))
        });
        summaries
    }

    /// Returns the current [`DagRunSummary`] for `run_id`.
    pub async fn get_run(&self, run_id: &str) -> SahasraResult<DagRunSummary> {
        let runs = self.runs.read().await;
        runs.get(run_id)
            .map(build_dag_run_summary)
            .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))
    }

    /// Records a human approval or rejection decision on an approval gate and resumes the DAG
    /// from its persisted [`DagCheckpoint`] without holding the runs `RwLock` across `.await`.
    pub async fn approve_node(
        &self,
        run_id: &str,
        req: DagApproveRequest,
        default_reviewer: &str,
    ) -> SahasraResult<DagRunSummary> {
        self.approve_node_with_caller(run_id, req, default_reviewer, None)
            .await
    }

    /// Records a human approval or rejection decision under an optional authenticated
    /// [`RequestAuthContext`] and resumes the DAG.
    pub async fn approve_node_with_caller(
        &self,
        run_id: &str,
        req: DagApproveRequest,
        default_reviewer: &str,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        let node_id = req.node_id.trim().to_owned();
        if node_id.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "approval request `node_id` must not be empty".to_owned(),
            ));
        }

        let op_lock = {
            let runs = self.runs.read().await;
            let stored = runs
                .get(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            if let Some(ref req_auth) = caller
                && !req_auth.allows_all_enclaves(&stored.enclaves)
            {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to approve DAG run `{run_id}`",
                    req_auth.auth.principal
                )));
            }
            Arc::clone(&stored.op_lock)
        };

        let _op_guard = op_lock.lock().await;

        let (dag, concurrency, mut checkpoint) = {
            let runs = self.runs.read().await;
            let stored = runs
                .get(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            (
                stored.dag.clone(),
                stored.concurrency,
                stored.checkpoint.clone(),
            )
        };

        let Some(node_spec) = dag.node(&node_id) else {
            return Err(SahasraError::HandNotFound(format!(
                "dag node `{node_id}` in run `{run_id}`"
            )));
        };
        if !matches!(node_spec.kind, DagNodeKind::ApprovalGate { .. }) {
            return Err(SahasraError::InvalidConfig(format!(
                "dag node `{node_id}` in run `{run_id}` is not an approval gate"
            )));
        }

        let reviewer = req
            .reviewer
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                let trimmed = default_reviewer.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
            .unwrap_or("local-user");

        if req.approved {
            DagRunner::approve_gate(&mut checkpoint, &node_id, reviewer, req.note)
                .map_err(map_dag_approve_error)?;
        } else {
            let reason = req
                .note
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map_or_else(|| format!("rejected by {reviewer}"), ToOwned::to_owned);
            DagRunner::reject_gate(&mut checkpoint, &node_id, reviewer, reason)
                .map_err(map_dag_approve_error)?;
        }

        let runner = DagRunner::new(self.make_executor(caller), concurrency)
            .map_err(map_dag_runtime_error)?
            .with_event_sender(self.events.clone());

        let outcome = runner
            .execute_from_checkpoint(&dag, checkpoint)
            .await
            .map_err(map_dag_runtime_error)?;

        self.persist_checkpoint(&outcome.checkpoint).await?;

        let summary = {
            let mut runs = self.runs.write().await;
            let stored = runs
                .get_mut(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            stored.state = outcome.state;
            stored.checkpoint = outcome.checkpoint;
            stored.executed_waves.extend(outcome.executed_waves);
            build_dag_run_summary(stored)
        };

        Ok(summary)
    }

    /// Resumes an existing workflow DAG run from its durable on-disk [`DagCheckpoint`] (when
    /// configured and present) or in-memory checkpoint without holding the runs `RwLock` across
    /// `.await`.
    pub async fn resume_run(
        &self,
        run_id: &str,
        concurrency_override: Option<usize>,
    ) -> SahasraResult<DagRunSummary> {
        self.resume_run_with_caller(run_id, concurrency_override, None)
            .await
    }

    /// Resumes an existing workflow DAG run under an optional authenticated [`RequestAuthContext`].
    pub async fn resume_run_with_caller(
        &self,
        run_id: &str,
        concurrency_override: Option<usize>,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        if concurrency_override == Some(0) {
            return Err(SahasraError::InvalidConfig(
                "DAG concurrency must be at least 1".to_owned(),
            ));
        }

        let op_lock = {
            let runs = self.runs.read().await;
            let stored = runs
                .get(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            if let Some(ref req_auth) = caller
                && !req_auth.allows_all_enclaves(&stored.enclaves)
            {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to resume DAG run `{run_id}`",
                    req_auth.auth.principal
                )));
            }
            Arc::clone(&stored.op_lock)
        };

        let _op_guard = op_lock.lock().await;

        let (dag, stored_concurrency, stored_checkpoint) = {
            let runs = self.runs.read().await;
            let stored = runs
                .get(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            (
                stored.dag.clone(),
                stored.concurrency,
                stored.checkpoint.clone(),
            )
        };

        let checkpoint = self
            .load_checkpoint_if_present(run_id)
            .await?
            .unwrap_or(stored_checkpoint);

        let effective_concurrency = concurrency_override.unwrap_or(stored_concurrency);
        let runner = DagRunner::new(self.make_executor(caller), effective_concurrency)
            .map_err(map_dag_runtime_error)?
            .with_event_sender(self.events.clone());

        let outcome = runner
            .execute_from_checkpoint(&dag, checkpoint)
            .await
            .map_err(map_dag_runtime_error)?;

        self.persist_checkpoint(&outcome.checkpoint).await?;

        let summary = {
            let mut runs = self.runs.write().await;
            let stored = runs
                .get_mut(run_id)
                .ok_or_else(|| SahasraError::HandNotFound(format!("dag run `{run_id}`")))?;
            stored.state = outcome.state;
            stored.checkpoint = outcome.checkpoint;
            stored.concurrency = effective_concurrency;
            stored.executed_waves.extend(outcome.executed_waves);
            build_dag_run_summary(stored)
        };

        Ok(summary)
    }
}

fn convert_dag_node_dto(dto: DagNodeSpecDto, default_enclave: &str) -> SahasraResult<DagNodeSpec> {
    let kind_norm = dto.kind.trim().to_ascii_lowercase();
    let enclave = dto
        .enclave
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map_or_else(|| default_enclave.to_owned(), ToOwned::to_owned);
    validate_enclave_name(&enclave)?;

    let kind = match kind_norm.as_str() {
        "browser" => {
            let url = dto
                .url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    SahasraError::InvalidConfig(format!(
                        "browser DAG node `{}` must specify a non-empty `url`",
                        dto.id
                    ))
                })?;
            DagNodeKind::Browser {
                enclave,
                url,
                actions: dto.actions,
            }
        }
        "cli" => {
            if dto.command.is_empty() || dto.command[0].trim().is_empty() {
                return Err(SahasraError::InvalidConfig(format!(
                    "cli DAG node `{}` must specify a non-empty `command`",
                    dto.id
                )));
            }
            DagNodeKind::Cli {
                enclave,
                command: dto.command,
                env: dto.env,
            }
        }
        "approval" | "approval_gate" => {
            let prompt = match dto.prompt {
                Some(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        return Err(SahasraError::InvalidConfig(format!(
                            "approval DAG node `{}` must specify a non-empty `prompt`",
                            dto.id
                        )));
                    }
                    trimmed.to_owned()
                }
                None => format!("Approval required for gate `{}`", dto.id),
            };
            DagNodeKind::ApprovalGate {
                prompt,
                required_reviewers: dto.required_reviewers,
            }
        }
        _ => {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported DAG node kind `{}` on node `{}` (expected `browser`, `cli`, or `approval`)",
                dto.kind, dto.id
            )));
        }
    };

    Ok(DagNodeSpec {
        id: dto.id,
        name: dto.name,
        kind,
        depends_on: dto.depends_on,
        timeout_ms: dto.timeout_ms,
        retry_max: dto.retry_max,
    })
}

fn stored_run_from_outcome(
    dag: WorkflowDag,
    enclaves: Vec<String>,
    concurrency: usize,
    outcome: DagRunOutcome,
) -> StoredDagRun {
    StoredDagRun {
        dag,
        enclaves,
        concurrency,
        state: outcome.state,
        executed_waves: outcome.executed_waves,
        checkpoint: outcome.checkpoint,
        op_lock: Arc::new(Mutex::new(())),
    }
}

fn dag_node_kind_label(kind: &DagNodeKind) -> &'static str {
    match kind {
        DagNodeKind::Browser { .. } => "browser",
        DagNodeKind::Cli { .. } => "cli",
        DagNodeKind::ApprovalGate { .. } => "approval",
    }
}

fn build_dag_run_summary(stored: &StoredDagRun) -> DagRunSummary {
    let (state_str, pending_gates, failed_nodes, rejected_gate, rejection_reason) =
        match &stored.state {
            DagRunState::Completed => ("completed", Vec::new(), Vec::new(), None, None),
            DagRunState::PausedForApproval { pending_gates } => (
                "paused_for_approval",
                pending_gates.clone(),
                Vec::new(),
                None,
                None,
            ),
            DagRunState::Failed { failed_nodes } => {
                ("failed", Vec::new(), failed_nodes.clone(), None, None)
            }
            DagRunState::Rejected { gate_id, reason } => (
                "rejected",
                Vec::new(),
                Vec::new(),
                Some(gate_id.clone()),
                Some(reason.clone()),
            ),
        };

    let ordered_ids: Vec<String> = stored.dag.topological_waves().map_or_else(
        |_| stored.checkpoint.nodes.keys().cloned().collect(),
        |waves| waves.into_iter().flatten().collect(),
    );

    let mut nodes = Vec::with_capacity(ordered_ids.len());
    for node_id in ordered_ids {
        let kind = stored
            .dag
            .node(&node_id)
            .map_or("unknown", |spec| dag_node_kind_label(&spec.kind))
            .to_owned();
        let depends_on = stored.dag.upstream_ids(&node_id);

        if let Some(cp) = stored.checkpoint.nodes.get(&node_id) {
            nodes.push(DagNodeStatusDto {
                node_id,
                kind,
                status: cp.status,
                depends_on,
                hand_id: cp.hand_id.clone(),
                output: cp.output.clone(),
                error: cp.error.clone(),
                attempts: cp.attempts,
                started_at: cp.started_at,
                finished_at: cp.finished_at,
            });
        } else {
            nodes.push(DagNodeStatusDto {
                node_id,
                kind,
                status: DagNodeStatus::Pending,
                depends_on,
                hand_id: None,
                output: None,
                error: None,
                attempts: 0,
                started_at: None,
                finished_at: None,
            });
        }
    }

    let completed_nodes = stored
        .checkpoint
        .nodes
        .values()
        .filter(|cp| cp.status == DagNodeStatus::Succeeded)
        .count();

    DagRunSummary {
        run_id: stored.checkpoint.run_id.clone(),
        workflow_name: stored.checkpoint.workflow_name.clone(),
        state: state_str.to_owned(),
        enclaves: stored.enclaves.clone(),
        pending_gates,
        failed_nodes,
        rejected_gate,
        rejection_reason,
        total_nodes: stored.dag.node_count(),
        completed_nodes,
        executed_waves: stored.executed_waves.clone(),
        nodes,
        checkpoint: stored.checkpoint.clone(),
        created_at: stored.checkpoint.created_at,
        updated_at: stored.checkpoint.updated_at,
    }
}

fn map_dag_build_error(err: SwarmError) -> SahasraError {
    match err {
        SwarmError::Core(core_err) => core_err,
        SwarmError::DagCycleDetected(msg)
        | SwarmError::DagValidation(msg)
        | SwarmError::InvalidConfig(msg)
        | SwarmError::InvalidTemplateSyntax(msg) => SahasraError::InvalidConfig(msg),
        SwarmError::DagNodeNotFound(node_id) => {
            SahasraError::InvalidConfig(format!("workflow DAG references unknown node `{node_id}`"))
        }
        other => SahasraError::Internal(other.to_string()),
    }
}

fn map_dag_approve_error(err: SwarmError) -> SahasraError {
    match err {
        SwarmError::Core(core_err) => core_err,
        SwarmError::DagNodeNotFound(node_id) => {
            SahasraError::HandNotFound(format!("dag node `{node_id}`"))
        }
        SwarmError::DagCycleDetected(msg)
        | SwarmError::DagValidation(msg)
        | SwarmError::InvalidConfig(msg)
        | SwarmError::InvalidTemplateSyntax(msg) => SahasraError::InvalidConfig(msg),
        other => SahasraError::Internal(other.to_string()),
    }
}

fn validate_checkpoint_run_id(run_id: &str) -> SahasraResult<()> {
    if run_id.trim().is_empty()
        || run_id == "."
        || run_id.contains('/')
        || run_id.contains('\\')
        || run_id.contains("..")
        || run_id.contains('\0')
    {
        return Err(SahasraError::InvalidConfig(format!(
            "invalid DAG run id `{run_id}` for checkpoint persistence"
        )));
    }
    Ok(())
}

fn map_dag_runtime_error(err: SwarmError) -> SahasraError {
    match err {
        SwarmError::Core(core_err) => core_err,
        SwarmError::DagCycleDetected(msg)
        | SwarmError::DagValidation(msg)
        | SwarmError::InvalidConfig(msg)
        | SwarmError::InvalidTemplateSyntax(msg) => SahasraError::InvalidConfig(msg),
        SwarmError::DagNodeNotFound(node_id) => {
            SahasraError::InvalidConfig(format!("workflow DAG node `{node_id}` not found"))
        }
        SwarmError::CheckpointError(msg) => SahasraError::VaultError(msg),
        other => SahasraError::Internal(other.to_string()),
    }
}

// -----------------------------------------------------------------------------
// 4. Multi-Cursor DTOs & Service
// -----------------------------------------------------------------------------

/// Follower registration payload for [`CreateMultiCursorGroupRequest`].
///
/// The [`fmt::Debug`] implementation redacts all values in `secrets`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorFollowerSpec {
    pub hand_id: HandId,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
}

impl fmt::Debug for MultiCursorFollowerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiCursorFollowerSpec")
            .field("hand_id", &self.hand_id)
            .field("enclave", &self.enclave)
            .field("vars", &self.vars)
            .field("secrets", &redacted_map_debug(&self.secrets))
            .finish()
    }
}

/// Request DTO for `POST /v1/multicursor/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateMultiCursorGroupRequest {
    #[serde(default)]
    pub group_id: Option<String>,
    pub leader: HandId,
    #[serde(default)]
    pub followers: Vec<MultiCursorFollowerSpec>,
    #[serde(default)]
    pub jitter_min_ms: u64,
    #[serde(default)]
    pub jitter_max_ms: u64,
}

/// Metadata snapshot for a registered Multi-Cursor sync group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorGroupInfo {
    pub group_id: String,
    pub leader: HandId,
    pub followers: Vec<HandId>,
    pub jitter_min_ms: u64,
    pub jitter_max_ms: u64,
    pub broadcasts_sent: u64,
    pub created_at: DateTime<Utc>,
}

/// Request DTO for `POST /v1/multicursor/groups/{id}/broadcast`.
///
/// The [`fmt::Debug`] implementation redacts all values in `extra_secrets`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorBroadcastRequest {
    pub action: SemanticAction,
    #[serde(default)]
    pub extra_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub extra_secrets: BTreeMap<String, String>,
}

impl fmt::Debug for MultiCursorBroadcastRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiCursorBroadcastRequest")
            .field("action", &self.action)
            .field("extra_vars", &self.extra_vars)
            .field("extra_secrets", &redacted_map_debug(&self.extra_secrets))
            .finish()
    }
}

/// Per-follower delivery status and leak-free redacted summary for a Multi-Cursor broadcast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorDeliveryDto {
    pub hand_id: HandId,
    pub status: FollowerDeliveryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub jitter_ms: u64,
}

/// Aggregated summary returned by `POST /v1/multicursor/groups/{id}/broadcast`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorBroadcastSummary {
    pub seq: u64,
    pub group_id: String,
    pub leader: HandId,
    pub total_followers: usize,
    pub delivered: usize,
    pub skipped: usize,
    pub failed: usize,
    pub deliveries: Vec<MultiCursorDeliveryDto>,
    pub timestamp: DateTime<Utc>,
}

struct GroupBroadcastState {
    rx: broadcast::Receiver<MultiCursorDispatch>,
    base_vars: BTreeMap<HandId, VariableContext>,
}

impl fmt::Debug for GroupBroadcastState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupBroadcastState")
            .field("follower_count", &self.base_vars.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct StoredSyncGroup {
    group_id: String,
    leader: HandId,
    followers: Vec<HandId>,
    enclaves: Vec<String>,
    jitter_min_ms: u64,
    jitter_max_ms: u64,
    broadcasts_sent: Arc<AtomicU64>,
    created_at: DateTime<Utc>,
    broadcast_state: Arc<Mutex<GroupBroadcastState>>,
}

/// Outcome reported by [`MultiCursorActionExecutor`] after dispatching a follower action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultiCursorFollowerOutcome {
    /// Action was executed against a live follower Hand.
    Executed {
        /// Optional replacement summary (always redacted before surfacing).
        redacted_summary: Option<String>,
    },
    /// Follower Hand is not an active backend Hand; bus dispatch alone counts as delivered.
    BusOnly,
}

/// Async backend execution hook allowing [`MultiCursorService`] to drive real follower Hands.
pub trait MultiCursorActionExecutor: Send + Sync + fmt::Debug {
    /// Executes a resolved [`SemanticAction`] on follower `hand_id` after applying `jitter_ms`.
    fn execute_follower_action<'a>(
        &'a self,
        hand_id: &'a HandId,
        action: &'a SemanticAction,
        jitter_ms: u64,
    ) -> crate::backend::BoxFuture<'a, SahasraResult<MultiCursorFollowerOutcome>>;
}

/// Control-plane service wrapping [`MultiCursorBus`] with enclave policy enforcement,
/// active broadcast subscriptions, optional real follower execution, and strict secret redaction.
#[derive(Debug)]
pub struct MultiCursorService {
    bus: MultiCursorBus,
    net_guard: Arc<NetPolicyGuard>,
    groups: RwLock<BTreeMap<String, StoredSyncGroup>>,
    next_group_seq: AtomicU64,
    executor: Option<Arc<dyn MultiCursorActionExecutor>>,
}

impl MultiCursorService {
    /// Creates a new [`MultiCursorService`] connected to the daemon event bus and [`NetPolicyGuard`].
    pub fn new(events: broadcast::Sender<DaemonEvent>, net_guard: Arc<NetPolicyGuard>) -> Self {
        Self {
            bus: MultiCursorBus::with_daemon_events(events),
            net_guard,
            groups: RwLock::new(BTreeMap::new()),
            next_group_seq: AtomicU64::new(0),
            executor: None,
        }
    }

    /// Attaches a [`MultiCursorActionExecutor`] for driving real follower Hands on broadcast.
    pub fn with_executor(mut self, executor: Arc<dyn MultiCursorActionExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    /// Returns a reference to the underlying [`MultiCursorBus`].
    pub const fn bus(&self) -> &MultiCursorBus {
        &self.bus
    }

    /// Creates a Multi-Cursor sync group, validates per-follower enclave policies, registers
    /// per-hand variable contexts, and retains an active broadcast subscriber.
    pub async fn create_group(
        &self,
        req: CreateMultiCursorGroupRequest,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        self.create_group_with_enclaves(req, Vec::new()).await
    }

    /// Creates a Multi-Cursor sync group while recording the authoritative participating enclaves
    /// (`extra_enclaves` unioned with follower enclaves) for RBAC scope enforcement.
    pub async fn create_group_with_enclaves(
        &self,
        req: CreateMultiCursorGroupRequest,
        extra_enclaves: Vec<String>,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        let group_id = match req.group_id {
            Some(explicit) => explicit,
            None => self.allocate_group_id().await,
        };

        let mut participating_enclaves = BTreeSet::new();
        for enclave in extra_enclaves {
            let trimmed = enclave.trim();
            if !trimmed.is_empty() {
                validate_enclave_name(trimmed)?;
                participating_enclaves.insert(trimmed.to_owned());
            }
        }

        let mut resolved_followers = Vec::with_capacity(req.followers.len());
        for follower in req.followers {
            let enclave_cfg = match follower.enclave {
                Some(raw_enclave) => {
                    let trimmed = raw_enclave.trim();
                    if trimmed.is_empty() {
                        return Err(SahasraError::InvalidConfig(format!(
                            "follower `{}` specified an empty enclave name",
                            follower.hand_id
                        )));
                    }
                    validate_enclave_name(trimmed)?;
                    participating_enclaves.insert(trimmed.to_owned());
                    Some(self.net_guard.resolve_enclave(trimmed).await)
                }
                None => None,
            };
            let vars = build_variable_context(&follower.vars, &follower.secrets);
            resolved_followers.push((follower.hand_id, enclave_cfg, vars));
        }

        let channel_capacity = resolved_followers
            .len()
            .saturating_mul(2)
            .max(DEFAULT_SYNC_CHANNEL_CAPACITY);
        let config = SyncGroupConfig::new(group_id, req.leader.clone())
            .with_jitter(req.jitter_min_ms, req.jitter_max_ms)
            .with_channel_capacity(channel_capacity);
        let created_group_id = self
            .bus
            .create_group(config)
            .map_err(map_multicursor_error)?;

        let mut base_vars = BTreeMap::new();
        for (hand_id, enclave_cfg, vars) in resolved_followers {
            if let Err(err) = self.bus.add_follower(
                &created_group_id,
                hand_id.clone(),
                enclave_cfg.as_ref(),
                vars.clone(),
            ) {
                let _ = self.bus.remove_group(&created_group_id);
                return Err(map_multicursor_error(err));
            }
            base_vars.insert(hand_id, vars);
        }

        let rx = match self.bus.subscribe_group(&created_group_id) {
            Ok(receiver) => receiver,
            Err(err) => {
                let _ = self.bus.remove_group(&created_group_id);
                return Err(map_multicursor_error(err));
            }
        };

        let follower_ids: Vec<HandId> = base_vars.keys().cloned().collect();
        let created_at = Utc::now();
        let broadcasts_sent = Arc::new(AtomicU64::new(0));
        let info = MultiCursorGroupInfo {
            group_id: created_group_id.clone(),
            leader: req.leader.clone(),
            followers: follower_ids.clone(),
            jitter_min_ms: req.jitter_min_ms,
            jitter_max_ms: req.jitter_max_ms,
            broadcasts_sent: 0,
            created_at,
        };

        let enclaves: Vec<String> = participating_enclaves.into_iter().collect();
        let stored = StoredSyncGroup {
            group_id: created_group_id.clone(),
            leader: req.leader,
            followers: follower_ids,
            enclaves,
            jitter_min_ms: req.jitter_min_ms,
            jitter_max_ms: req.jitter_max_ms,
            broadcasts_sent,
            created_at,
            broadcast_state: Arc::new(Mutex::new(GroupBroadcastState { rx, base_vars })),
        };

        {
            let mut groups = self.groups.write().await;
            groups.insert(created_group_id, stored);
        }

        Ok(info)
    }

    /// Returns the participating enclaves recorded for `group_id`.
    pub async fn group_enclaves(&self, group_id: &str) -> SahasraResult<Vec<String>> {
        let groups = self.groups.read().await;
        let group = groups.get(group_id).ok_or_else(|| {
            SahasraError::HandNotFound(format!("multi-cursor group `{group_id}`"))
        })?;
        Ok(group.enclaves.clone())
    }

    /// Lists all active Multi-Cursor sync groups in deterministic `group_id` order.
    pub async fn list_groups(&self) -> Vec<MultiCursorGroupInfo> {
        self.list_groups_with_enclaves()
            .await
            .into_iter()
            .map(|(info, _)| info)
            .collect()
    }

    /// Lists all active Multi-Cursor sync groups paired with their participating enclaves.
    pub async fn list_groups_with_enclaves(&self) -> Vec<(MultiCursorGroupInfo, Vec<String>)> {
        let groups = self.groups.read().await;
        groups
            .values()
            .map(|group| {
                (
                    MultiCursorGroupInfo {
                        group_id: group.group_id.clone(),
                        leader: group.leader.clone(),
                        followers: group.followers.clone(),
                        jitter_min_ms: group.jitter_min_ms,
                        jitter_max_ms: group.jitter_max_ms,
                        broadcasts_sent: group.broadcasts_sent.load(Ordering::Relaxed),
                        created_at: group.created_at,
                    },
                    group.enclaves.clone(),
                )
            })
            .collect()
    }

    /// Broadcasts a [`SemanticAction`] across a Multi-Cursor sync group, applying any
    /// per-broadcast extra variables/secrets ephemerally and returning a strictly redacted summary.
    pub async fn broadcast(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        self.broadcast_with_executor(group_id, req, self.executor.as_deref())
            .await
    }

    /// Broadcasts a [`SemanticAction`] across a Multi-Cursor sync group and optionally executes
    /// each delivered follower action via `executor` without holding group locks across `.await`.
    pub async fn broadcast_with_executor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
        executor: Option<&dyn MultiCursorActionExecutor>,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        let effective_executor = executor.or(self.executor.as_deref());
        let (broadcast_state, broadcasts_sent) = {
            let groups = self.groups.read().await;
            let group = groups.get(group_id).ok_or_else(|| {
                SahasraError::HandNotFound(format!("multi-cursor group `{group_id}`"))
            })?;
            (
                Arc::clone(&group.broadcast_state),
                Arc::clone(&group.broadcasts_sent),
            )
        };

        let (receipt, dispatches, redact_contexts) = {
            let mut state = broadcast_state.lock().await;
            drain_stale_dispatches(&mut state.rx);

            let has_extras = !req.extra_vars.is_empty() || !req.extra_secrets.is_empty();
            if has_extras {
                for (hand_id, base_ctx) in &state.base_vars {
                    let merged =
                        merge_variable_context(base_ctx, &req.extra_vars, &req.extra_secrets);
                    if let Err(err) = self.bus.update_follower_vars(group_id, hand_id, merged) {
                        restore_base_vars(&self.bus, group_id, &state.base_vars);
                        return Err(map_multicursor_error(err));
                    }
                }
            }

            let receipt_result = self.bus.broadcast_action(group_id, &req.action);

            if has_extras {
                restore_base_vars(&self.bus, group_id, &state.base_vars);
            }

            let receipt = receipt_result.map_err(map_multicursor_error)?;
            let dispatches = collect_dispatches(&mut state.rx, receipt.seq);
            broadcasts_sent.fetch_add(1, Ordering::Relaxed);

            let mut redact_contexts = BTreeMap::new();
            for follower in &receipt.followers {
                let ctx = state.base_vars.get(&follower.hand_id).map_or_else(
                    || build_variable_context(&BTreeMap::new(), &req.extra_secrets),
                    |base| merge_variable_context(base, &BTreeMap::new(), &req.extra_secrets),
                );
                redact_contexts.insert(follower.hand_id.clone(), ctx);
            }

            (receipt, dispatches, redact_contexts)
        };

        let mut delivered = receipt.delivered;
        let mut failed = receipt.failed;
        let default_ctx = build_variable_context(&BTreeMap::new(), &req.extra_secrets);
        let mut deliveries = Vec::with_capacity(receipt.followers.len());

        for follower in receipt.followers {
            let dispatch = dispatches.get(&follower.hand_id);
            let redact_ctx = redact_contexts
                .get(&follower.hand_id)
                .unwrap_or(&default_ctx);
            let dto = execute_follower_delivery(
                effective_executor,
                dispatch,
                redact_ctx,
                follower,
                &mut delivered,
                &mut failed,
            )
            .await;
            deliveries.push(dto);
        }

        Ok(MultiCursorBroadcastSummary {
            seq: receipt.seq,
            group_id: receipt.group_id,
            leader: receipt.leader,
            total_followers: receipt.total_followers,
            delivered,
            skipped: receipt.skipped,
            failed,
            deliveries,
            timestamp: receipt.timestamp,
        })
    }

    async fn allocate_group_id(&self) -> String {
        let groups = self.groups.read().await;
        loop {
            let seq = self
                .next_group_seq
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1);
            let candidate = format!("mc-{seq}");
            if !groups.contains_key(&candidate) {
                return candidate;
            }
        }
    }
}

fn build_variable_context(
    vars: &BTreeMap<String, String>,
    secrets: &BTreeMap<String, String>,
) -> VariableContext {
    let mut ctx = VariableContext::new();
    for (key, value) in vars {
        ctx.insert_plain(key, value);
    }
    for (key, value) in secrets {
        ctx.insert_secret(key, value);
    }
    ctx
}

fn merge_variable_context(
    base: &VariableContext,
    extra_vars: &BTreeMap<String, String>,
    extra_secrets: &BTreeMap<String, String>,
) -> VariableContext {
    let mut merged = base.clone();
    for (key, value) in extra_vars {
        merged.insert_plain(key, value);
    }
    for (key, value) in extra_secrets {
        merged.insert_secret(key, value);
    }
    merged
}

fn restore_base_vars(
    bus: &MultiCursorBus,
    group_id: &str,
    base_vars: &BTreeMap<HandId, VariableContext>,
) {
    for (hand_id, base_ctx) in base_vars {
        let _ = bus.update_follower_vars(group_id, hand_id, base_ctx.clone());
    }
}

fn drain_stale_dispatches(rx: &mut broadcast::Receiver<MultiCursorDispatch>) {
    while let Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) = rx.try_recv() {}
}

async fn execute_follower_delivery(
    executor: Option<&dyn MultiCursorActionExecutor>,
    dispatch: Option<&MultiCursorDispatch>,
    redact_ctx: &VariableContext,
    follower: FollowerReceipt,
    delivered: &mut usize,
    failed: &mut usize,
) -> MultiCursorDeliveryDto {
    let jitter_ms = dispatch.map_or(0, |d| d.jitter_ms);
    let mut status = follower.status;
    let mut redacted_summary = follower
        .redacted_summary
        .map(|summary| TemplateRenderer::redact_text(&summary, redact_ctx));
    let mut error = follower
        .error
        .map(|err_text| TemplateRenderer::redact_text(&err_text, redact_ctx));

    if status == FollowerDeliveryStatus::Delivered
        && let (Some(exec), Some(disp)) = (executor, dispatch)
    {
        match exec
            .execute_follower_action(&follower.hand_id, &disp.resolved.action, disp.jitter_ms)
            .await
        {
            Ok(MultiCursorFollowerOutcome::Executed {
                redacted_summary: Some(override_summary),
            }) => {
                redacted_summary =
                    Some(TemplateRenderer::redact_text(&override_summary, redact_ctx));
            }
            Ok(
                MultiCursorFollowerOutcome::Executed {
                    redacted_summary: None,
                }
                | MultiCursorFollowerOutcome::BusOnly,
            ) => {}
            Err(err) => {
                status = FollowerDeliveryStatus::TemplateError;
                *delivered = delivered.saturating_sub(1);
                *failed = failed.saturating_add(1);
                error = Some(TemplateRenderer::redact_text(&err.to_string(), redact_ctx));
            }
        }
    }

    MultiCursorDeliveryDto {
        hand_id: follower.hand_id,
        status,
        redacted_summary,
        error,
        jitter_ms,
    }
}

fn collect_dispatches(
    rx: &mut broadcast::Receiver<MultiCursorDispatch>,
    expected_seq: u64,
) -> BTreeMap<HandId, MultiCursorDispatch> {
    let mut dispatches = BTreeMap::new();
    loop {
        match rx.try_recv() {
            Ok(dispatch) => {
                if dispatch.seq == expected_seq {
                    dispatches.insert(dispatch.follower.clone(), dispatch);
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
        }
    }
    dispatches
}

/// Resolves a semantic target against a Hand's compact accessibility snapshot nodes.
pub(crate) fn resolve_semantic_target_handle(
    hand_id: &HandId,
    nodes: &[SnapshotNode],
    target: &SemanticTarget,
) -> Option<String> {
    if let Some(raw_handle) = target
        .handle
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        if let Some(node) = nodes.iter().find(|n| n.handle == raw_handle) {
            return Some(node.handle.clone());
        }
        if target.role.is_none()
            && target.name.is_none()
            && let Some(rest) = raw_handle.strip_prefix('@')
            && let Some((_, suffix)) = rest.split_once(':')
        {
            let remapped = format!("@{hand_id}:{suffix}");
            if let Some(node) = nodes.iter().find(|n| n.handle == remapped) {
                return Some(node.handle.clone());
            }
        }
    }

    let role = target
        .role
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let name = target
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    match (role, name) {
        (Some(expected_role), Some(expected_name)) => {
            if let Some(node) = nodes.iter().find(|n| {
                n.role.eq_ignore_ascii_case(expected_role)
                    && n.name.eq_ignore_ascii_case(expected_name)
            }) {
                return Some(node.handle.clone());
            }

            let needle = expected_name.to_ascii_lowercase();
            if let Some(node) = nodes.iter().find(|n| {
                n.role.eq_ignore_ascii_case(expected_role)
                    && n.name.to_ascii_lowercase().contains(&needle)
            }) {
                return Some(node.handle.clone());
            }

            if target.selector.is_none() {
                let mut role_matches = nodes
                    .iter()
                    .filter(|n| n.role.eq_ignore_ascii_case(expected_role));
                if let (Some(first), None) = (role_matches.next(), role_matches.next()) {
                    return Some(first.handle.clone());
                }
            }
            None
        }
        (Some(expected_role), None) => nodes
            .iter()
            .find(|n| n.role.eq_ignore_ascii_case(expected_role))
            .map(|n| n.handle.clone()),
        (None, Some(expected_name)) => nodes
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(expected_name))
            .or_else(|| {
                let needle = expected_name.to_ascii_lowercase();
                nodes
                    .iter()
                    .find(|n| n.name.to_ascii_lowercase().contains(&needle))
            })
            .map(|n| n.handle.clone()),
        (None, None) => None,
    }
}

fn map_multicursor_error(err: SwarmError) -> SahasraError {
    match err {
        SwarmError::Core(core_err) => core_err,
        SwarmError::SyncGroupNotFound(group_id) => {
            SahasraError::HandNotFound(format!("multi-cursor group `{group_id}`"))
        }
        SwarmError::SyncHandNotFound { group_id, hand_id } => SahasraError::HandNotFound(format!(
            "follower `{hand_id}` not registered in multi-cursor group `{group_id}`"
        )),
        SwarmError::MultiCursorPolicyDenied { enclave, reason } => {
            SahasraError::PolicyDenied(format!("enclave `{enclave}`: {reason}"))
        }
        SwarmError::InvalidConfig(msg) | SwarmError::InvalidTemplateSyntax(msg) => {
            SahasraError::InvalidConfig(msg)
        }
        other => SahasraError::Internal(other.to_string()),
    }
}

// -----------------------------------------------------------------------------
// 5. Enclave Proxy DTOs & Manager
// -----------------------------------------------------------------------------

/// Request DTO for `POST /v1/enclaves/{name}/proxy/start`.
///
/// The [`fmt::Debug`] implementation redacts `upstream_password`.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StartProxyRequest {
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub upstream_endpoint: Option<String>,
    #[serde(default)]
    pub upstream_username: Option<String>,
    #[serde(default)]
    pub upstream_password: Option<String>,
    #[serde(default)]
    pub routing_mode: Option<RoutingMode>,
    #[serde(default)]
    pub upstream_healthy: Option<bool>,
    #[serde(default)]
    pub deny_domains: Vec<String>,
    #[serde(default)]
    pub allow_domains: Vec<String>,
}

impl fmt::Debug for StartProxyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_password = self
            .upstream_password
            .as_ref()
            .map(|_| REDACTED_PLACEHOLDER);
        f.debug_struct("StartProxyRequest")
            .field("port", &self.port)
            .field("upstream_endpoint", &self.upstream_endpoint)
            .field("upstream_username", &self.upstream_username)
            .field("upstream_password", &redacted_password)
            .field("routing_mode", &self.routing_mode)
            .field("upstream_healthy", &self.upstream_healthy)
            .field("deny_domains", &self.deny_domains)
            .field("allow_domains", &self.allow_domains)
            .finish()
    }
}

/// Live status and telemetry snapshot for an enclave-scoped loopback proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct EnclaveProxyStatus {
    pub enclave: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_addr: Option<String>,
    pub routing_mode: RoutingMode,
    pub fail_closed: bool,
    pub upstream_configured: bool,
    pub upstream_healthy: bool,
    pub requests_allowed: u64,
    pub requests_blocked: u64,
    pub fail_closed_blocks: u64,
    pub active_tunnels: u64,
}

#[derive(Debug)]
struct RunningEnclaveProxy {
    server: LoopbackProxyServer,
    routing_mode: RoutingMode,
    upstream_configured: bool,
}

impl RunningEnclaveProxy {
    fn status(&self, enclave: &str) -> EnclaveProxyStatus {
        let stats = self.server.stats();
        EnclaveProxyStatus {
            enclave: enclave.to_owned(),
            running: true,
            listen_addr: Some(self.server.local_addr().to_string()),
            routing_mode: self.routing_mode,
            fail_closed: self.routing_mode == RoutingMode::Proxy,
            upstream_configured: self.upstream_configured,
            upstream_healthy: self.server.is_upstream_healthy(),
            requests_allowed: stats.allowed_requests,
            requests_blocked: stats.blocked_requests,
            fail_closed_blocks: stats.fail_closed_blocks,
            active_tunnels: stats.active_tunnels,
        }
    }
}

/// Manages active per-enclave [`LoopbackProxyServer`] instances bound to `127.0.0.1`.
#[derive(Debug, Default)]
pub struct EnclaveProxyManager {
    proxies: StdRwLock<BTreeMap<String, RunningEnclaveProxy>>,
}

impl EnclaveProxyManager {
    /// Creates an empty [`EnclaveProxyManager`].
    pub const fn new() -> Self {
        Self {
            proxies: StdRwLock::new(BTreeMap::new()),
        }
    }

    /// Starts (or restarts) a real [`LoopbackProxyServer`] for `enclave_cfg` using `req`.
    pub async fn start_proxy(
        &self,
        enclave_cfg: EnclaveConfig,
        req: StartProxyRequest,
    ) -> SahasraResult<EnclaveProxyStatus> {
        let enclave_name = enclave_cfg.enclave.name.clone();
        let mut network = enclave_cfg.network;
        if let Some(mode) = req.routing_mode {
            network.routing_mode = mode;
        }
        if !req.deny_domains.is_empty() {
            let mut seen: BTreeSet<String> = network
                .deny_domains
                .iter()
                .map(|domain| domain.to_ascii_lowercase())
                .collect();
            for domain in req.deny_domains {
                let trimmed = domain.trim();
                if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
                    network.deny_domains.push(trimmed.to_owned());
                }
            }
        }
        if !req.allow_domains.is_empty() {
            network.allow_domains = req
                .allow_domains
                .into_iter()
                .map(|domain| domain.trim().to_owned())
                .filter(|domain| !domain.is_empty())
                .collect();
        }

        let upstream = build_upstream_proxy_config(
            req.upstream_endpoint.as_deref(),
            req.upstream_username,
            req.upstream_password,
        )?;
        let upstream_configured = upstream.is_some();
        let routing_mode = network.routing_mode;

        let mut proxy_cfg =
            LoopbackProxyConfig::new(enclave_name.clone(), network).with_port(req.port);
        if let Some(upstream_cfg) = upstream {
            proxy_cfg = proxy_cfg.with_upstream(upstream_cfg);
        }
        if let Some(healthy) = req.upstream_healthy {
            proxy_cfg = proxy_cfg.with_upstream_healthy(healthy);
        }

        // Remove and shut down any existing proxy for this enclave outside the lock so
        // binding an explicit port succeeds cleanly without holding locks across `.await`.
        let existing = {
            let mut proxies = self.proxies.write().unwrap_or_else(PoisonError::into_inner);
            proxies.remove(&enclave_name)
        };
        if let Some(previous) = existing {
            let _ = previous.server.shutdown().await;
        }

        let server = LoopbackProxyServer::bind(proxy_cfg).await?;
        let running = RunningEnclaveProxy {
            server,
            routing_mode,
            upstream_configured,
        };
        let status = running.status(&enclave_name);

        let replaced = {
            let mut proxies = self.proxies.write().unwrap_or_else(PoisonError::into_inner);
            proxies.insert(enclave_name, running)
        };
        if let Some(other) = replaced {
            let _ = other.server.shutdown().await;
        }

        Ok(status)
    }

    /// Stops the active [`LoopbackProxyServer`] for `enclave` (idempotent when not running).
    pub async fn stop_proxy(
        &self,
        enclave: &str,
        enclave_cfg: &EnclaveConfig,
    ) -> SahasraResult<EnclaveProxyStatus> {
        let removed = {
            let mut proxies = self.proxies.write().unwrap_or_else(PoisonError::into_inner);
            proxies.remove(enclave)
        };

        let Some(running) = removed else {
            return Ok(stopped_proxy_status(enclave, enclave_cfg));
        };

        let routing_mode = running.routing_mode;
        let upstream_configured = running.upstream_configured;
        let upstream_healthy = running.server.is_upstream_healthy();
        let final_stats = running.server.shutdown().await?;

        Ok(EnclaveProxyStatus {
            enclave: enclave.to_owned(),
            running: false,
            listen_addr: None,
            routing_mode,
            fail_closed: routing_mode == RoutingMode::Proxy,
            upstream_configured,
            upstream_healthy,
            requests_allowed: final_stats.allowed_requests,
            requests_blocked: final_stats.blocked_requests,
            fail_closed_blocks: final_stats.fail_closed_blocks,
            active_tunnels: final_stats.active_tunnels,
        })
    }

    /// Queries live telemetry for `enclave`'s loopback proxy, or a stopped status when inactive.
    pub fn proxy_status(&self, enclave: &str, enclave_cfg: &EnclaveConfig) -> EnclaveProxyStatus {
        let proxies = self.proxies.read().unwrap_or_else(PoisonError::into_inner);
        proxies.get(enclave).map_or_else(
            || stopped_proxy_status(enclave, enclave_cfg),
            |running| running.status(enclave),
        )
    }

    /// Gracefully drains and shuts down all active loopback proxy servers.
    pub async fn shutdown_all(&self) {
        let active: Vec<RunningEnclaveProxy> = {
            let mut proxies = self.proxies.write().unwrap_or_else(PoisonError::into_inner);
            let drained = std::mem::take(&mut *proxies);
            drained.into_values().collect()
        };

        for running in active {
            if let Err(err) = running.server.shutdown().await {
                tracing::warn!(error = %err, "failed to shut down enclave loopback proxy cleanly");
            }
        }
    }
}

fn stopped_proxy_status(enclave: &str, enclave_cfg: &EnclaveConfig) -> EnclaveProxyStatus {
    let routing_mode = enclave_cfg.network.routing_mode;
    EnclaveProxyStatus {
        enclave: enclave.to_owned(),
        running: false,
        listen_addr: None,
        routing_mode,
        fail_closed: routing_mode == RoutingMode::Proxy,
        upstream_configured: enclave_cfg.network.upstream_proxy_ref.is_some(),
        upstream_healthy: false,
        requests_allowed: 0,
        requests_blocked: 0,
        fail_closed_blocks: 0,
        active_tunnels: 0,
    }
}

fn build_upstream_proxy_config(
    endpoint_opt: Option<&str>,
    username_opt: Option<String>,
    password_opt: Option<String>,
) -> SahasraResult<Option<UpstreamProxyConfig>> {
    let trimmed_endpoint = endpoint_opt.map(str::trim).filter(|raw| !raw.is_empty());
    let Some(raw_endpoint) = trimmed_endpoint else {
        if username_opt.is_some() || password_opt.is_some() {
            return Err(SahasraError::InvalidConfig(
                "upstream proxy credentials require `upstream_endpoint`".to_owned(),
            ));
        }
        return Ok(None);
    };

    let addr = parse_upstream_socket_addr(raw_endpoint)?;
    let mut cfg = UpstreamProxyConfig::new(addr);
    match (username_opt, password_opt) {
        (Some(username), password) => {
            if username.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "upstream_username must not be empty when provided".to_owned(),
                ));
            }
            cfg = cfg.with_basic_auth(username, password.unwrap_or_default());
        }
        (None, Some(_)) => {
            return Err(SahasraError::InvalidConfig(
                "upstream_password requires `upstream_username`".to_owned(),
            ));
        }
        (None, None) => {}
    }
    Ok(Some(cfg))
}

fn parse_upstream_socket_addr(raw: &str) -> SahasraResult<SocketAddr> {
    let without_scheme = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))
        .unwrap_or(raw)
        .trim_end_matches('/');

    without_scheme.parse::<SocketAddr>().map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "invalid `upstream_endpoint` socket address `{raw}`: {err}"
        ))
    })
}

// -----------------------------------------------------------------------------
// 6. Graceful Shutdown DTOs
// -----------------------------------------------------------------------------

/// Request DTO for `POST /v1/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShutdownRequest {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Response DTO for `POST /v1/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownResponse {
    pub shutting_down: bool,
    pub closed_hands: usize,
}

// -----------------------------------------------------------------------------
// 7. Unified Phase456Manager Facade
// -----------------------------------------------------------------------------

/// Unified control-plane manager composing [`DagService`], [`MultiCursorService`],
/// and [`EnclaveProxyManager`] over a shared [`NetPolicyGuard`].
#[derive(Debug)]
pub struct Phase456Manager {
    dag: DagService,
    multicursor: MultiCursorService,
    proxies: EnclaveProxyManager,
    net_guard: Arc<NetPolicyGuard>,
}

impl Phase456Manager {
    /// Creates a new [`Phase456Manager`] wired to the daemon's event bus, policy hook,
    /// network policy guard, auth provider, and audit sink.
    pub fn new(
        events: broadcast::Sender<DaemonEvent>,
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        net_guard: Arc<NetPolicyGuard>,
        auth_provider: Arc<dyn AuthProvider>,
        audit_sink: Arc<dyn AuditSink>,
    ) -> Self {
        let dag = DagService::new(
            events.clone(),
            policy_hook,
            Arc::clone(&net_guard),
            auth_provider,
            audit_sink,
        );
        let multicursor = MultiCursorService::new(events, Arc::clone(&net_guard));
        let proxies = EnclaveProxyManager::new();

        Self {
            dag,
            multicursor,
            proxies,
            net_guard,
        }
    }

    /// Configures durable `<run_id>.dag.json` checkpoint persistence on the managed [`DagService`].
    pub fn with_dag_checkpoint_dir(mut self, dir: PathBuf) -> Self {
        self.dag = self.dag.with_checkpoint_dir(dir);
        self
    }

    /// Configures a [`MultiCursorActionExecutor`] for driving real follower Hands.
    pub fn with_multicursor_executor(
        mut self,
        executor: Arc<dyn MultiCursorActionExecutor>,
    ) -> Self {
        self.multicursor = self.multicursor.with_executor(executor);
        self
    }

    /// Returns a reference to the [`DagService`].
    pub const fn dag(&self) -> &DagService {
        &self.dag
    }

    /// Returns a reference to the [`MultiCursorService`].
    pub const fn multicursor(&self) -> &MultiCursorService {
        &self.multicursor
    }

    /// Returns a reference to the [`EnclaveProxyManager`].
    pub const fn proxies(&self) -> &EnclaveProxyManager {
        &self.proxies
    }

    /// Starts and executes a workflow DAG run.
    pub async fn start_dag_run(
        &self,
        req: DagRunRequest,
        default_enclave: &str,
    ) -> SahasraResult<DagRunSummary> {
        self.dag.start_run(req, default_enclave).await
    }

    /// Starts and executes a workflow DAG run under an authenticated caller context.
    pub async fn start_dag_run_with_caller(
        &self,
        req: DagRunRequest,
        default_enclave: &str,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        self.dag
            .start_run_with_caller(req, default_enclave, caller)
            .await
    }

    /// Lists all tracked workflow DAG runs.
    pub async fn list_dag_runs(&self) -> Vec<DagRunSummary> {
        self.dag.list_runs().await
    }

    /// Fetches a workflow DAG run summary by `run_id`.
    pub async fn get_dag_run(&self, run_id: &str) -> SahasraResult<DagRunSummary> {
        self.dag.get_run(run_id).await
    }

    /// Approves or rejects an approval gate in `run_id` and resumes execution.
    pub async fn approve_dag_node(
        &self,
        run_id: &str,
        req: DagApproveRequest,
        default_reviewer: &str,
    ) -> SahasraResult<DagRunSummary> {
        self.dag.approve_node(run_id, req, default_reviewer).await
    }

    /// Approves or rejects an approval gate in `run_id` under an authenticated caller context.
    pub async fn approve_dag_node_with_caller(
        &self,
        run_id: &str,
        req: DagApproveRequest,
        default_reviewer: &str,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        self.dag
            .approve_node_with_caller(run_id, req, default_reviewer, caller)
            .await
    }

    /// Resumes a workflow DAG run from its durable or in-memory [`DagCheckpoint`].
    #[allow(clippy::needless_pass_by_value)]
    pub async fn resume_dag_run(
        &self,
        run_id: &str,
        req: DagResumeRequest,
    ) -> SahasraResult<DagRunSummary> {
        self.dag.resume_run(run_id, req.concurrency).await
    }

    /// Resumes a workflow DAG run under an authenticated caller context.
    #[allow(clippy::needless_pass_by_value)]
    pub async fn resume_dag_run_with_caller(
        &self,
        run_id: &str,
        req: DagResumeRequest,
        caller: Option<RequestAuthContext>,
    ) -> SahasraResult<DagRunSummary> {
        self.dag
            .resume_run_with_caller(run_id, req.concurrency, caller)
            .await
    }

    /// Creates a new Multi-Cursor synchronization group.
    pub async fn create_multicursor_group(
        &self,
        req: CreateMultiCursorGroupRequest,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        self.multicursor.create_group(req).await
    }

    /// Creates a new Multi-Cursor synchronization group with authoritative participating enclaves.
    pub async fn create_multicursor_group_with_enclaves(
        &self,
        req: CreateMultiCursorGroupRequest,
        extra_enclaves: Vec<String>,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        self.multicursor
            .create_group_with_enclaves(req, extra_enclaves)
            .await
    }

    /// Returns the authoritative participating enclaves for a Multi-Cursor group.
    pub async fn multicursor_group_enclaves(&self, group_id: &str) -> SahasraResult<Vec<String>> {
        self.multicursor.group_enclaves(group_id).await
    }

    /// Lists all active Multi-Cursor synchronization groups.
    pub async fn list_multicursor_groups(&self) -> Vec<MultiCursorGroupInfo> {
        self.multicursor.list_groups().await
    }

    /// Lists all active Multi-Cursor synchronization groups with their participating enclaves.
    pub async fn list_multicursor_groups_with_enclaves(
        &self,
    ) -> Vec<(MultiCursorGroupInfo, Vec<String>)> {
        self.multicursor.list_groups_with_enclaves().await
    }

    /// Broadcasts a semantic action across a Multi-Cursor group.
    pub async fn broadcast_multicursor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        self.multicursor.broadcast(group_id, req).await
    }

    /// Broadcasts a semantic action across a Multi-Cursor group using `executor` for live followers.
    pub async fn broadcast_multicursor_with_executor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
        executor: Option<&dyn MultiCursorActionExecutor>,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        self.multicursor
            .broadcast_with_executor(group_id, req, executor)
            .await
    }

    /// Validates `enclave`, resolves its policy from [`NetPolicyGuard`], and starts its loopback proxy.
    pub async fn start_enclave_proxy(
        &self,
        enclave: &str,
        req: StartProxyRequest,
    ) -> SahasraResult<EnclaveProxyStatus> {
        EnclaveConfig::default_for(enclave).validate()?;
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        self.proxies.start_proxy(enclave_cfg, req).await
    }

    /// Validates `enclave` and stops its active loopback proxy if running.
    pub async fn stop_enclave_proxy(&self, enclave: &str) -> SahasraResult<EnclaveProxyStatus> {
        EnclaveConfig::default_for(enclave).validate()?;
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        self.proxies.stop_proxy(enclave, &enclave_cfg).await
    }

    /// Validates `enclave` and returns its live loopback proxy status.
    pub async fn enclave_proxy_status(&self, enclave: &str) -> SahasraResult<EnclaveProxyStatus> {
        EnclaveConfig::default_for(enclave).validate()?;
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        Ok(self.proxies.proxy_status(enclave, &enclave_cfg))
    }

    /// Shuts down all managed background resources (active enclave loopback proxies).
    pub async fn shutdown_all(&self) {
        self.proxies.shutdown_all().await;
    }
}

#[cfg(test)]
mod tests {
    use sahasra_core::{
        DefaultPolicyHook, EnclavePolicyMode, ErrorCode, LocalUidAuthProvider, NoopAuditSink,
    };
    use sahasra_swarm::SemanticTarget;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpStream;

    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn test_manager(net_guard: Arc<NetPolicyGuard>) -> Phase456Manager {
        let (events, _rx) = broadcast::channel(64);
        Phase456Manager::new(
            events,
            Arc::new(DefaultPolicyHook),
            net_guard,
            Arc::new(LocalUidAuthProvider::community_default()),
            Arc::new(NoopAuditSink),
        )
    }

    fn browser_node(id: &str, url: &str, depends_on: Vec<&str>) -> DagNodeSpecDto {
        DagNodeSpecDto {
            id: id.to_owned(),
            name: None,
            kind: "browser".to_owned(),
            enclave: None,
            url: Some(url.to_owned()),
            actions: Vec::new(),
            command: Vec::new(),
            env: BTreeMap::new(),
            prompt: None,
            required_reviewers: 0,
            depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
            timeout_ms: Some(10_000),
            retry_max: 0,
        }
    }

    fn cli_node(id: &str, command: Vec<&str>, depends_on: Vec<&str>) -> DagNodeSpecDto {
        DagNodeSpecDto {
            id: id.to_owned(),
            name: None,
            kind: "cli".to_owned(),
            enclave: None,
            url: None,
            actions: Vec::new(),
            command: command.into_iter().map(ToOwned::to_owned).collect(),
            env: BTreeMap::new(),
            prompt: None,
            required_reviewers: 0,
            depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
            timeout_ms: Some(10_000),
            retry_max: 0,
        }
    }

    fn approval_node(id: &str, prompt: &str, depends_on: Vec<&str>) -> DagNodeSpecDto {
        DagNodeSpecDto {
            id: id.to_owned(),
            name: None,
            kind: "approval".to_owned(),
            enclave: None,
            url: None,
            actions: Vec::new(),
            command: Vec::new(),
            env: BTreeMap::new(),
            prompt: Some(prompt.to_owned()),
            required_reviewers: 1,
            depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
            timeout_ms: None,
            retry_max: 0,
        }
    }

    #[tokio::test]
    async fn dag_rejects_dependency_cycles() -> TestResult {
        let manager = test_manager(Arc::new(NetPolicyGuard::new()));
        let cycle_err = manager
            .start_dag_run(
                DagRunRequest {
                    name: "cyclic".to_owned(),
                    concurrency: 2,
                    enclave: None,
                    nodes: vec![
                        browser_node("a", "https://example.com/a", vec!["b"]),
                        browser_node("b", "https://example.com/b", vec!["a"]),
                    ],
                },
                "default",
            )
            .await
            .err()
            .ok_or("expected cycle rejection error")?;
        assert_eq!(cycle_err.code(), ErrorCode::InvalidConfig);
        Ok(())
    }

    #[tokio::test]
    async fn dag_executes_browser_cli_and_approval_resume_flow() -> TestResult {
        let manager = test_manager(Arc::new(NetPolicyGuard::new()));

        let paused = manager
            .start_dag_run(
                DagRunRequest {
                    name: "release-pipeline".to_owned(),
                    concurrency: 2,
                    enclave: Some("default".to_owned()),
                    nodes: vec![
                        browser_node("fetch", "https://example.com/release", vec![]),
                        cli_node(
                            "inspect",
                            vec!["echo", "fetched={{upstream.fetch.output}}"],
                            vec!["fetch"],
                        ),
                        approval_node("gate", "Approve deployment?", vec!["inspect"]),
                        cli_node("deploy", vec!["echo", "deployed-ok"], vec!["gate"]),
                    ],
                },
                "default",
            )
            .await?;

        assert_eq!(paused.state, "paused_for_approval");
        assert_eq!(paused.pending_gates, vec!["gate".to_owned()]);
        assert_eq!(paused.total_nodes, 4);
        assert_eq!(paused.completed_nodes, 2);

        let inspect_node = paused
            .nodes
            .iter()
            .find(|node| node.node_id == "inspect")
            .ok_or("missing inspect node")?;
        assert_eq!(inspect_node.status, DagNodeStatus::Succeeded);
        assert_eq!(
            inspect_node.output.as_deref(),
            Some("fetched=ok: https://example.com/release")
        );
        let inspect_cp = paused
            .checkpoint
            .nodes
            .get("inspect")
            .ok_or("missing inspect checkpoint")?;
        assert_eq!(
            inspect_cp.artifacts.get("exit_code"),
            Some(&serde_json::json!(0))
        );

        let missing_err = manager
            .approve_dag_node(
                &paused.run_id,
                DagApproveRequest {
                    node_id: "does-not-exist".to_owned(),
                    approved: true,
                    reviewer: None,
                    note: None,
                },
                "alice",
            )
            .await
            .err()
            .ok_or("expected missing node error")?;
        assert_eq!(missing_err.code(), ErrorCode::HandNotFound);

        let completed = manager
            .approve_dag_node(
                &paused.run_id,
                DagApproveRequest {
                    node_id: "gate".to_owned(),
                    approved: true,
                    reviewer: Some("alice".to_owned()),
                    note: Some("ship it".to_owned()),
                },
                "fallback-reviewer",
            )
            .await?;

        assert_eq!(completed.state, "completed");
        assert!(completed.pending_gates.is_empty());
        assert_eq!(completed.completed_nodes, 4);
        let deploy_node = completed
            .nodes
            .iter()
            .find(|node| node.node_id == "deploy")
            .ok_or("missing deploy node")?;
        assert_eq!(deploy_node.status, DagNodeStatus::Succeeded);
        assert_eq!(deploy_node.output.as_deref(), Some("deployed-ok"));
        assert_eq!(manager.get_dag_run(&paused.run_id).await?, completed);
        assert_eq!(manager.list_dag_runs().await.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn dag_approval_rejection_halts_downstream_nodes() -> TestResult {
        let manager = test_manager(Arc::new(NetPolicyGuard::new()));
        let mut review_gate = approval_node("review", "Proceed?", vec!["check"]);
        review_gate.kind = "approval_gate".to_owned();

        let paused_reject = manager
            .start_dag_run(
                DagRunRequest {
                    name: "reject-pipeline".to_owned(),
                    concurrency: 2,
                    enclave: None,
                    nodes: vec![
                        browser_node("check", "https://example.com/check", vec![]),
                        review_gate,
                        cli_node("after", vec!["echo", "must-not-run"], vec!["review"]),
                    ],
                },
                "default",
            )
            .await?;
        assert_eq!(paused_reject.state, "paused_for_approval");

        let rejected = manager
            .approve_dag_node(
                &paused_reject.run_id,
                DagApproveRequest {
                    node_id: "review".to_owned(),
                    approved: false,
                    reviewer: Some("bob".to_owned()),
                    note: Some("policy risk".to_owned()),
                },
                "fallback",
            )
            .await?;
        assert_eq!(rejected.state, "rejected");
        assert_eq!(rejected.rejected_gate.as_deref(), Some("review"));
        assert_eq!(rejected.rejection_reason.as_deref(), Some("policy risk"));
        let after_node = rejected
            .nodes
            .iter()
            .find(|node| node.node_id == "after")
            .ok_or("missing after node")?;
        assert_eq!(after_node.status, DagNodeStatus::Pending);
        assert!(after_node.output.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn multicursor_renders_with_secret_redaction_and_ephemeral_extras() -> TestResult {
        let mut allowed_enc = EnclaveConfig::default_for("qa-sync");
        allowed_enc.policy.allow_multi_cursor = true;
        let manager = test_manager(Arc::new(NetPolicyGuard::with_enclaves([allowed_enc])?));

        let f1 = MultiCursorFollowerSpec {
            hand_id: HandId::new("h2"),
            enclave: Some("qa-sync".to_owned()),
            vars: BTreeMap::from([("email".to_owned(), "alice@example.com".to_owned())]),
            secrets: BTreeMap::from([("totp".to_owned(), "998877".to_owned())]),
        };
        let f1_dbg = format!("{f1:?}");
        assert!(f1_dbg.contains(REDACTED_PLACEHOLDER));
        assert!(!f1_dbg.contains("998877"));

        let f2 = MultiCursorFollowerSpec {
            hand_id: HandId::new("h3"),
            enclave: None,
            vars: BTreeMap::from([("email".to_owned(), "bob@example.com".to_owned())]),
            secrets: BTreeMap::from([("totp".to_owned(), "445566".to_owned())]),
        };

        let group = manager
            .create_multicursor_group(CreateMultiCursorGroupRequest {
                group_id: None,
                leader: HandId::new("h1"),
                followers: vec![f1, f2],
                jitter_min_ms: 10,
                jitter_max_ms: 40,
            })
            .await?;
        assert!(group.group_id.starts_with("mc-"));
        assert_eq!(group.followers, vec![HandId::new("h2"), HandId::new("h3")]);

        let broadcast_req = MultiCursorBroadcastRequest {
            action: SemanticAction::Type {
                target: SemanticTarget::by_role_name("textbox", "Auth"),
                text_template: "{{email}}:{{totp}}:{{ephemeral_pin}}".to_owned(),
                submit: true,
            },
            extra_vars: BTreeMap::new(),
            extra_secrets: BTreeMap::from([(
                "ephemeral_pin".to_owned(),
                "SUPER_PIN_777".to_owned(),
            )]),
        };
        let req_dbg = format!("{broadcast_req:?}");
        assert!(req_dbg.contains(REDACTED_PLACEHOLDER));
        assert!(!req_dbg.contains("SUPER_PIN_777"));

        let summary = manager
            .broadcast_multicursor(&group.group_id, broadcast_req)
            .await?;
        assert_eq!(summary.seq, 1);
        assert_eq!(summary.delivered, 2);
        assert_eq!(summary.failed, 0);

        let summary_json = serde_json::to_string(&summary)?;
        let summary_dbg = format!("{summary:?}");
        for leaked in ["998877", "445566", "SUPER_PIN_777"] {
            assert!(!summary_json.contains(leaked));
            assert!(!summary_dbg.contains(leaked));
        }
        for delivery in &summary.deliveries {
            assert_eq!(delivery.status, FollowerDeliveryStatus::Delivered);
            assert!((10..=40).contains(&delivery.jitter_ms));
            let text = delivery
                .redacted_summary
                .as_deref()
                .ok_or("expected redacted_summary")?;
            assert!(text.contains(REDACTED_PLACEHOLDER));
        }

        let second = manager
            .broadcast_multicursor(
                &group.group_id,
                MultiCursorBroadcastRequest {
                    action: SemanticAction::Type {
                        target: SemanticTarget::by_handle("@h1:e1"),
                        text_template: "{{ephemeral_pin}}".to_owned(),
                        submit: false,
                    },
                    extra_vars: BTreeMap::new(),
                    extra_secrets: BTreeMap::new(),
                },
            )
            .await?;
        assert_eq!(second.failed, 2);
        assert_eq!(
            manager.list_multicursor_groups().await[0].broadcasts_sent,
            2
        );
        Ok(())
    }

    #[tokio::test]
    async fn multicursor_enforces_enclave_policy_denials() -> TestResult {
        let mut human_only_enc = EnclaveConfig::default_for("bank");
        human_only_enc.policy.mode = EnclavePolicyMode::HumanOnly;
        human_only_enc.policy.allow_multi_cursor = false;

        let mut no_mc_enc = EnclaveConfig::default_for("isolated");
        no_mc_enc.policy.allow_multi_cursor = false;

        let net_guard = Arc::new(NetPolicyGuard::with_enclaves([human_only_enc, no_mc_enc])?);
        let manager = test_manager(net_guard);

        for denied_enclave in ["bank", "isolated"] {
            let err = manager
                .create_multicursor_group(CreateMultiCursorGroupRequest {
                    group_id: Some(format!("denied-{denied_enclave}")),
                    leader: HandId::new("h1"),
                    followers: vec![MultiCursorFollowerSpec {
                        hand_id: HandId::new("h9"),
                        enclave: Some(denied_enclave.to_owned()),
                        vars: BTreeMap::new(),
                        secrets: BTreeMap::new(),
                    }],
                    jitter_min_ms: 0,
                    jitter_max_ms: 0,
                })
                .await
                .err()
                .ok_or("expected multi-cursor policy denial")?;
            assert_eq!(err.code(), ErrorCode::PolicyDenied);
        }

        assert!(manager.list_multicursor_groups().await.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn enclave_proxy_manager_binds_blocks_fail_closed_reports_and_stops() -> TestResult {
        let req_with_secret = StartProxyRequest {
            port: 0,
            upstream_endpoint: Some("127.0.0.1:8888".to_owned()),
            upstream_username: Some("proxy-user".to_owned()),
            upstream_password: Some("ultra-secret-pass".to_owned()),
            routing_mode: Some(RoutingMode::Proxy),
            upstream_healthy: Some(false),
            deny_domains: Vec::new(),
            allow_domains: Vec::new(),
        };
        let req_dbg = format!("{req_with_secret:?}");
        assert!(req_dbg.contains(REDACTED_PLACEHOLDER));
        assert!(!req_dbg.contains("ultra-secret-pass"));

        let manager = test_manager(Arc::new(NetPolicyGuard::new()));

        let started = manager
            .start_enclave_proxy(
                "corp-fail-closed",
                StartProxyRequest {
                    port: 0,
                    routing_mode: Some(RoutingMode::Proxy),
                    ..StartProxyRequest::default()
                },
            )
            .await?;

        assert!(started.running);
        assert_eq!(started.routing_mode, RoutingMode::Proxy);
        assert!(started.fail_closed);
        assert!(!started.upstream_configured);
        let listen_addr = started
            .listen_addr
            .clone()
            .ok_or("expected bound listen_addr")?;

        // Real TCP HTTP request through the loopback proxy must fail closed with 502.
        let mut stream = TcpStream::connect(&listen_addr).await?;
        stream
            .write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response_bytes = Vec::new();
        stream.read_to_end(&mut response_bytes).await?;
        let response_text = String::from_utf8_lossy(&response_bytes);
        assert!(
            response_text.starts_with("HTTP/1.1 502"),
            "expected 502 fail-closed response, got: {response_text}"
        );

        let live_status = manager.enclave_proxy_status("corp-fail-closed").await?;
        assert!(live_status.running);
        assert_eq!(live_status.requests_blocked, 1);
        assert_eq!(live_status.fail_closed_blocks, 1);
        assert_eq!(live_status.requests_allowed, 0);

        let stopped = manager.stop_enclave_proxy("corp-fail-closed").await?;
        assert!(!stopped.running);
        assert!(stopped.listen_addr.is_none());
        assert_eq!(stopped.requests_blocked, 1);
        assert_eq!(stopped.fail_closed_blocks, 1);

        // Idempotent second stop returns clean stopped status.
        let stopped_again = manager.stop_enclave_proxy("corp-fail-closed").await?;
        assert!(!stopped_again.running);
        assert!(stopped_again.listen_addr.is_none());

        Ok(())
    }

    #[tokio::test]
    async fn dag_persists_durable_checkpoints_on_start_and_approve() -> TestResult {
        let temp_dir = tempfile::tempdir()?;
        let ckpt_dir = temp_dir.path().join("dag-checkpoints");
        let manager =
            test_manager(Arc::new(NetPolicyGuard::new())).with_dag_checkpoint_dir(ckpt_dir.clone());

        assert_eq!(manager.dag().checkpoint_dir(), Some(ckpt_dir.as_path()));

        let paused = manager
            .start_dag_run(
                DagRunRequest {
                    name: "durable-approval-pipeline".to_owned(),
                    concurrency: 2,
                    enclave: Some("default".to_owned()),
                    nodes: vec![
                        browser_node("fetch", "https://example.com/durable", vec![]),
                        approval_node("gate", "Approve release?", vec!["fetch"]),
                        cli_node("deploy", vec!["echo", "release-shipped"], vec!["gate"]),
                    ],
                },
                "default",
            )
            .await?;

        assert_eq!(paused.state, "paused_for_approval");
        let ckpt_path = ckpt_dir.join(format!("{}.dag.json", paused.run_id));
        assert!(ckpt_path.is_file());

        let saved_paused = DagCheckpoint::load_from_path(&ckpt_path)?;
        assert_eq!(saved_paused, paused.checkpoint);
        assert_eq!(
            saved_paused.nodes.get("fetch").map(|node| node.status),
            Some(DagNodeStatus::Succeeded)
        );
        assert_eq!(
            saved_paused.nodes.get("gate").map(|node| node.status),
            Some(DagNodeStatus::WaitingApproval)
        );

        let completed = manager
            .approve_dag_node(
                &paused.run_id,
                DagApproveRequest {
                    node_id: "gate".to_owned(),
                    approved: true,
                    reviewer: Some("alice".to_owned()),
                    note: Some("approved for release".to_owned()),
                },
                "fallback",
            )
            .await?;

        assert_eq!(completed.state, "completed");
        assert_eq!(completed.completed_nodes, 3);

        let saved_completed = DagCheckpoint::load_from_path(&ckpt_path)?;
        assert_eq!(saved_completed, completed.checkpoint);
        assert_eq!(
            saved_completed.nodes.get("deploy").map(|node| node.status),
            Some(DagNodeStatus::Succeeded)
        );
        assert!(saved_completed.approvals.contains_key("gate"));

        // Confirm atomic rename left no stray temporary checkpoint files.
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&ckpt_dir)? {
            entries.push(entry?.file_name().to_string_lossy().into_owned());
        }
        assert_eq!(entries, vec![format!("{}.dag.json", paused.run_id)]);

        Ok(())
    }

    fn build_crash_recovery_request(counter_path: &Path, marker_path: &Path) -> DagRunRequest {
        let mut wave1 = cli_node(
            "wave1_once",
            vec![
                "sh",
                "-c",
                "printf x >> \"$COUNTER_FILE\" && printf 'wave1-ok'",
            ],
            vec![],
        );
        wave1.env.insert(
            "COUNTER_FILE".to_owned(),
            counter_path.to_string_lossy().into_owned(),
        );

        let mut wave2 = cli_node(
            "wave2_guarded",
            vec![
                "sh",
                "-c",
                "test -f \"$MARKER_FILE\" && printf 'wave2-ok:{{upstream.wave1_once.output}}'",
            ],
            vec!["wave1_once"],
        );
        wave2.env.insert(
            "MARKER_FILE".to_owned(),
            marker_path.to_string_lossy().into_owned(),
        );

        let wave3 = cli_node(
            "wave3_finish",
            vec!["echo", "wave3-ok:{{upstream.wave2_guarded.output}}"],
            vec!["wave2_guarded"],
        );

        DagRunRequest {
            name: "crash-recovery-pipeline".to_owned(),
            concurrency: 1,
            enclave: Some("default".to_owned()),
            nodes: vec![wave1, wave2, wave3],
        }
    }

    fn find_summary_node<'a>(
        summary: &'a DagRunSummary,
        node_id: &str,
    ) -> Result<&'a DagNodeStatusDto, String> {
        summary
            .nodes
            .iter()
            .find(|node| node.node_id == node_id)
            .ok_or_else(|| format!("missing `{node_id}` node"))
    }

    #[tokio::test]
    async fn dag_resume_recovers_failed_run_without_rerunning_succeeded_waves() -> TestResult {
        let temp_dir = tempfile::tempdir()?;
        let ckpt_dir = temp_dir.path().join("checkpoints");
        let counter_path = temp_dir.path().join("wave1.counter");
        let marker_path = temp_dir.path().join("wave2.ready");

        let manager =
            test_manager(Arc::new(NetPolicyGuard::new())).with_dag_checkpoint_dir(ckpt_dir.clone());

        let failed = manager
            .start_dag_run(
                build_crash_recovery_request(&counter_path, &marker_path),
                "default",
            )
            .await?;

        assert_eq!(failed.state, "failed");
        assert_eq!(failed.failed_nodes, vec!["wave2_guarded".to_owned()]);
        assert_eq!(failed.completed_nodes, 1);
        assert_eq!(std::fs::read_to_string(&counter_path)?, "x");

        let ckpt_path = ckpt_dir.join(format!("{}.dag.json", failed.run_id));
        assert!(ckpt_path.is_file());
        let saved_failed = DagCheckpoint::load_from_path(&ckpt_path)?;
        assert_eq!(saved_failed, failed.checkpoint);
        assert_eq!(
            saved_failed
                .nodes
                .get("wave1_once")
                .map(|node| (node.status, node.attempts)),
            Some((DagNodeStatus::Succeeded, 1))
        );
        assert_eq!(
            saved_failed
                .nodes
                .get("wave2_guarded")
                .map(|node| (node.status, node.attempts)),
            Some((DagNodeStatus::Failed, 1))
        );

        // Fix the external prerequisite before resuming.
        std::fs::write(&marker_path, b"ready")?;

        let resumed = manager
            .resume_dag_run(
                &failed.run_id,
                DagResumeRequest {
                    concurrency: Some(2),
                },
            )
            .await?;

        assert_eq!(resumed.state, "completed");
        assert!(resumed.failed_nodes.is_empty());
        assert_eq!(resumed.completed_nodes, 3);
        // Wave 1 must NOT have been re-executed on resume.
        assert_eq!(std::fs::read_to_string(&counter_path)?, "x");

        let wave1_dto = find_summary_node(&resumed, "wave1_once")?;
        assert_eq!(wave1_dto.status, DagNodeStatus::Succeeded);
        assert_eq!(wave1_dto.attempts, 1);

        let wave2_dto = find_summary_node(&resumed, "wave2_guarded")?;
        assert_eq!(wave2_dto.status, DagNodeStatus::Succeeded);
        assert_eq!(wave2_dto.attempts, 2);
        assert_eq!(wave2_dto.output.as_deref(), Some("wave2-ok:wave1-ok"));

        let wave3_dto = find_summary_node(&resumed, "wave3_finish")?;
        assert_eq!(wave3_dto.status, DagNodeStatus::Succeeded);
        assert_eq!(wave3_dto.attempts, 1);
        assert_eq!(
            wave3_dto.output.as_deref(),
            Some("wave3-ok:wave2-ok:wave1-ok")
        );

        let saved_resumed = DagCheckpoint::load_from_path(&ckpt_path)?;
        assert_eq!(saved_resumed, resumed.checkpoint);
        assert_eq!(manager.get_dag_run(&failed.run_id).await?, resumed);

        Ok(())
    }

    #[tokio::test]
    async fn dag_resume_validates_inputs_and_checkpoint_paths() -> TestResult {
        let temp_dir = tempfile::tempdir()?;
        let ckpt_dir = temp_dir.path().join("checkpoints");
        let manager =
            test_manager(Arc::new(NetPolicyGuard::new())).with_dag_checkpoint_dir(ckpt_dir.clone());

        assert_eq!(DagResumeRequest::default().concurrency, None);

        let zero_err = manager
            .resume_dag_run(
                "dag-does-not-exist",
                DagResumeRequest {
                    concurrency: Some(0),
                },
            )
            .await
            .err()
            .ok_or("expected invalid concurrency error")?;
        assert_eq!(zero_err.code(), ErrorCode::InvalidConfig);

        let missing_err = manager
            .resume_dag_run("dag-does-not-exist", DagResumeRequest::default())
            .await
            .err()
            .ok_or("expected missing run error")?;
        assert_eq!(missing_err.code(), ErrorCode::HandNotFound);

        assert_eq!(
            manager.dag().checkpoint_path("dag-abc123")?,
            Some(ckpt_dir.join("dag-abc123.dag.json"))
        );

        for invalid_id in ["", ".", "../escape", "nested/run", "nested\\run", "bad\0id"] {
            let err = manager
                .dag()
                .checkpoint_path(invalid_id)
                .err()
                .ok_or_else(|| format!("expected invalid run_id rejection for `{invalid_id}`"))?;
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        // Verify mismatched on-disk checkpoint run_id is rejected on resume.
        let run = manager
            .start_dag_run(
                DagRunRequest {
                    name: "mismatch-check".to_owned(),
                    concurrency: 1,
                    enclave: None,
                    nodes: vec![browser_node("only", "https://example.com/only", vec![])],
                },
                "default",
            )
            .await?;
        let ckpt_path = ckpt_dir.join(format!("{}.dag.json", run.run_id));
        let mut tampered = DagCheckpoint::load_from_path(&ckpt_path)?;
        tampered.run_id = "dag-other-run".to_owned();
        tampered.save_to_path(&ckpt_path)?;

        let mismatch_err = manager
            .resume_dag_run(&run.run_id, DagResumeRequest::default())
            .await
            .err()
            .ok_or("expected checkpoint run_id mismatch error")?;
        assert_eq!(mismatch_err.code(), ErrorCode::VaultError);

        Ok(())
    }
}
