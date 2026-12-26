//! Control-plane backend trait, DTOs, and in-memory local daemon implementation.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::{self, Write as _};
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock as StdRwLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, AuditRecord, AuditSink, AuthContext, AuthProvider,
    BrowserEngine, CallerSource, CloudNodeSpec, CommercialFeature, ConsoleEntry,
    ConsoleLogResponse, ConsoleQuery, CreateHandRequest, DaemonEvent, DefaultPolicyHook,
    EnclaveConfig, EngineMode, EntitlementGate, FleetPlacementDecision, FleetSnapshot,
    GlobalConfig, HandId, HandKind, HandState, HandSummary, HealthResponse, InteractionMode,
    LicenseStatusResponse, LocalOnlyOverflowScheduler, LocalUidAuthProvider, NetworkEntry,
    NetworkLogResponse, NetworkQuery, NoopAuditSink, OverflowMode, OverflowScheduler,
    OverflowTarget, PdfExportRequest, PdfExportResponse, PlacementRequest, PolicyAction,
    PolicyDecision, PolicyEnforcementHook, RbacPermission, SahasraError, SahasraResult,
    ScreenshotRequest, ScreenshotResponse, SnapshotMode, SnapshotNode, SnapshotRequest,
    SnapshotResponse, SwarmRunRequest, SwarmRunStatus, TakeoverRequest, validate_enclave_name,
};
use sahasra_core::{ExecuteRequest, ExecuteResponse, ExecutionOutcome, ExecutionProgress};
pub use sahasra_core::{NavigateAction, NavigateRequest, NavigateResponse};
use sahasra_proto::{CookieRecord, ScreencastConfig, StorageSnapshot};
use sahasra_runtime::{
    ApiResponseResult, DesktopActionResult, EngineMatrixReport, EvictionCandidate,
    McpToolCallResult, RamGovernor,
};
use sahasra_swarm::{SemanticAction, SwarmSchedulerConfig};
use sahasra_vault::{GENESIS_PREV_HASH, SessionCheckpoint, SignedAuditEntry, sign_audit_entry};
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, broadcast, mpsc};

use crate::integrations::{NetPolicyGuard, SwarmRunnerBridge, VaultPersistence};
use crate::phase7_control::{
    ApiHandInvokeRequest, AuditExportQuery, AuditExportResponse, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, FleetPlanRequest, LicenseKeyRequest,
    LicenseVerifyResponse, McpHandCallRequest, MintTokenRequest, MintTokenResponse,
    Phase7EcosystemManager, RbacStatusResponse, RegisterFleetNodeRequest, RequestAuthContext,
    RevokeTokenResponse,
};
use crate::phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagResumeRequest, DagRunRequest,
    DagRunSummary, EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest,
    MigrationReport, MultiCursorActionExecutor, MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary, MultiCursorFollowerOutcome, MultiCursorGroupInfo, Phase456Manager,
    ShutdownRequest, ShutdownResponse, StartProxyRequest, resolve_semantic_target_handle,
};
use crate::recorder::{
    RecordedHttpExchange, RecordingBuffer, ScriptRecordingStatus, StartScriptRecordingRequest,
    StoppedRecordingCapture, load_vault_enclave_cookies, merge_cookies, save_vault_enclave_cookies,
};
use crate::v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus, ScreencastWireFrame, ValidatedHumanInput, compute_overshoot_pct,
    compute_utilization_pct, every_nth_frame_to_fps, sanitize_screencast_config,
    synthetic_screencast_frame, target_mb_below_warn, watermark_for_usage,
};

/// Boxed `Send` future type used for dyn-compatible async methods on [`ControlPlaneBackend`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadCommand, BrowserDownloadContent, BrowserDownloadList,
};

pub(crate) fn downloads_unsupported() -> SahasraError {
    SahasraError::InvalidConfig("controlled downloads require a live Full Chromium Hand".to_owned())
}

const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_AUDIT_CAPACITY: usize = 1024;
const MAX_SNAPSHOT_HISTORY: usize = 64;
const MAX_SIMULATED_DEVTOOLS_ENTRIES: usize = 500;
pub(crate) const MAX_WAIT_ACTION_MS: u64 = 30_000;
const FULL_ENGINE_ESTIMATED_RAM_MB: u64 = 160;
const ECO_ENGINE_ESTIMATED_RAM_MB: u64 = 48;
const RAM_PRESSURE_SOFT_PCT: u64 = 70;
const RAM_PRESSURE_HARD_PCT: u64 = 90;
const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 800;

/// Reserved hand names that collide with static `/v1/hands/<segment>/...` sub-routes.
const RESERVED_HAND_NAMES: [&str; 4] = ["api", "script", "mcp", "desktop"];

tokio::task_local! {
    static CURRENT_REQUEST_AUTH: RequestAuthContext;
    // A scheduler may have proved this ID before an independent client closed
    // it. Re-resolving the stale ID as another Hand's name would break FIFO.
    pub(crate) static EXACT_HAND_ONLY: bool;
}

pub(crate) fn requires_exact_hand() -> bool {
    EXACT_HAND_ONLY.try_with(|exact| *exact).unwrap_or(false)
}

/// Runs `fut` with `ctx` bound as the active request-scoped [`RequestAuthContext`].
pub(crate) async fn scope_request_auth<F: Future>(ctx: RequestAuthContext, fut: F) -> F::Output {
    CURRENT_REQUEST_AUTH.scope(ctx, fut).await
}

/// Returns the active request-scoped [`RequestAuthContext`], if executing inside an authenticated
/// HTTP/WebSocket request handler.
pub(crate) fn current_request_auth() -> Option<RequestAuthContext> {
    CURRENT_REQUEST_AUTH.try_with(Clone::clone).ok()
}

/// Enforces `policy_hook.enforce(...)` and converts [`PolicyDecision::RequireApproval`] as well
/// as [`PolicyDecision::Deny`] into [`SahasraError::PolicyDenied`].
pub(crate) async fn enforce_policy_or_deny(
    policy_hook: &dyn PolicyEnforcementHook,
    auth: &AuthContext,
    caller_source: CallerSource,
    enclave_cfg: &EnclaveConfig,
    action: &PolicyAction,
) -> SahasraResult<()> {
    match policy_hook
        .enforce(auth, caller_source, enclave_cfg, action)
        .await?
    {
        PolicyDecision::Allow => Ok(()),
        PolicyDecision::Deny { reason } | PolicyDecision::RequireApproval { reason } => {
            Err(SahasraError::PolicyDenied(reason))
        }
    }
}

/// Validates a Hand name against reserved control-plane sub-route names and path-unsafe characters.
pub(crate) fn validate_hand_name(name: &str) -> SahasraResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "hand name must not be empty".to_owned(),
        ));
    }
    if RESERVED_HAND_NAMES
        .iter()
        .any(|reserved| trimmed.eq_ignore_ascii_case(reserved))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "hand name `{trimmed}` is reserved; choose a different name"
        )));
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.chars().any(char::is_control)
    {
        return Err(SahasraError::InvalidConfig(format!(
            "hand name `{trimmed}` contains invalid path or control characters"
        )));
    }
    Ok(())
}

/// Collects the sorted, deduplicated list of all enclaves referenced by a [`SwarmRunRequest`].
pub(crate) fn collect_swarm_enclaves(req: &SwarmRunRequest) -> Vec<String> {
    let mut enclaves = BTreeSet::new();
    let default_enclave = req.enclave.trim();
    let default_enclave = if default_enclave.is_empty() {
        "default"
    } else {
        default_enclave
    };
    enclaves.insert(default_enclave.to_owned());
    for task in &req.tasks {
        if let Some(enclave) = task
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            enclaves.insert(enclave.to_owned());
        }
    }
    enclaves.into_iter().collect()
}

/// Filters `records` according to `caller` enclave scope and [`AuditQuery`] predicates (`enclave`,
/// `hand_id`, `actor`, `action`, `outcome`, `since`, and trailing `limit`).
pub(crate) fn filter_audit_records(
    records: Vec<AuditRecord>,
    query: &AuditQuery,
    caller: &RequestAuthContext,
) -> SahasraResult<Vec<AuditRecord>> {
    let enclave_filter = query
        .enclave
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let hand_id_filter = query
        .hand_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let actor_filter = query
        .actor
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let action_filter = query
        .action
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let outcome_filter = query
        .outcome
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let since_filter = match query
        .since
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(raw) => {
            let parsed = DateTime::parse_from_rfc3339(raw).map_err(|err| {
                SahasraError::InvalidConfig(format!(
                    "invalid audit `since` timestamp `{raw}` (expected RFC 3339): {err}"
                ))
            })?;
            Some(parsed.with_timezone(&Utc))
        }
        None => None,
    };

    let mut filtered: Vec<AuditRecord> = records
        .into_iter()
        .filter(|rec| caller.allows_enclave(&rec.enclave))
        .filter(|rec| enclave_filter.is_none_or(|expected| rec.enclave == expected))
        .filter(|rec| {
            hand_id_filter.is_none_or(|expected| {
                rec.hand_id
                    .as_ref()
                    .is_some_and(|id| id.as_str() == expected)
            })
        })
        .filter(|rec| actor_filter.is_none_or(|expected| rec.actor == expected))
        .filter(|rec| action_filter.is_none_or(|expected| rec.action == expected))
        .filter(|rec| outcome_filter.is_none_or(|expected| rec.outcome == expected))
        .filter(|rec| since_filter.is_none_or(|since| rec.timestamp >= since))
        .collect();

    if let Some(limit) = query.limit
        && filtered.len() > limit
    {
        let drop_count = filtered.len() - limit;
        filtered.drain(..drop_count);
    }

    Ok(filtered)
}

/// Deterministic valid 1x1 lossless WebP (`RIFF....WEBPVP8L`) returned by simulated `capture_screenshot` when `"webp"` is requested.
const SIMULATED_WEBP_1X1_BASE64: &str = "UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=";

/// Deterministic valid 1x1 RGB PNG returned by simulated `capture_screenshot`.
const SIMULATED_PNG_1X1_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPgF9cCAACJAFEcS6mRAAAAAElFTkSuQmCC";

/// Deterministic valid 1x1 baseline JFIF JPEG returned by simulated `capture_screenshot` when `"jpeg"` is requested.
const SIMULATED_JPEG_1X1_BASE64: &str = concat!(
    "/9j/4AAQSkZJRgABAQAASABIAAD/wAARCAABAAEDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAEC",
    "AwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAk",
    "M2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJ",
    "ipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3",
    "+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEE",
    "BSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RV",
    "VldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbH",
    "yMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9sAQwACAgICAgIEAgIEBgQEBAYIBgYGBggKCAgICAgK",
    "DAoKCgoKCgwMDAwMDAwMDg4ODg4OEBAQEBASEhISEhISEhIS/9sAQwEDAwMFBAUIBAQIEw0LDRMTExMTExMT",
    "ExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMT/90ABAAB/9oADAMBAAIRAxEAPwD8",
    "W6KKK9088//Z"
);

/// Deterministic minimal valid PDF payload returned by simulated `capture_pdf`.
const SIMULATED_PDF_BYTES: &[u8] = b"%PDF-1.4\n%%EOF\n";

const fn default_resume_snapshot() -> bool {
    true
}

/// Response DTO for `POST /v1/hands/{id}/takeover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverResponse {
    pub hand_id: HandId,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
    pub takeover_token: String,
    pub agent_queue_frozen: bool,
    pub zero_restart: bool,
    pub reason: String,
    pub url: Option<String>,
}

/// Request DTO for `POST /v1/hands/{id}/resume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    #[serde(default, alias = "note")]
    pub human_note: Option<String>,
    #[serde(default = "default_resume_snapshot")]
    pub snapshot: bool,
}

impl Default for ResumeRequest {
    fn default() -> Self {
        Self {
            human_note: None,
            snapshot: true,
        }
    }
}

/// Response DTO for `POST /v1/hands/{id}/resume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeResponse {
    pub hand_id: HandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<BrowserEngine>,
    pub previous_state: HandState,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
    pub url: Option<String>,
    pub snapshot_rev: u64,
    pub human_note: Option<String>,
    pub agent_queue_frozen: bool,
    #[serde(default)]
    pub restored_from_checkpoint: bool,
    #[serde(default)]
    pub cookies_restored: usize,
    #[serde(default)]
    pub local_storage_restored: usize,
}

/// Optional query filter for `GET /v1/hands`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HandListFilter {
    /// Use cached usage for identity lookups. Normal inventory reads refresh RSS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_usage: Option<bool>,
    #[serde(default)]
    pub state: Option<HandState>,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub include_hibernated: Option<bool>,
}

/// Optional query parameters for `GET /v1/audit`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub hand_id: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub since: Option<String>,
}

/// Flat JSON response wrapper for Swarm run endpoints emitting the participating `enclaves`
/// alongside [`SwarmRunStatus`] fields without modifying `sahasra_core::SwarmRunStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmRunStatusResponse {
    #[serde(flatten)]
    pub status: SwarmRunStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enclaves: Vec<String>,
}

/// Multi-cursor group summary paired with its authoritative participating enclaves.
pub type MultiCursorGroupWithEnclaves = (MultiCursorGroupInfo, Vec<String>);

pub(crate) fn browser_dialog_unsupported() -> SahasraError {
    SahasraError::ProtocolError(
        "JavaScript dialogs require a live Chromium browser Hand".to_owned(),
    )
}

/// Dyn-compatible control-plane backend contract used by HTTP routes and WebSocket streams.
pub trait ControlPlaneBackend: Send + Sync + fmt::Debug {
    fn health(&self) -> BoxFuture<'_, SahasraResult<HealthResponse>>;

    fn license_status(&self) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>>;

    fn list_enclaves(&self) -> BoxFuture<'_, SahasraResult<Vec<EnclaveConfig>>>;

    fn list_hands(&self, filter: HandListFilter) -> BoxFuture<'_, SahasraResult<Vec<HandSummary>>>;

    fn create_hand(&self, req: CreateHandRequest) -> BoxFuture<'_, SahasraResult<HandSummary>>;

    /// Read the authorized summary for routing and internal operations.
    /// Do not force an OS resource probe on the authorization path.
    fn get_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>>;

    /// Explicit single-Hand inspection may refresh resource usage.
    fn get_hand_with_usage(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        self.get_hand(hand_id)
    }

    fn delete_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>>;

    fn navigate(
        &self,
        hand_id: &HandId,
        req: NavigateRequest,
    ) -> BoxFuture<'_, SahasraResult<NavigateResponse>>;

    fn snapshot(
        &self,
        hand_id: &HandId,
        req: SnapshotRequest,
    ) -> BoxFuture<'_, SahasraResult<SnapshotResponse>>;

    fn hand_tabs(
        &self,
        _hand_id: &HandId,
        _request: Option<sahasra_core::tabs::TabRequest>,
    ) -> BoxFuture<'_, SahasraResult<sahasra_core::tabs::HandTabs>> {
        Box::pin(async {
            Err(SahasraError::InvalidConfig(
                "tab management requires a live Full Chromium Hand".to_owned(),
            ))
        })
    }

    fn console_logs(
        &self,
        hand_id: &HandId,
        query: ConsoleQuery,
    ) -> BoxFuture<'_, SahasraResult<ConsoleLogResponse>>;

    fn network_logs(
        &self,
        hand_id: &HandId,
        query: NetworkQuery,
    ) -> BoxFuture<'_, SahasraResult<NetworkLogResponse>>;

    fn browser_dialog(
        &self,
        _hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<sahasra_core::browser_dialogs::BrowserDialogStatus>> {
        Box::pin(async { Err(browser_dialog_unsupported()) })
    }

    fn resolve_browser_dialog(
        &self,
        _hand_id: &HandId,
        _req: sahasra_core::browser_dialogs::ResolveBrowserDialog,
    ) -> BoxFuture<'_, SahasraResult<sahasra_core::browser_dialogs::BrowserDialogResolution>> {
        Box::pin(async { Err(browser_dialog_unsupported()) })
    }

    fn network_detail(
        &self,
        _hand_id: &HandId,
        _query: NetworkDetailQuery,
    ) -> BoxFuture<'_, SahasraResult<NetworkDetailResponse>> {
        Box::pin(async {
            Err(SahasraError::ProtocolError(
                "network request detail requires a live browser target".to_owned(),
            ))
        })
    }

    fn browser_downloads(
        &self,
        _hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownloadList>> {
        Box::pin(async { Err(downloads_unsupported()) })
    }

    fn browser_download_status(
        &self,
        _hand_id: &HandId,
        _id: String,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownload>> {
        Box::pin(async { Err(downloads_unsupported()) })
    }

    fn browser_download_content(
        &self,
        _hand_id: &HandId,
        _id: String,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownloadContent>> {
        Box::pin(async { Err(downloads_unsupported()) })
    }

    fn control_browser_download(
        &self,
        _hand_id: &HandId,
        _command: BrowserDownloadCommand,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownload>> {
        Box::pin(async { Err(downloads_unsupported()) })
    }

    fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: ScreenshotRequest,
    ) -> BoxFuture<'_, SahasraResult<ScreenshotResponse>>;

    fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: PdfExportRequest,
    ) -> BoxFuture<'_, SahasraResult<PdfExportResponse>>;

    fn act(&self, hand_id: &HandId, req: ActRequest) -> BoxFuture<'_, SahasraResult<ActResponse>>;

    /// The live backend overrides this with one locked operation and journal.
    /// Simulators may provide the legacy action/diff shape only.
    fn execute(
        &self,
        hand_id: &HandId,
        req: ExecuteRequest,
    ) -> BoxFuture<'_, SahasraResult<ExecuteResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            req.validate()?;
            if req.requires_live_execution() {
                return Err(SahasraError::InvalidConfig(
                    "guarded execution requires the live backend".into(),
                ));
            }
            let mut act = self
                .act(
                    &hand_id,
                    ActRequest {
                        actions: req.actions,
                    },
                )
                .await?;
            let mut execution = ExecutionProgress {
                completed_steps: act.applied,
                outcome: ExecutionOutcome::Dispatched,
                ..ExecutionProgress::default()
            };
            let mut snapshot = None;
            let diff = if req.return_diff {
                let diff = self
                    .snapshot(
                        &hand_id,
                        SnapshotRequest {
                            mode: SnapshotMode::Diff,
                            since_rev: req.expected_rev,
                            include_text: req.include_text,
                            include_iframes: req.include_iframes,
                            ..SnapshotRequest::default()
                        },
                    )
                    .await
                    .map_err(|source| SahasraError::ExecutionFailed {
                        source: Box::new(source),
                        progress: Box::new(execution.clone()),
                    })?;
                execution.snapshot_rev = Some(diff.rev);
                act.snapshot_rev = diff.rev;
                if req.return_snapshot {
                    snapshot = Some(diff.clone());
                }
                Some(diff.text)
            } else {
                None
            };
            Ok(ExecuteResponse {
                act,
                execution,
                diff,
                snapshot,
            })
        })
    }

    fn operation_progress(
        &self,
        _hand_id: &HandId,
        _id: String,
    ) -> BoxFuture<'_, SahasraResult<ExecutionProgress>> {
        Box::pin(async { Err(SahasraError::OperationNotFound) })
    }

    fn takeover(
        &self,
        hand_id: &HandId,
        req: TakeoverRequest,
    ) -> BoxFuture<'_, SahasraResult<TakeoverResponse>>;

    fn resume(
        &self,
        hand_id: &HandId,
        req: ResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<ResumeResponse>>;

    fn hibernate_hand(
        &self,
        hand_id: &HandId,
        req: HibernateRequest,
    ) -> BoxFuture<'_, SahasraResult<HibernateResponse>>;

    fn migrate_hand(
        &self,
        hand_id: &HandId,
        req: MigrateRequest,
    ) -> BoxFuture<'_, SahasraResult<MigrationReport>>;

    fn start_swarm_run(&self, req: SwarmRunRequest)
    -> BoxFuture<'_, SahasraResult<SwarmRunStatus>>;

    fn start_swarm_run_with_enclaves(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>>;

    fn list_swarm_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatus>>>;

    fn list_swarm_runs_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatusResponse>>>;

    fn get_swarm_run(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>>;

    fn get_swarm_run_with_enclaves(
        &self,
        swarm_id: &str,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>>;

    fn swarm_run_enclaves(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<Vec<String>>>;

    fn start_dag_run(&self, req: DagRunRequest) -> BoxFuture<'_, SahasraResult<DagRunSummary>>;

    fn list_dag_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<DagRunSummary>>>;

    fn get_dag_run(&self, run_id: &str) -> BoxFuture<'_, SahasraResult<DagRunSummary>>;

    fn approve_dag_node(
        &self,
        run_id: &str,
        req: DagApproveRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>>;

    fn resume_dag_run(
        &self,
        run_id: &str,
        req: DagResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>>;

    fn engine_matrix(&self) -> BoxFuture<'_, SahasraResult<EngineMatrixReport>>;

    fn enclave_isolation(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveIsolationReport>>;

    fn export_audit(
        &self,
        query: AuditExportQuery,
    ) -> BoxFuture<'_, SahasraResult<AuditExportResponse>>;

    fn invoke_api_hand(
        &self,
        req: ApiHandInvokeRequest,
    ) -> BoxFuture<'_, SahasraResult<ApiResponseResult>>;

    fn call_mcp_hand(
        &self,
        req: McpHandCallRequest,
    ) -> BoxFuture<'_, SahasraResult<McpToolCallResult>>;

    fn execute_desktop_action(
        &self,
        req: DesktopHandActionRequest,
    ) -> BoxFuture<'_, SahasraResult<DesktopActionResult>>;

    fn activate_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>>;

    fn verify_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseVerifyResponse>>;

    fn rbac_status(
        &self,
        auth_header: Option<String>,
    ) -> BoxFuture<'_, SahasraResult<RbacStatusResponse>>;

    fn mint_rbac_token(
        &self,
        req: MintTokenRequest,
    ) -> BoxFuture<'_, SahasraResult<MintTokenResponse>>;

    fn revoke_rbac_token(
        &self,
        token_id: &str,
    ) -> BoxFuture<'_, SahasraResult<RevokeTokenResponse>>;

    fn rbac_authorize_request(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclave: Option<&str>,
    ) -> SahasraResult<AuthContext>;

    fn rbac_authorize_request_with_context(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclaves: &[String],
        caller_source: CallerSource,
    ) -> SahasraResult<RequestAuthContext>;

    fn list_fleet_nodes(&self) -> BoxFuture<'_, SahasraResult<FleetSnapshot>>;

    fn register_fleet_node(
        &self,
        req: RegisterFleetNodeRequest,
    ) -> BoxFuture<'_, SahasraResult<CloudNodeSpec>>;

    fn delete_fleet_node(
        &self,
        node_id: &str,
    ) -> BoxFuture<'_, SahasraResult<DeleteFleetNodeResponse>>;

    fn plan_fleet_placement(
        &self,
        req: FleetPlanRequest,
    ) -> BoxFuture<'_, SahasraResult<FleetPlacementDecision>>;

    fn create_multicursor_group(
        &self,
        req: CreateMultiCursorGroupRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorGroupInfo>>;

    fn list_multicursor_groups(&self) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupInfo>>>;

    fn list_multicursor_groups_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupWithEnclaves>>>;

    fn multicursor_group_enclaves(
        &self,
        group_id: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<String>>>;

    fn broadcast_multicursor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorBroadcastSummary>>;

    fn start_enclave_proxy(
        &self,
        enclave: &str,
        req: StartProxyRequest,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>>;

    fn stop_enclave_proxy(&self, enclave: &str)
    -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>>;

    fn enclave_proxy_status(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>>;

    fn list_audit_records(
        &self,
        query: AuditQuery,
    ) -> BoxFuture<'_, SahasraResult<Vec<AuditRecord>>>;

    fn request_shutdown(
        &self,
        req: ShutdownRequest,
    ) -> BoxFuture<'_, SahasraResult<ShutdownResponse>>;

    fn start_hand_screencast(
        &self,
        hand_id: HandId,
        config: ScreencastConfig,
    ) -> BoxFuture<'_, SahasraResult<mpsc::Receiver<ScreencastWireFrame>>>;

    fn send_human_input(
        &self,
        hand_id: HandId,
        req: HumanInputRequest,
    ) -> BoxFuture<'_, SahasraResult<HumanInputResponse>>;

    fn governor_status(&self) -> BoxFuture<'_, SahasraResult<RamGovernorStatus>>;

    fn enforce_governor(
        &self,
        req: RamGovernorEnforceRequest,
    ) -> BoxFuture<'_, SahasraResult<RamGovernorEnforceResponse>>;

    fn check_enclave_url_policy(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
    ) -> BoxFuture<'_, SahasraResult<()>>;

    fn check_enclave_policy(
        &self,
        enclave: &str,
        action: PolicyAction,
    ) -> BoxFuture<'_, SahasraResult<()>>;

    fn inject_hand_cookies(
        &self,
        hand_id: &HandId,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>>;

    fn export_hand_cookies(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>>;

    fn export_enclave_cookies(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>>;

    fn save_enclave_cookies(
        &self,
        enclave: &str,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>>;

    fn start_hand_recording(
        &self,
        hand_id: &HandId,
        req: StartScriptRecordingRequest,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>>;

    fn hand_recording_status(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>>;

    fn stop_hand_recording(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<StoppedRecordingCapture>>;

    fn reload_config(
        &self,
        config: GlobalConfig,
        enclaves: Vec<EnclaveConfig>,
    ) -> BoxFuture<'_, SahasraResult<usize>>;

    fn current_config(&self) -> GlobalConfig;

    fn record_system_audit(
        &self,
        action: String,
        enclave: String,
        metadata: serde_json::Value,
    ) -> BoxFuture<'_, SahasraResult<()>>;

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent>;
}

#[derive(Debug, Clone)]
struct SnapshotRevision {
    rev: u64,
    url: String,
    title: String,
    nodes: Vec<SnapshotNode>,
}

struct NewHandParams {
    hand_id: HandId,
    name: String,
    enclave: String,
    url: Option<String>,
    engine_mode: EngineMode,
    engine: BrowserEngine,
    interaction_mode: InteractionMode,
    takeover_token: Option<String>,
    pid: u32,
}

#[derive(Debug, Clone)]
struct HandRecord {
    summary: HandSummary,
    url_history: Vec<String>,
    history_index: usize,
    nodes: Vec<SnapshotNode>,
    next_node_seq: u64,
    snapshot_history: VecDeque<SnapshotRevision>,
    last_observed_rev: Option<u64>,
    agent_queue_frozen: bool,
    previous_interaction_mode: InteractionMode,
    takeover_token: Option<String>,
    human_note: Option<String>,
    cookies: Vec<CookieRecord>,
    local_storage: BTreeMap<String, String>,
    hibernated_checkpoint: Option<StorageSnapshot>,
    console_logs: VecDeque<ConsoleEntry>,
    network_logs: VecDeque<NetworkEntry>,
    next_network_req_seq: u64,
}

impl HandRecord {
    fn new(params: NewHandParams) -> Self {
        let now = Utc::now();
        let engine = params.engine;
        let rss_mb = estimated_ram_mb_for(params.engine_mode);
        let effective_url = params
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned());
        let effective_title = derive_page_title(&effective_url, &params.name);
        let summary_title = params.url.as_ref().map(|_| effective_title.clone());
        let (state, agent_queue_frozen, previous_interaction_mode) =
            if params.interaction_mode == InteractionMode::Takeover {
                (HandState::Paused, true, InteractionMode::Headless)
            } else {
                (HandState::Running, false, params.interaction_mode)
            };

        let nodes = initial_snapshot_nodes(&params.hand_id, &effective_title);
        let mut snapshot_history = VecDeque::with_capacity(MAX_SNAPSHOT_HISTORY);
        snapshot_history.push_back(SnapshotRevision {
            rev: 1,
            url: effective_url.clone(),
            title: effective_title,
            nodes: nodes.clone(),
        });

        let summary = HandSummary {
            hand_id: params.hand_id,
            name: params.name,
            enclave: params.enclave,
            kind: HandKind::Browser,
            engine_mode: params.engine_mode,
            engine,
            interaction_mode: params.interaction_mode,
            state,
            url: params.url.clone(),
            title: summary_title,
            rss_mb,
            pid: Some(params.pid),
            snapshot_rev: 1,
            created_at: now,
            updated_at: now,
        };

        let mut record = Self {
            summary,
            url_history: vec![effective_url],
            history_index: 0,
            nodes,
            next_node_seq: 4,
            snapshot_history,
            last_observed_rev: None,
            agent_queue_frozen,
            previous_interaction_mode,
            takeover_token: params.takeover_token,
            human_note: None,
            cookies: Vec::new(),
            local_storage: BTreeMap::new(),
            hibernated_checkpoint: None,
            console_logs: VecDeque::new(),
            network_logs: VecDeque::new(),
            next_network_req_seq: 0,
        };
        if let Some(initial_url) = params.url.as_deref()
            && !initial_url.eq_ignore_ascii_case("about:blank")
        {
            record.record_simulated_navigation_network(initial_url);
        }
        record
    }

    fn allocate_network_request_id(&mut self) -> String {
        self.next_network_req_seq = self.next_network_req_seq.saturating_add(1);
        format!("req-{}", self.next_network_req_seq)
    }

    fn push_console_entry(&mut self, entry: ConsoleEntry) {
        while self.console_logs.len() >= MAX_SIMULATED_DEVTOOLS_ENTRIES {
            self.console_logs.pop_front();
        }
        self.console_logs.push_back(entry);
    }

    fn push_network_entry(&mut self, entry: NetworkEntry) {
        while self.network_logs.len() >= MAX_SIMULATED_DEVTOOLS_ENTRIES {
            self.network_logs.pop_front();
        }
        self.network_logs.push_back(entry);
    }

    fn record_simulated_navigation_network(&mut self, url: &str) {
        let request_id = self.allocate_network_request_id();
        self.push_network_entry(NetworkEntry {
            request_id,
            method: "GET".to_owned(),
            url: url.to_owned(),
            status: Some(200),
            mime_type: Some("text/html".to_owned()),
            resource_type: Some("Document".to_owned()),
            duration_ms: Some(12),
            failed: false,
            error_text: None,
            timestamp_ms: current_timestamp_ms(),
        });
    }

    fn effective_url(&self) -> String {
        self.summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned())
    }

    fn effective_title(&self) -> String {
        let url = self.effective_url();
        self.summary
            .title
            .clone()
            .unwrap_or_else(|| derive_page_title(&url, &self.summary.name))
    }

    fn allocate_handle(&mut self) -> String {
        let seq = self.next_node_seq;
        self.next_node_seq = self.next_node_seq.saturating_add(1);
        format!("@{}:e{seq}", self.summary.hand_id)
    }

    fn refresh_page_nodes(&mut self, url: &str, title: &str) {
        if let Some(heading) = self.nodes.first_mut() {
            title.clone_into(&mut heading.name);
        }
        self.nodes.retain(|node| node.role != "link");
        let link_handle = self.allocate_handle();
        self.nodes.push(SnapshotNode {
            handle: link_handle,
            role: "link".to_owned(),
            name: url.to_owned(),
            value: None,
            focusable: true,
            states: sahasra_core::AxStates::default(),
        });
    }

    fn upsert_status_node(&mut self, value: String) {
        if let Some(status) = self.nodes.iter_mut().find(|node| node.role == "status") {
            status.value = Some(value);
            return;
        }
        let handle = self.allocate_handle();
        self.nodes.push(SnapshotNode {
            handle,
            role: "status".to_owned(),
            name: "Last action".to_owned(),
            value: Some(value),
            focusable: false,
            states: sahasra_core::AxStates::default(),
        });
    }

    fn push_snapshot_revision(&mut self, url: String, title: String) {
        while self.snapshot_history.len() >= MAX_SNAPSHOT_HISTORY {
            self.snapshot_history.pop_front();
        }
        self.snapshot_history.push_back(SnapshotRevision {
            rev: self.summary.snapshot_rev,
            url,
            title,
            nodes: self.nodes.clone(),
        });
    }

    fn apply_navigation(
        &mut self,
        action: NavigateAction,
        goto_url: Option<String>,
    ) -> (String, String) {
        let target_url = match action {
            NavigateAction::Goto => {
                let url = goto_url.unwrap_or_else(|| "about:blank".to_owned());
                if self.history_index + 1 < self.url_history.len() {
                    self.url_history.truncate(self.history_index + 1);
                }
                self.url_history.push(url.clone());
                self.history_index = self.url_history.len().saturating_sub(1);
                url
            }
            NavigateAction::Back => {
                self.history_index = self.history_index.saturating_sub(1);
                self.url_history
                    .get(self.history_index)
                    .cloned()
                    .unwrap_or_else(|| "about:blank".to_owned())
            }
            NavigateAction::Forward => {
                if self.history_index + 1 < self.url_history.len() {
                    self.history_index += 1;
                }
                self.url_history
                    .get(self.history_index)
                    .cloned()
                    .unwrap_or_else(|| "about:blank".to_owned())
            }
            NavigateAction::Reload => self
                .url_history
                .get(self.history_index)
                .cloned()
                .unwrap_or_else(|| "about:blank".to_owned()),
        };

        let title = derive_page_title(&target_url, &self.summary.name);
        self.summary.url = Some(target_url.clone());
        self.summary.title = Some(title.clone());
        self.refresh_page_nodes(&target_url, &title);
        self.record_simulated_navigation_network(&target_url);
        (target_url, title)
    }

    fn apply_eval_action(&mut self, expression: &str) -> SahasraResult<Option<DaemonEvent>> {
        let trimmed = expression.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "eval action requires a non-empty expression".to_owned(),
            ));
        }
        let result = match trimmed {
            "document.title" => self.effective_title(),
            "window.location.href" | "location.href" => self.effective_url(),
            other => format!("eval:{other}"),
        };
        let (level, text) = parse_simulated_eval_console(trimmed, &result);
        self.push_console_entry(ConsoleEntry {
            level,
            text,
            timestamp_ms: current_timestamp_ms(),
            url: Some(self.effective_url()),
            line: Some(1),
        });
        self.upsert_status_node(result);
        Ok(None)
    }

    fn apply_handle_cursor_action(
        &mut self,
        handle: &str,
        status: String,
        new_value: Option<String>,
        actor: &str,
        now: DateTime<Utc>,
    ) -> SahasraResult<Option<DaemonEvent>> {
        let idx = self.find_node_index_or_log_error(handle)?;
        let label = self.nodes[idx].name.clone();
        if let Some(val) = new_value {
            self.nodes[idx].value = Some(val);
        }
        if !status.is_empty() {
            self.upsert_status_node(status);
        }
        Ok(Some(cursor_event(
            &self.summary.hand_id,
            actor,
            idx,
            Some(handle.to_owned()),
            Some(label),
            now,
        )))
    }

    fn apply_upload_action(
        &mut self,
        handle: &str,
        files: &[String],
        actor: &str,
        now: DateTime<Utc>,
    ) -> SahasraResult<Option<DaemonEvent>> {
        let target_handle = handle.trim();
        let uploaded_names: Vec<String> = files
            .iter()
            .map(|raw| {
                let trimmed = raw.trim();
                Path::new(trimmed)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(trimmed)
                    .to_owned()
            })
            .collect();
        let joined_names = uploaded_names.join(", ");
        self.apply_handle_cursor_action(
            target_handle,
            format!("upload:{target_handle}={joined_names}"),
            Some(joined_names),
            actor,
            now,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one exhaustive arm per protocol action"
    )]
    fn apply_single_action(
        &mut self,
        action: &ActKind,
        actor: &str,
    ) -> SahasraResult<Option<DaemonEvent>> {
        let now = Utc::now();
        match action {
            ActKind::PointerClick { .. }
            | ActKind::FillDigits { .. }
            | ActKind::WaitForValue { .. } => Err(SahasraError::TargetNotActionable(
                "this action requires a Full Chromium Hand".to_owned(),
            )),
            ActKind::Drag { .. } => Err(SahasraError::ProtocolError(
                "drag is not supported by the simulated browser engine".to_owned(),
            )),
            ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Focus { .. }
            | ActKind::DoubleClick { .. } => Err(SahasraError::ProtocolError(
                "native form actions are not supported by the simulated browser engine".to_owned(),
            )),
            ActKind::Navigate { url } => {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    return Err(SahasraError::InvalidConfig(
                        "navigate action requires a non-empty url".to_owned(),
                    ));
                }
                let _ = self.apply_navigation(NavigateAction::Goto, Some(trimmed.to_owned()));
                Ok(None)
            }
            ActKind::Click { handle } => {
                self.apply_handle_cursor_action(handle, format!("click:{handle}"), None, actor, now)
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let status = if *submit {
                    format!("type+submit:{handle}")
                } else {
                    String::new()
                };
                self.apply_handle_cursor_action(handle, status, Some(text.clone()), actor, now)
            }
            ActKind::Key { key } => {
                let trimmed = key.trim();
                if trimmed.is_empty() {
                    return Err(SahasraError::InvalidConfig(
                        "key action requires a non-empty key name".to_owned(),
                    ));
                }
                let label = format!("key:{trimmed}");
                self.upsert_status_node(label.clone());
                Ok(Some(cursor_event(
                    &self.summary.hand_id,
                    actor,
                    0,
                    None,
                    Some(label),
                    now,
                )))
            }
            ActKind::WaitMs { ms } => {
                self.upsert_status_node(format!("wait:{ms}ms"));
                Ok(None)
            }
            ActKind::Eval { expression } => self.apply_eval_action(expression),
            ActKind::Hover { handle } => {
                self.apply_handle_cursor_action(handle, format!("hover:{handle}"), None, actor, now)
            }
            ActKind::Select { handle, value } => self.apply_handle_cursor_action(
                handle,
                format!("select:{handle}={value}"),
                Some(value.clone()),
                actor,
                now,
            ),
            ActKind::Scroll {
                handle,
                delta_x,
                delta_y,
            } => {
                let (idx, target_handle) = if let Some(h) = handle {
                    (self.find_node_index_or_log_error(h)?, Some(h.clone()))
                } else {
                    (0, None)
                };
                let label = format!("scroll:{delta_x},{delta_y}");
                self.upsert_status_node(label.clone());
                Ok(Some(cursor_event(
                    &self.summary.hand_id,
                    actor,
                    idx,
                    target_handle,
                    Some(label),
                    now,
                )))
            }
            ActKind::WaitForText { text, .. } => {
                self.upsert_status_node(format!("wait_for_text:{}", text.trim()));
                Ok(None)
            }
            ActKind::WaitForUrl { pattern, .. } => {
                self.upsert_status_node(format!("wait_for_url:{}", pattern.trim()));
                Ok(None)
            }
            ActKind::WaitForSelector {
                selector, state, ..
            } => self.apply_selector_wait(selector, *state),
            ActKind::Upload { handle, files } => {
                self.apply_upload_action(handle, files, actor, now)
            }
        }
    }

    fn apply_selector_wait(
        &mut self,
        selector: &str,
        state: sahasra_core::SelectorState,
    ) -> SahasraResult<Option<DaemonEvent>> {
        if state != sahasra_core::SelectorState::Attached {
            return Err(SahasraError::ProtocolError(
                "the simulated backend only supports attached selector waits".to_owned(),
            ));
        }
        self.upsert_status_node(format!("wait_for_selector:{}", selector.trim()));
        Ok(None)
    }

    fn find_node_index_or_log_error(&mut self, handle: &str) -> SahasraResult<usize> {
        match self.find_node_index(handle) {
            Ok(idx) => Ok(idx),
            Err(err) => {
                self.push_console_entry(ConsoleEntry {
                    level: "error".to_owned(),
                    text: err.to_string(),
                    timestamp_ms: current_timestamp_ms(),
                    url: Some(self.effective_url()),
                    line: None,
                });
                Err(err)
            }
        }
    }

    fn find_node_index(&self, handle: &str) -> SahasraResult<usize> {
        self.nodes
            .iter()
            .position(|node| node.handle == handle)
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "unknown or stale snapshot handle `{handle}` on hand `{}`",
                    self.summary.hand_id
                ))
            })
    }
}

#[derive(Debug, Default)]
struct DaemonStore {
    next_hand_seq: u64,
    next_takeover_seq: u64,
    next_audit_seq: u64,
    last_audit_hash: String,
    hands: BTreeMap<HandId, HandRecord>,
    swarms: BTreeMap<String, SwarmRunStatus>,
    swarm_enclaves: HashMap<String, Vec<String>>,
    audit_chain: VecDeque<SignedAuditEntry>,
    enclave_cookies: BTreeMap<String, Vec<CookieRecord>>,
    recordings: BTreeMap<HandId, RecordingBuffer>,
}

impl DaemonStore {
    fn total_rss_mb(&self) -> u64 {
        self.hands
            .values()
            .filter(|hand| hand.summary.state.is_live())
            .map(|hand| hand.summary.rss_mb)
            .fold(0_u64, u64::saturating_add)
    }

    fn active_hands_count(&self) -> usize {
        self.hands
            .values()
            .filter(|hand| hand.summary.state.is_live())
            .count()
    }
}

struct ValidatedCreateHand {
    name: String,
    enclave: String,
    url: Option<String>,
    engine_mode: EngineMode,
    engine: BrowserEngine,
    interaction_mode: InteractionMode,
}

struct LocalMigrationState {
    prev_state: HandState,
    from_mode: EngineMode,
    to_mode: EngineMode,
    from_engine: BrowserEngine,
    to_engine: BrowserEngine,
    summary: HandSummary,
    storage: StorageSnapshot,
}

/// Local [`ControlPlaneBackend`] implementing Hand lifecycle, snapshots, zero-restart
/// takeover/resume, enclave network policy enforcement, SQLite WAL persistence,
/// bounded Swarm execution, audit logging, and live event streaming.
pub struct LocalDaemonBackend {
    config: StdRwLock<GlobalConfig>,
    socket_path: String,
    started_at: Instant,
    entitlement_gate: EntitlementGate,
    license_path: Option<String>,
    auth_provider: Arc<dyn AuthProvider>,
    audit_sink: Arc<dyn AuditSink>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    overflow_scheduler: Arc<dyn OverflowScheduler>,
    events: broadcast::Sender<DaemonEvent>,
    audit_capacity: usize,
    store: Arc<RwLock<DaemonStore>>,
    vault: Option<VaultPersistence>,
    vault_owns_audit_sink: bool,
    net_guard: Arc<NetPolicyGuard>,
    swarm_bridge: StdRwLock<SwarmRunnerBridge>,
    phase456: Phase456Manager,
    phase7: Phase7EcosystemManager,
    dag_checkpoint_dir: Option<PathBuf>,
}

impl fmt::Debug for LocalDaemonBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalDaemonBackend")
            .field("config", &self.current_config_snapshot())
            .field("socket_path", &self.socket_path)
            .field("edition", &self.phase7.license().edition())
            .field("license_path", &self.license_path)
            .field("audit_capacity", &self.audit_capacity)
            .field("has_vault", &self.vault.is_some())
            .field("dag_checkpoint_dir", &self.dag_checkpoint_dir)
            .finish_non_exhaustive()
    }
}

impl LocalDaemonBackend {
    /// Creates a new [`LocalDaemonBackend`] configured with Community Edition defaults.
    pub fn new(config: GlobalConfig, socket_path: impl Into<String>) -> Self {
        let (events, _) = broadcast::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        let entitlement_gate = EntitlementGate::community();
        let auth_provider: Arc<dyn AuthProvider> =
            Arc::new(LocalUidAuthProvider::community_default());
        let audit_sink: Arc<dyn AuditSink> = Arc::new(NoopAuditSink);
        let policy_hook: Arc<dyn PolicyEnforcementHook> = Arc::new(DefaultPolicyHook);
        let net_guard = Arc::new(NetPolicyGuard::new());
        let swarm_bridge = SwarmRunnerBridge::new(
            entitlement_gate.clone(),
            SwarmSchedulerConfig::default(),
            events.clone(),
            Arc::clone(&policy_hook),
            Arc::clone(&net_guard),
            Arc::clone(&auth_provider),
            Arc::clone(&audit_sink),
        );
        let phase456 = Phase456Manager::new(
            events.clone(),
            Arc::clone(&policy_hook),
            Arc::clone(&net_guard),
            Arc::clone(&auth_provider),
            Arc::clone(&audit_sink),
        );
        let phase7 = Phase7EcosystemManager::new(entitlement_gate.clone(), None)
            .with_allow_live_desktop_mutations(config.allow_live_desktop_mutations)
            .with_require_rbac(config.require_rbac);

        Self {
            config: StdRwLock::new(config),
            socket_path: socket_path.into(),
            started_at: Instant::now(),
            entitlement_gate,
            license_path: None,
            auth_provider,
            audit_sink,
            policy_hook,
            overflow_scheduler: Arc::new(LocalOnlyOverflowScheduler),
            events,
            audit_capacity: DEFAULT_AUDIT_CAPACITY,
            store: Arc::new(RwLock::new(DaemonStore::default())),
            vault: None,
            vault_owns_audit_sink: false,
            net_guard,
            swarm_bridge: StdRwLock::new(swarm_bridge),
            phase456,
            phase7,
            dag_checkpoint_dir: None,
        }
    }

    /// Opens a file-backed SQLite WAL vault at `vault_path`, loads persisted enclave policies
    /// into [`NetPolicyGuard`], ensures `config.default_enclave` is persisted and registered,
    /// and returns a vault-backed [`LocalDaemonBackend`].
    pub async fn open_with_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
        vault_path: &Path,
    ) -> SahasraResult<Self> {
        let vault = VaultPersistence::open(vault_path).await?;
        let mut backend = Self::init_with_vault(config, socket_path.into(), vault).await?;
        if let Some(parent) = vault_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            backend = backend.with_dag_checkpoint_dir(parent.join("dag_checkpoints"));
        }
        Ok(backend)
    }

    /// Opens an in-memory SQLite vault, ensures `config.default_enclave` is persisted and
    /// registered, and returns a vault-backed [`LocalDaemonBackend`].
    pub async fn in_memory_with_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
    ) -> SahasraResult<Self> {
        let vault = VaultPersistence::open_in_memory().await?;
        Self::init_with_vault(config, socket_path.into(), vault).await
    }

    async fn init_with_vault(
        config: GlobalConfig,
        socket_path: String,
        vault: VaultPersistence,
    ) -> SahasraResult<Self> {
        let persisted = vault.list_enclaves().await?;
        let net_guard = Arc::new(NetPolicyGuard::with_enclaves(persisted)?);

        if vault.get_enclave(&config.default_enclave).await?.is_none() {
            let default_cfg = EnclaveConfig::default_for(&config.default_enclave);
            default_cfg.validate()?;
            vault.persist_enclave(&default_cfg).await?;
            net_guard.register_enclave(default_cfg).await?;
        }

        let persisted_tokens = vault.list_rbac_tokens().await?;
        let persisted_fleet_nodes = vault.list_fleet_nodes().await?;

        let backend = Self::new(config, socket_path)
            .with_net_guard(net_guard)
            .with_vault(vault);
        let _ = backend.phase7.rbac().hydrate_tokens(persisted_tokens)?;
        let _ = backend
            .phase7
            .fleet()
            .hydrate_nodes(persisted_fleet_nodes)?;
        Ok(backend)
    }

    fn build_swarm_bridge(&self, gate: EntitlementGate) -> SwarmRunnerBridge {
        SwarmRunnerBridge::new(
            gate,
            SwarmSchedulerConfig::default(),
            self.events.clone(),
            Arc::clone(&self.policy_hook),
            Arc::clone(&self.net_guard),
            Arc::clone(&self.auth_provider),
            Arc::clone(&self.audit_sink),
        )
    }

    fn refresh_swarm_bridge_gate(&self) {
        let bridge = self.build_swarm_bridge(self.phase7.license().current_gate());
        *self
            .swarm_bridge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = bridge;
    }

    fn rebuild_swarm_bridge(&mut self) {
        self.entitlement_gate = self.phase7.license().current_gate();
        let bridge = self.build_swarm_bridge(self.entitlement_gate.clone());
        *self
            .swarm_bridge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = bridge;
        let mut phase456 = Phase456Manager::new(
            self.events.clone(),
            Arc::clone(&self.policy_hook),
            Arc::clone(&self.net_guard),
            Arc::clone(&self.auth_provider),
            Arc::clone(&self.audit_sink),
        );
        if let Some(dir) = self.dag_checkpoint_dir.clone() {
            phase456 = phase456.with_dag_checkpoint_dir(dir);
        }
        self.phase456 = phase456;
    }

    /// Configures a durable directory for atomic `<run_id>.dag.json` workflow DAG checkpoints.
    pub fn with_dag_checkpoint_dir(mut self, dir: PathBuf) -> Self {
        self.dag_checkpoint_dir = Some(dir);
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the active [`EntitlementGate`].
    pub fn with_entitlement_gate(mut self, gate: EntitlementGate) -> Self {
        self.phase7.license().set_gate(gate.clone());
        self.entitlement_gate = gate;
        self.rebuild_swarm_bridge();
        self
    }

    /// Sets the reported license file path returned by `GET /v1/license`.
    pub fn with_license_path(mut self, license_path: Option<String>) -> Self {
        self.phase7.license().set_license_path(license_path.clone());
        self.license_path = license_path;
        self
    }

    /// Decodes and registers an additional trusted Ed25519 verifying key for offline license checks.
    pub fn with_license_key_b64(
        self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> SahasraResult<Self> {
        self.phase7
            .license()
            .register_key_b64(key_id, verifying_key_b64)?;
        Ok(self)
    }

    /// Decodes and registers an additional trusted Ed25519 verifying key at runtime.
    pub fn register_license_key_b64(
        &self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> SahasraResult<()> {
        self.phase7
            .license()
            .register_key_b64(key_id, verifying_key_b64)
    }

    /// Returns a reference to the unified Phase 4–7 [`Phase7EcosystemManager`].
    pub const fn phase7(&self) -> &Phase7EcosystemManager {
        &self.phase7
    }

    /// Explicitly permits or forbids live OS desktop mutations (`use_mock = false`).
    pub fn with_allow_live_desktop_mutations(self, allow: bool) -> Self {
        self.config
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .allow_live_desktop_mutations = allow;
        self.phase7.set_allow_live_desktop_mutations(allow);
        self
    }

    /// Explicitly enables or disables strict bearer-token RBAC (`require_rbac`).
    pub fn with_require_rbac(self, require: bool) -> Self {
        self.config
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .require_rbac = require;
        self.phase7.set_require_rbac(require);
        self
    }

    /// Overrides the [`AuthProvider`] extension hook.
    pub fn with_auth_provider(mut self, auth_provider: Arc<dyn AuthProvider>) -> Self {
        self.auth_provider = auth_provider;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`AuditSink`] extension hook.
    pub fn with_audit_sink(mut self, audit_sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = audit_sink;
        self.vault_owns_audit_sink = false;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`PolicyEnforcementHook`] extension hook.
    pub fn with_policy_hook(mut self, policy_hook: Arc<dyn PolicyEnforcementHook>) -> Self {
        self.policy_hook = policy_hook;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`OverflowScheduler`] extension hook.
    pub fn with_overflow_scheduler(
        mut self,
        overflow_scheduler: Arc<dyn OverflowScheduler>,
    ) -> Self {
        self.overflow_scheduler = overflow_scheduler;
        self
    }

    /// Overrides the bounded in-memory audit ring buffer capacity.
    pub fn with_audit_capacity(mut self, capacity: usize) -> Self {
        self.audit_capacity = capacity;
        self
    }

    /// Attaches a [`VaultPersistence`] store and wires its SQLite-backed [`AuditSink`].
    pub fn with_vault(mut self, vault: VaultPersistence) -> Self {
        self.audit_sink = vault.audit_sink();
        self.vault = Some(vault);
        self.vault_owns_audit_sink = true;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the active [`NetPolicyGuard`] registry.
    pub fn with_net_guard(mut self, net_guard: Arc<NetPolicyGuard>) -> Self {
        self.net_guard = net_guard;
        self.rebuild_swarm_bridge();
        self
    }

    /// Returns a reference to the attached [`VaultPersistence`] store, if configured.
    pub const fn vault(&self) -> Option<&VaultPersistence> {
        self.vault.as_ref()
    }

    /// Returns a reference to the active [`NetPolicyGuard`] enclave policy registry.
    pub const fn net_guard(&self) -> &Arc<NetPolicyGuard> {
        &self.net_guard
    }

    /// Validates and registers `enclave` in [`NetPolicyGuard`] and persists it to [`VaultPersistence`]
    /// when vault persistence is enabled.
    pub async fn register_enclave(&self, enclave: EnclaveConfig) -> SahasraResult<()> {
        self.net_guard.register_enclave(enclave.clone()).await?;
        if let Some(vault) = &self.vault {
            vault.persist_enclave(&enclave).await?;
        }
        Ok(())
    }

    /// Returns a clone of the broadcast sender for daemon events.
    pub fn event_sender(&self) -> broadcast::Sender<DaemonEvent> {
        self.events.clone()
    }

    /// Gracefully closes all non-closed Hands and shuts down active Phase 4–6 services
    /// (including enclave loopback proxies). Returns the number of Hands closed.
    pub async fn shutdown(&self) -> usize {
        let now = Utc::now();
        let closed_entries: Vec<(HandState, HandSummary)> = {
            let mut store = self.store.write().await;
            let mut drained = Vec::new();
            let all_hands = std::mem::take(&mut store.hands);
            for (_, mut record) in all_hands {
                let previous_state = record.summary.state;
                if previous_state.is_terminal() {
                    continue;
                }
                record.summary.state = HandState::Closed;
                record.summary.rss_mb = 0;
                record.summary.pid = None;
                record.summary.updated_at = now;
                record.agent_queue_frozen = false;
                record.takeover_token = None;
                record.hibernated_checkpoint = None;
                drained.push((previous_state, record.summary));
            }
            drained
        };

        let closed_hands = closed_entries.len();
        for (previous_state, summary) in closed_entries {
            self.emit_event(DaemonEvent::HandStateChanged {
                hand_id: summary.hand_id.clone(),
                from: previous_state,
                to: HandState::Closed,
                interaction_mode: summary.interaction_mode,
                url: summary.url.clone(),
                rss_mb: 0,
                reason: Some("daemon shutting down".to_owned()),
                timestamp: summary.updated_at,
            });
            if let Some(vault) = &self.vault
                && let Err(err) = vault.persist_hand(&summary).await
            {
                tracing::warn!(
                    hand_id = %summary.hand_id,
                    error = %err,
                    "failed to persist closed hand during shutdown"
                );
            }
        }

        self.phase456.shutdown_all().await;
        closed_hands
    }

    async fn resolve_request_auth(&self) -> SahasraResult<RequestAuthContext> {
        if let Some(ctx) = current_request_auth() {
            return Ok(ctx);
        }
        let auth = self.auth_provider.authenticate(None).await?;
        Ok(RequestAuthContext::local_unscoped(
            auth,
            CallerSource::HumanLocal,
        ))
    }

    async fn check_enclave_access(
        &self,
        req_auth: &RequestAuthContext,
        enclave: &str,
        action: Option<&PolicyAction>,
    ) -> SahasraResult<EnclaveConfig> {
        req_auth.require_enclave(enclave)?;
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        if let Some(act) = action {
            enforce_policy_or_deny(
                &*self.policy_hook,
                &req_auth.auth,
                req_auth.caller_source,
                &enclave_cfg,
                act,
            )
            .await?;
        } else if !self
            .policy_hook
            .is_enclave_visible(req_auth.caller_source, &enclave_cfg)
        {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{enclave}` is not accessible to caller source `{:?}`",
                req_auth.caller_source
            )));
        }
        Ok(enclave_cfg)
    }

    async fn record_audit(&self, record: AuditRecord) -> SahasraResult<()> {
        if self.audit_capacity > 0 {
            let mut store = self.store.write().await;
            let seq = store.next_audit_seq;
            let prev_hash = if seq == 0 {
                GENESIS_PREV_HASH.to_owned()
            } else {
                store.last_audit_hash.clone()
            };
            let signed = sign_audit_entry(seq, &prev_hash, &record);
            store.next_audit_seq = seq.saturating_add(1);
            store.last_audit_hash.clone_from(&signed.entry_hash);
            while store.audit_chain.len() >= self.audit_capacity {
                store.audit_chain.pop_front();
            }
            store.audit_chain.push_back(signed);
        }

        self.audit_sink.record(&record).await?;
        let _ = self.events.send(DaemonEvent::AuditLogged { record });
        Ok(())
    }

    fn emit_event(&self, event: DaemonEvent) {
        let _ = self.events.send(event);
    }

    async fn enforce_network_url(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
        actor: &str,
    ) -> SahasraResult<()> {
        match self.net_guard.check_url(enclave, url, hand_id, actor).await {
            Ok((_, net_audit)) => {
                self.record_audit(net_audit).await?;
                Ok(())
            }
            Err((blocked, net_audit)) => {
                self.record_audit(net_audit).await?;
                Err(blocked)
            }
        }
    }

    async fn persist_hand_and_checkpoint(
        &self,
        summary: &HandSummary,
        effective_url: &str,
        metadata: serde_json::Value,
    ) -> SahasraResult<()> {
        if let Some(vault) = &self.vault {
            vault.persist_hand(summary).await?;
            vault
                .save_hand_checkpoint(&summary.hand_id, &summary.enclave, effective_url, metadata)
                .await?;
        }
        Ok(())
    }

    async fn persist_storage_checkpoint(
        &self,
        summary: &HandSummary,
        storage: &StorageSnapshot,
        metadata: serde_json::Value,
    ) -> SahasraResult<()> {
        if let Some(vault) = &self.vault {
            vault.persist_hand(summary).await?;
            let cookies_json = serde_json::to_value(&storage.cookies).map_err(|err| {
                SahasraError::Internal(format!("failed to serialize checkpoint cookies: {err}"))
            })?;
            let local_storage_json =
                serde_json::to_value(&storage.local_storage).map_err(|err| {
                    SahasraError::Internal(format!(
                        "failed to serialize checkpoint localStorage: {err}"
                    ))
                })?;
            let checkpoint = SessionCheckpoint::new(
                summary.hand_id.clone(),
                &summary.enclave,
                &storage.url,
                cookies_json,
                local_storage_json,
                metadata,
            );
            vault.store().save_checkpoint(&checkpoint).await?;
        }
        Ok(())
    }

    fn current_config_snapshot(&self) -> GlobalConfig {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn check_capacity_limits(
        &self,
        active_hands: usize,
        used_mb: u64,
        requested_mb: u64,
        enforce_ram: bool,
    ) -> SahasraResult<()> {
        let cfg = self.current_config_snapshot();
        let gate = self.phase7.license().current_gate();
        if active_hands >= cfg.max_concurrent_hands {
            if matches!(
                cfg.overflow_mode,
                OverflowMode::CloudOnPressure | OverflowMode::CloudOnly
            ) {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: cfg.max_ram_mb,
            });
        }
        if enforce_ram && used_mb.saturating_add(requested_mb) > cfg.max_ram_mb {
            if cfg.overflow_mode == OverflowMode::CloudOnPressure {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: cfg.max_ram_mb,
            });
        }
        Ok(())
    }

    fn check_ram_pressure_warning(
        &self,
        store: &DaemonStore,
        timestamp: DateTime<Utc>,
    ) -> Option<DaemonEvent> {
        let limit_mb = self.current_config_snapshot().max_ram_mb;
        if limit_mb == 0 {
            return None;
        }
        let used_mb = store.total_rss_mb();
        if used_mb.saturating_mul(100) < limit_mb.saturating_mul(RAM_PRESSURE_SOFT_PCT) {
            return None;
        }
        let watermark =
            if used_mb.saturating_mul(100) >= limit_mb.saturating_mul(RAM_PRESSURE_HARD_PCT) {
                "hard"
            } else {
                "soft"
            };
        Some(DaemonEvent::RamPressureWarning {
            used_mb,
            limit_mb,
            active_hands: store.active_hands_count(),
            watermark: watermark.to_owned(),
            affected_hands: store
                .hands
                .values()
                .filter(|hand| hand.summary.state.is_live())
                .map(|hand| hand.summary.hand_id.clone())
                .collect(),
            timestamp,
        })
    }

    async fn enforce_action_policies(
        &self,
        req_auth: &RequestAuthContext,
        enclave_cfg: &EnclaveConfig,
        current_url: Option<String>,
        actions: &[ActKind],
    ) -> SahasraResult<()> {
        let mut active_url = current_url;
        for action in actions {
            let policy_action = policy_for_action(action, &mut active_url);
            enforce_policy_or_deny(
                &*self.policy_hook,
                &req_auth.auth,
                req_auth.caller_source,
                enclave_cfg,
                &policy_action,
            )
            .await?;
        }
        Ok(())
    }

    async fn create_hand_inner(&self, req: CreateHandRequest) -> SahasraResult<HandSummary> {
        let validated = validate_create_hand_request(req)?;
        let gate = self.phase7.license().current_gate();
        gate.require(CommercialFeature::CoreRuntime)?;
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &validated.enclave,
                Some(&PolicyAction::CreateHand),
            )
            .await?;

        if let Some(ref url) = validated.url {
            enforce_policy_or_deny(
                &*self.policy_hook,
                auth,
                req_auth.caller_source,
                &enclave_cfg,
                &PolicyAction::Navigate { url: url.clone() },
            )
            .await?;
            self.enforce_network_url(&validated.enclave, url, None, &auth.principal)
                .await?;
        }

        let estimated_ram_mb = estimated_ram_mb_for(validated.engine_mode);
        let (active_hands, current_ram_mb) = {
            let store = self.store.read().await;
            (store.active_hands_count(), store.total_rss_mb())
        };
        self.check_capacity_limits(active_hands, current_ram_mb, estimated_ram_mb, false)?;

        let cfg = self.current_config_snapshot();
        let target = self
            .overflow_scheduler
            .schedule(
                &gate,
                &PlacementRequest {
                    enclave: validated.enclave.clone(),
                    estimated_ram_mb,
                    current_ram_mb,
                    max_ram_mb: cfg.max_ram_mb,
                    mode: cfg.overflow_mode,
                },
            )
            .await?;

        let (summary, ram_warning) = self
            .insert_new_hand(&req_auth, validated, estimated_ram_mb, target)
            .await?;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: summary.hand_id.clone(),
            from: HandState::Starting,
            to: summary.state,
            interaction_mode: summary.interaction_mode,
            url: summary.url.clone(),
            rss_mb: summary.rss_mb,
            reason: Some("hand created".to_owned()),
            timestamp: summary.created_at,
        });
        if let Some(warning) = ram_warning {
            self.emit_event(warning);
        }

        let effective_url = summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned());
        self.persist_hand_and_checkpoint(
            &summary,
            &effective_url,
            serde_json::json!({
                "event": "create",
                "state": summary.state,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &summary.enclave,
            Some(summary.hand_id.clone()),
            &auth.principal,
            "hand.create",
            "ok",
            serde_json::json!({
                "name": summary.name,
                "engine_mode": summary.engine_mode,
                "interaction_mode": summary.interaction_mode,
                "url": summary.url,
            }),
        ))
        .await?;

        tracing::debug!(hand_id = %summary.hand_id, enclave = %summary.enclave, "created hand");
        Ok(summary)
    }

    async fn insert_new_hand(
        &self,
        req_auth: &RequestAuthContext,
        validated: ValidatedCreateHand,
        estimated_ram_mb: u64,
        target: OverflowTarget,
    ) -> SahasraResult<(HandSummary, Option<DaemonEvent>)> {
        let mut store = self.store.write().await;
        if let Some(existing) = store.hands.values().find(|rec| {
            rec.summary.state != HandState::Closed && rec.summary.name == validated.name
        }) {
            let same_visible_enclave = existing.summary.enclave == validated.enclave
                && req_auth.allows_enclave(&existing.summary.enclave);
            if same_visible_enclave {
                return Err(SahasraError::InvalidConfig(format!(
                    "hand name `{}` is already in use by active hand `{}`; choose a unique name or close `{}` first",
                    validated.name, existing.summary.hand_id, existing.summary.hand_id
                )));
            }
            return Err(SahasraError::InvalidConfig(format!(
                "hand name `{}` is already in use; choose a unique name",
                validated.name
            )));
        }
        self.check_capacity_limits(
            store.active_hands_count(),
            store.total_rss_mb(),
            estimated_ram_mb,
            target == OverflowTarget::Local,
        )?;

        store.next_hand_seq = store.next_hand_seq.saturating_add(1);
        let seq = store.next_hand_seq;
        let hand_id = HandId::new(format!("h{seq}"));
        let takeover_token = if validated.interaction_mode == InteractionMode::Takeover {
            store.next_takeover_seq = store.next_takeover_seq.saturating_add(1);
            Some(format!("tk_{}", store.next_takeover_seq))
        } else {
            None
        };
        let pid = std::process::id().saturating_add(u32::try_from(seq).unwrap_or(0));

        let record = HandRecord::new(NewHandParams {
            hand_id: hand_id.clone(),
            name: validated.name,
            enclave: validated.enclave,
            url: validated.url,
            engine_mode: validated.engine_mode,
            engine: validated.engine,
            interaction_mode: validated.interaction_mode,
            takeover_token,
            pid,
        });
        let summary = record.summary.clone();
        store.hands.insert(hand_id, record);
        let warning = self.check_ram_pressure_warning(&store, summary.created_at);
        Ok((summary, warning))
    }

    /// Appends a deterministic [`RecordedHttpExchange`] to an active simulated recording session
    /// on `hand_id`, applying the session's host, static-asset, and `max_entries` filters.
    pub async fn push_recorded_exchange(
        &self,
        hand_id: &HandId,
        exchange: RecordedHttpExchange,
    ) -> SahasraResult<bool> {
        let mut store = self.store.write().await;
        let canonical_id = resolve_hand_id_in_store(&store, hand_id)?;
        let Some(recording) = store.recordings.get_mut(&canonical_id) else {
            return Err(SahasraError::InvalidConfig(format!(
                "hand `{canonical_id}` is not currently recording"
            )));
        };
        Ok(recording.push_exchange(exchange))
    }

    /// Appends a deterministic simulated [`ConsoleEntry`] to `hand_id` for testing or diagnostics.
    pub async fn push_simulated_console_entry(
        &self,
        hand_id: &HandId,
        entry: ConsoleEntry,
    ) -> SahasraResult<()> {
        let mut store = self.store.write().await;
        let canonical_id = resolve_hand_id_in_store(&store, hand_id)?;
        let hand = store
            .hands
            .get_mut(&canonical_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        hand.push_console_entry(entry);
        Ok(())
    }

    /// Appends a deterministic simulated [`NetworkEntry`] to `hand_id` for testing or diagnostics.
    pub async fn push_simulated_network_entry(
        &self,
        hand_id: &HandId,
        entry: NetworkEntry,
    ) -> SahasraResult<()> {
        let mut store = self.store.write().await;
        let canonical_id = resolve_hand_id_in_store(&store, hand_id)?;
        let hand = store
            .hands
            .get_mut(&canonical_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        hand.push_network_entry(entry);
        Ok(())
    }

    async fn record_blocked_simulated_network(
        &self,
        hand_id: &HandId,
        url: &str,
        err_text: String,
    ) {
        let mut store = self.store.write().await;
        if let Some(hand) = store.hands.get_mut(hand_id) {
            let request_id = hand.allocate_network_request_id();
            hand.push_network_entry(NetworkEntry {
                request_id,
                method: "GET".to_owned(),
                url: url.to_owned(),
                status: None,
                mime_type: None,
                resource_type: Some("Document".to_owned()),
                duration_ms: Some(1),
                failed: true,
                error_text: Some(err_text),
                timestamp_ms: current_timestamp_ms(),
            });
        }
    }

    async fn console_logs_inner(
        &self,
        hand_id: HandId,
        query: ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            require_inspectable_state(hand.summary.state)?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;

        let mut store = self.store.write().await;
        let hand = store
            .hands
            .get_mut(&canonical_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        require_inspectable_state(hand.summary.state)?;

        let total_captured = hand.console_logs.len();
        let wanted_level = query
            .level
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_console_level);
        let mut entries: Vec<ConsoleEntry> = hand
            .console_logs
            .iter()
            .filter(|entry| {
                wanted_level.as_deref().is_none_or(|expected| {
                    normalize_console_level(&entry.level).as_str() == expected
                })
            })
            .cloned()
            .collect();
        if let Some(limit) = query.limit
            && entries.len() > limit
        {
            let drop_count = entries.len() - limit;
            entries.drain(..drop_count);
        }
        if query.clear {
            hand.console_logs.clear();
        }
        drop(store);

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave,
            actor = %auth.principal,
            returned = entries.len(),
            total_captured,
            clear = query.clear,
            "read simulated hand console logs"
        );
        Ok(ConsoleLogResponse {
            hand_id: canonical_id,
            entries,
            total_captured,
        })
    }

    async fn network_logs_inner(
        &self,
        hand_id: HandId,
        query: NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            require_inspectable_state(hand.summary.state)?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;

        let mut store = self.store.write().await;
        let hand = store
            .hands
            .get_mut(&canonical_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        require_inspectable_state(hand.summary.state)?;

        let total_captured = hand.network_logs.len();
        let url_needle = query.url_contains.as_deref().filter(|s| !s.is_empty());
        let mut entries: Vec<NetworkEntry> = hand
            .network_logs
            .iter()
            .filter(|entry| {
                if query.failed_only && !entry.failed {
                    return false;
                }
                if let Some(min_status) = query.status_min
                    && entry.status.is_none_or(|status| status < min_status)
                {
                    return false;
                }
                if let Some(needle) = url_needle
                    && !entry.url.contains(needle)
                {
                    return false;
                }
                true
            })
            .cloned()
            .collect();
        if let Some(limit) = query.limit
            && entries.len() > limit
        {
            let drop_count = entries.len() - limit;
            entries.drain(..drop_count);
        }
        if query.clear {
            hand.network_logs.clear();
        }
        drop(store);

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave,
            actor = %auth.principal,
            returned = entries.len(),
            total_captured,
            clear = query.clear,
            "read simulated hand network logs"
        );
        Ok(NetworkLogResponse {
            hand_id: canonical_id,
            entries,
            total_captured,
        })
    }

    async fn capture_screenshot_inner(
        &self,
        hand_id: HandId,
        req: ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let normalized = normalize_simulated_screenshot_request(req)?;
        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            require_inspectable_state(hand.summary.state)?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let (format, mime_type, data_b64) = match normalized.format.as_str() {
            "jpeg" => ("jpeg", "image/jpeg", SIMULATED_JPEG_1X1_BASE64),
            "webp" => ("webp", "image/webp", SIMULATED_WEBP_1X1_BASE64),
            _ => ("png", "image/png", SIMULATED_PNG_1X1_BASE64),
        };
        let byte_len = base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .map_or(0, |bytes| bytes.len());

        let response = ScreenshotResponse {
            hand_id: canonical_id.clone(),
            format: format.to_owned(),
            mime_type: mime_type.to_owned(),
            width: 1,
            height: 1,
            byte_len,
            data_b64: data_b64.to_owned(),
        };

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.screenshot",
            "ok",
            serde_json::json!({
                "format": response.format,
                "mime_type": response.mime_type,
                "width": response.width,
                "height": response.height,
                "byte_len": response.byte_len,
                "full_page": normalized.full_page,
                "selector": normalized.selector,
            }),
        ))
        .await?;

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            format = %response.format,
            byte_len = response.byte_len,
            "captured simulated hand screenshot"
        );
        Ok(response)
    }

    async fn capture_pdf_inner(
        &self,
        hand_id: HandId,
        req: PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let normalized = validate_pdf_export_request(req)?;
        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            require_inspectable_state(hand.summary.state)?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let data_b64 = base64::engine::general_purpose::STANDARD.encode(SIMULATED_PDF_BYTES);
        let response = PdfExportResponse {
            hand_id: canonical_id.clone(),
            mime_type: "application/pdf".to_owned(),
            byte_len: SIMULATED_PDF_BYTES.len(),
            data_b64,
        };

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.pdf",
            "ok",
            serde_json::json!({
                "mime_type": response.mime_type,
                "byte_len": response.byte_len,
                "landscape": normalized.landscape,
                "print_background": normalized.print_background,
                "scale": normalized.scale,
                "page_ranges": normalized.page_ranges,
                "prefer_css_page_size": normalized.prefer_css_page_size,
            }),
        ))
        .await?;

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            byte_len = response.byte_len,
            "captured simulated hand pdf"
        );
        Ok(response)
    }

    async fn enforce_navigate_url_policy(
        &self,
        req_auth: &RequestAuthContext,
        enclave_name: &str,
        canonical_id: &HandId,
        url: &str,
    ) -> SahasraResult<()> {
        let _ = self
            .check_enclave_access(
                req_auth,
                enclave_name,
                Some(&PolicyAction::Navigate {
                    url: url.to_owned(),
                }),
            )
            .await?;
        if let Err(err) = self
            .enforce_network_url(
                enclave_name,
                url,
                Some(canonical_id.clone()),
                &req_auth.auth.principal,
            )
            .await
        {
            self.record_blocked_simulated_network(canonical_id, url, err.to_string())
                .await;
            return Err(err);
        }
        Ok(())
    }

    async fn navigate_inner(
        &self,
        hand_id: HandId,
        req: NavigateRequest,
    ) -> SahasraResult<NavigateResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let goto_url = resolve_goto_url(&req)?;
        let (canonical_id, enclave_name, current_url) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = require_running_hand(&store, &canonical_id)?;
            (
                canonical_id,
                hand.summary.enclave.clone(),
                hand.summary.url.clone(),
            )
        };

        if let Some(ref url) = goto_url {
            self.enforce_navigate_url_policy(&req_auth, &enclave_name, &canonical_id, url)
                .await?;
        } else {
            let _ = self
                .check_enclave_access(
                    &req_auth,
                    &enclave_name,
                    Some(&PolicyAction::ExecuteAction {
                        action_name: format!("navigate:{}", req.action.as_str()),
                        url: current_url,
                    }),
                )
                .await?;
        }

        let (summary, url, title) = {
            let mut store = self.store.write().await;
            let hand = require_running_hand_mut(&mut store, &canonical_id)?;
            let (url, title) = hand.apply_navigation(req.action, goto_url);
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            hand.summary.updated_at = Utc::now();
            hand.push_snapshot_revision(url.clone(), title.clone());
            let summary = hand.summary.clone();
            if let Some(recording) = store.recordings.get_mut(&canonical_id) {
                let _ = recording.push_exchange(RecordedHttpExchange {
                    seq: 0,
                    method: "GET".to_owned(),
                    url: url.clone(),
                    request_headers: BTreeMap::new(),
                    request_body: None,
                    status: Some(200),
                    response_headers: BTreeMap::new(),
                    response_body: None,
                    content_type: Some("text/html".to_owned()),
                    resource_type: Some("Document".to_owned()),
                    duration_ms: Some(1),
                    captured_at: Utc::now(),
                });
            }
            (summary, url, title)
        };
        let snapshot_rev = summary.snapshot_rev;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: canonical_id.clone(),
            from: HandState::Running,
            to: HandState::Running,
            interaction_mode: summary.interaction_mode,
            url: Some(url.clone()),
            rss_mb: summary.rss_mb,
            reason: Some(format!("navigate:{}", req.action.as_str())),
            timestamp: summary.updated_at,
        });

        self.persist_hand_and_checkpoint(
            &summary,
            &url,
            serde_json::json!({
                "event": "navigate",
                "action": req.action,
                "state": summary.state,
                "snapshot_rev": snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.navigate",
            "ok",
            serde_json::json!({
                "action": req.action,
                "url": url,
                "title": title,
                "snapshot_rev": snapshot_rev,
            }),
        ))
        .await?;

        Ok(NavigateResponse {
            hand_id: canonical_id,
            url,
            title,
            snapshot_rev,
        })
    }

    async fn act_inner(&self, hand_id: HandId, req: ActRequest) -> SahasraResult<ActResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave_name, current_url) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = require_running_hand(&store, &canonical_id)?;
            (
                canonical_id,
                hand.summary.enclave.clone(),
                hand.summary.url.clone(),
            )
        };
        req_auth.require_enclave(&enclave_name)?;

        if req.actions.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "act request must contain at least one action".to_owned(),
            ));
        }
        validate_act_actions(&req.actions)?;

        let enclave_cfg = self.net_guard.resolve_enclave(&enclave_name).await;
        self.enforce_action_policies(&req_auth, &enclave_cfg, current_url, &req.actions)
            .await?;

        for action in &req.actions {
            if let ActKind::Navigate { url } = action {
                let trimmed = url.trim();
                if let Err(err) = self
                    .enforce_network_url(
                        &enclave_name,
                        trimmed,
                        Some(canonical_id.clone()),
                        &auth.principal,
                    )
                    .await
                {
                    self.record_blocked_simulated_network(&canonical_id, trimmed, err.to_string())
                        .await;
                    return Err(err);
                }
            }
        }

        let (applied, eval_results) = self
            .execute_simulated_act_batch(&canonical_id, &auth.principal, &req.actions)
            .await?;

        let (summary, url) = {
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            hand.summary.updated_at = Utc::now();
            let url = hand.effective_url();
            let title = hand.effective_title();
            hand.push_snapshot_revision(url.clone(), title);
            (hand.summary.clone(), url)
        };
        let snapshot_rev = summary.snapshot_rev;

        self.persist_hand_and_checkpoint(
            &summary,
            &url,
            serde_json::json!({
                "event": "act",
                "applied": applied,
                "state": summary.state,
                "snapshot_rev": snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.act",
            "ok",
            serde_json::json!({
                "applied": applied,
                "url": url,
                "snapshot_rev": snapshot_rev,
            }),
        ))
        .await?;

        Ok(ActResponse {
            hand_id: canonical_id,
            applied,
            url,
            snapshot_rev,
            eval_results,
        })
    }

    async fn execute_simulated_act_batch(
        &self,
        hand_id: &HandId,
        principal: &str,
        actions: &[ActKind],
    ) -> SahasraResult<(usize, Vec<serde_json::Value>)> {
        let mut applied = 0usize;
        let mut eval_results = Vec::new();
        for action in actions {
            if let ActKind::WaitMs { ms } = action
                && *ms > 0
            {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
            }
            let maybe_cursor = {
                let mut store = self.store.write().await;
                let hand = require_running_hand_mut(&mut store, hand_id)?;
                let cursor = hand.apply_single_action(action, principal)?;
                if matches!(action, ActKind::Navigate { .. }) {
                    let nav_url = hand.effective_url();
                    if let Some(recording) = store.recordings.get_mut(hand_id) {
                        let _ = recording.push_exchange(RecordedHttpExchange {
                            seq: 0,
                            method: "GET".to_owned(),
                            url: nav_url,
                            request_headers: BTreeMap::new(),
                            request_body: None,
                            status: Some(200),
                            response_headers: BTreeMap::new(),
                            response_body: None,
                            content_type: Some("text/html".to_owned()),
                            resource_type: Some("Document".to_owned()),
                            duration_ms: Some(1),
                            captured_at: Utc::now(),
                        });
                    }
                }
                cursor
            };
            if let ActKind::Eval { expression } = action {
                eval_results.push(serde_json::json!({
                    "simulated": true,
                    "expression": expression,
                }));
            }
            if let Some(event) = maybe_cursor {
                self.emit_event(event);
            }
            applied += 1;
        }
        Ok((applied, eval_results))
    }

    async fn apply_takeover_transition(
        &self,
        hand_id: &HandId,
    ) -> SahasraResult<(HandState, String, HandSummary, String)> {
        let mut store = self.store.write().await;
        let next_seq = store.next_takeover_seq.saturating_add(1);
        let token = format!("tk_{next_seq}");
        let result = {
            let hand = store
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let previous_state = hand.summary.state;
            let next_state = previous_state.transition_to(HandState::Paused)?;

            if hand.summary.interaction_mode != InteractionMode::Takeover {
                hand.previous_interaction_mode = hand.summary.interaction_mode;
            }
            hand.summary.state = next_state;
            hand.summary.interaction_mode = InteractionMode::Takeover;
            hand.agent_queue_frozen = true;
            hand.takeover_token = Some(token.clone());
            hand.summary.updated_at = Utc::now();

            (
                previous_state,
                token,
                hand.summary.clone(),
                hand.effective_url(),
            )
        };
        store.next_takeover_seq = next_seq;
        Ok(result)
    }

    async fn takeover_inner(
        &self,
        hand_id: HandId,
        req: TakeoverRequest,
    ) -> SahasraResult<TakeoverResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let hand_id = canonical_id;

        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, Some(&PolicyAction::Takeover))
            .await?;

        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("human takeover requested")
            .to_owned();

        let (previous_state, takeover_token, summary, effective_url) =
            self.apply_takeover_transition(&hand_id).await?;
        let url = summary.url.clone();

        self.emit_event(DaemonEvent::TakeoverRequested {
            hand_id: hand_id.clone(),
            requested_by: auth.principal.clone(),
            reason: reason.clone(),
            url: url.clone(),
            timestamp: summary.updated_at,
        });
        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Paused,
            interaction_mode: InteractionMode::Takeover,
            url: url.clone(),
            rss_mb: summary.rss_mb,
            reason: Some(reason.clone()),
            timestamp: summary.updated_at,
        });

        self.persist_hand_and_checkpoint(
            &summary,
            &effective_url,
            serde_json::json!({
                "event": "takeover",
                "state": summary.state,
                "reason": reason,
                "takeover_token": takeover_token,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.takeover",
            "ok",
            serde_json::json!({
                "takeover_token": takeover_token,
                "reason": reason,
                "zero_restart": true,
            }),
        ))
        .await?;

        Ok(TakeoverResponse {
            hand_id,
            state: HandState::Paused,
            interaction_mode: InteractionMode::Takeover,
            takeover_token,
            agent_queue_frozen: true,
            zero_restart: true,
            reason,
            url,
        })
    }

    async fn apply_wake_from_hibernation(
        &self,
        hand_id: &HandId,
        req: &ResumeRequest,
        vault_checkpoint: Option<&SessionCheckpoint>,
    ) -> SahasraResult<(HandSummary, StorageSnapshot, usize, usize)> {
        let mut store = self.store.write().await;
        let (current_state, engine_mode) = {
            let hand = store
                .hands
                .get(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (hand.summary.state, hand.summary.engine_mode)
        };
        let starting = current_state.transition_to(HandState::Starting)?;
        let running = starting.transition_to(HandState::Running)?;
        let estimated_ram_mb = estimated_ram_mb_for(engine_mode);
        self.check_capacity_limits(
            store.active_hands_count(),
            store.total_rss_mb(),
            estimated_ram_mb,
            true,
        )?;

        store.next_hand_seq = store.next_hand_seq.saturating_add(1);
        let next_pid =
            std::process::id().saturating_add(u32::try_from(store.next_hand_seq).unwrap_or(1));

        let hand = store
            .hands
            .get_mut(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        let fallback_url = hand.effective_url();
        let restored = vault_checkpoint
            .map(decode_checkpoint_storage)
            .or_else(|| hand.hibernated_checkpoint.take())
            .unwrap_or_else(|| StorageSnapshot {
                url: fallback_url,
                cookies: hand.cookies.clone(),
                local_storage: hand.local_storage.clone(),
            });

        let cookies_restored = restored.cookies.len();
        let local_storage_restored = restored.local_storage.len();
        hand.cookies.clone_from(&restored.cookies);
        hand.local_storage.clone_from(&restored.local_storage);
        hand.hibernated_checkpoint = None;

        if !restored.url.is_empty() && restored.url != "about:blank" {
            let title = derive_page_title(&restored.url, &hand.summary.name);
            hand.summary.url = Some(restored.url.clone());
            hand.summary.title = Some(title.clone());
            hand.refresh_page_nodes(&restored.url, &title);
        }

        let restored_mode = match hand.previous_interaction_mode {
            InteractionMode::Takeover => InteractionMode::Headless,
            other => other,
        };
        hand.summary.state = running;
        hand.summary.interaction_mode = restored_mode;
        hand.summary.pid = Some(next_pid);
        hand.summary.rss_mb = estimated_ram_mb;
        hand.agent_queue_frozen = false;
        hand.takeover_token = None;
        hand.human_note.clone_from(&req.human_note);
        hand.summary.updated_at = Utc::now();

        if req.snapshot {
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            let status_note = req
                .human_note
                .as_deref()
                .map_or_else(|| "woken".to_owned(), |note| format!("resumed:{note}"));
            hand.upsert_status_node(status_note);
            let eff_url = hand.effective_url();
            let eff_title = hand.effective_title();
            hand.push_snapshot_revision(eff_url, eff_title);
        }

        let storage_after = StorageSnapshot {
            url: hand.effective_url(),
            cookies: hand.cookies.clone(),
            local_storage: hand.local_storage.clone(),
        };
        Ok((
            hand.summary.clone(),
            storage_after,
            cookies_restored,
            local_storage_restored,
        ))
    }

    async fn resume_hibernated_hand(
        &self,
        hand_id: HandId,
        req: ResumeRequest,
        auth: &AuthContext,
    ) -> SahasraResult<ResumeResponse> {
        let vault_checkpoint = if let Some(vault) = &self.vault {
            vault.load_hand_checkpoint(&hand_id).await?
        } else {
            None
        };

        let (summary, storage_after, cookies_restored, local_storage_restored) = self
            .apply_wake_from_hibernation(&hand_id, &req, vault_checkpoint.as_ref())
            .await?;

        let enclave_name = summary.enclave.clone();
        let interaction_mode = summary.interaction_mode;
        let url = summary.url.clone();
        let snapshot_rev = summary.snapshot_rev;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: HandState::Hibernated,
            to: HandState::Running,
            interaction_mode,
            url: url.clone(),
            rss_mb: summary.rss_mb,
            reason: req
                .human_note
                .clone()
                .or_else(|| Some("woken from hibernation".to_owned())),
            timestamp: summary.updated_at,
        });

        self.persist_storage_checkpoint(
            &summary,
            &storage_after,
            serde_json::json!({
                "event": "resume",
                "previous_state": HandState::Hibernated,
                "state": summary.state,
                "restored_from_checkpoint": true,
                "cookies_restored": cookies_restored,
                "local_storage_restored": local_storage_restored,
                "human_note": req.human_note,
                "snapshot_rev": snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.resume",
            "ok",
            serde_json::json!({
                "previous_state": HandState::Hibernated,
                "interaction_mode": interaction_mode,
                "snapshot_rev": snapshot_rev,
                "restored_from_checkpoint": true,
                "cookies_restored": cookies_restored,
                "local_storage_restored": local_storage_restored,
                "human_note": req.human_note,
            }),
        ))
        .await?;

        Ok(ResumeResponse {
            hand_id,
            engine: Some(summary.engine),
            previous_state: HandState::Hibernated,
            state: HandState::Running,
            interaction_mode,
            url,
            snapshot_rev,
            human_note: req.human_note,
            agent_queue_frozen: false,
            restored_from_checkpoint: true,
            cookies_restored,
            local_storage_restored,
        })
    }

    async fn apply_paused_resume_in_store(
        &self,
        hand_id: &HandId,
        req: &ResumeRequest,
    ) -> SahasraResult<(HandState, HandSummary, String)> {
        let mut store = self.store.write().await;
        let hand = store
            .hands
            .get_mut(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;

        let previous_state = hand.summary.state;
        let next_state = previous_state.transition_to(HandState::Running)?;
        let restored_mode = match hand.previous_interaction_mode {
            InteractionMode::Takeover => InteractionMode::Headless,
            other => other,
        };

        hand.summary.state = next_state;
        hand.summary.interaction_mode = restored_mode;
        hand.agent_queue_frozen = false;
        hand.takeover_token = None;
        hand.human_note.clone_from(&req.human_note);
        hand.summary.updated_at = Utc::now();

        if req.snapshot {
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            let status_note = req
                .human_note
                .as_deref()
                .map_or_else(|| "resumed".to_owned(), |note| format!("resumed:{note}"));
            hand.upsert_status_node(status_note);
            let eff_url = hand.effective_url();
            let eff_title = hand.effective_title();
            hand.push_snapshot_revision(eff_url, eff_title);
        }

        Ok((previous_state, hand.summary.clone(), hand.effective_url()))
    }

    async fn resume_inner(
        &self,
        hand_id: HandId,
        req: ResumeRequest,
    ) -> SahasraResult<ResumeResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, current_state, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (
                canonical_id,
                hand.summary.state,
                hand.summary.enclave.clone(),
            )
        };
        let hand_id = canonical_id;
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        if current_state == HandState::Hibernated {
            return self.resume_hibernated_hand(hand_id, req, auth).await;
        }

        let (previous_state, summary, effective_url) =
            self.apply_paused_resume_in_store(&hand_id, &req).await?;
        let enclave_name = summary.enclave.clone();
        let interaction_mode = summary.interaction_mode;
        let url = summary.url.clone();
        let snapshot_rev = summary.snapshot_rev;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Running,
            interaction_mode,
            url: url.clone(),
            rss_mb: summary.rss_mb,
            reason: req.human_note.clone(),
            timestamp: summary.updated_at,
        });

        self.persist_hand_and_checkpoint(
            &summary,
            &effective_url,
            serde_json::json!({
                "event": "resume",
                "previous_state": previous_state,
                "state": summary.state,
                "human_note": req.human_note,
                "snapshot_rev": snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.resume",
            "ok",
            serde_json::json!({
                "previous_state": previous_state,
                "interaction_mode": interaction_mode,
                "snapshot_rev": snapshot_rev,
                "human_note": req.human_note,
            }),
        ))
        .await?;

        Ok(ResumeResponse {
            hand_id,
            engine: Some(summary.engine),
            previous_state,
            state: HandState::Running,
            interaction_mode,
            url,
            snapshot_rev,
            human_note: req.human_note,
            agent_queue_frozen: false,
            restored_from_checkpoint: false,
            cookies_restored: 0,
            local_storage_restored: 0,
        })
    }

    async fn hibernate_hand_inner(
        &self,
        hand_id: HandId,
        req: HibernateRequest,
    ) -> SahasraResult<HibernateResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let hand_id = canonical_id;
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(ToOwned::to_owned);

        let (previous_state, summary, storage) = {
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;

            let previous_state = hand.summary.state;
            let next_state = previous_state.transition_to(HandState::Hibernated)?;
            let storage = StorageSnapshot {
                url: hand.effective_url(),
                cookies: hand.cookies.clone(),
                local_storage: hand.local_storage.clone(),
            };

            hand.hibernated_checkpoint = Some(storage.clone());
            hand.summary.state = next_state;
            hand.summary.pid = None;
            hand.summary.rss_mb = 0;
            hand.agent_queue_frozen = false;
            hand.takeover_token = None;
            hand.summary.updated_at = Utc::now();

            (previous_state, hand.summary.clone(), storage)
        };

        let cookies_saved = storage.cookies.len();
        let local_storage_keys = storage.local_storage.len();

        self.persist_storage_checkpoint(
            &summary,
            &storage,
            serde_json::json!({
                "event": "hibernate",
                "previous_state": previous_state,
                "state": HandState::Hibernated,
                "reason": reason,
                "cookies_saved": cookies_saved,
                "local_storage_keys": local_storage_keys,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Hibernated,
            interaction_mode: summary.interaction_mode,
            url: summary.url.clone(),
            rss_mb: 0,
            reason: reason
                .clone()
                .or_else(|| Some("hand hibernated".to_owned())),
            timestamp: summary.updated_at,
        });

        self.record_audit(AuditRecord::new(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.hibernate",
            "ok",
            serde_json::json!({
                "previous_state": previous_state,
                "reason": reason,
                "cookies_saved": cookies_saved,
                "local_storage_keys": local_storage_keys,
                "checkpoint_saved": true,
            }),
        ))
        .await?;

        Ok(HibernateResponse {
            hand_id,
            previous_state,
            state: HandState::Hibernated,
            child_processes: 0,
            rss_mb: 0,
            checkpoint_saved: true,
            url: summary.url,
            cookies_saved,
            local_storage_keys,
        })
    }

    async fn apply_local_migration(
        &self,
        hand_id: &HandId,
        req: &MigrateRequest,
    ) -> SahasraResult<LocalMigrationState> {
        let mut store = self.store.write().await;
        let hand = store
            .hands
            .get_mut(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;

        let prev_state = hand.summary.state;
        if !matches!(prev_state, HandState::Running | HandState::Paused) {
            return Err(SahasraError::InvalidStateTransition {
                from: prev_state,
                to: HandState::Running,
            });
        }

        let from_mode = hand.summary.engine_mode;
        let from_engine = hand.summary.engine;
        let to_mode = req.target_mode;
        let to_engine = req
            .target_engine
            .unwrap_or_else(|| default_browser_engine(to_mode));

        hand.summary.engine_mode = to_mode;
        hand.summary.engine = to_engine;
        hand.summary.rss_mb = estimated_ram_mb_for(to_mode);
        if to_mode == EngineMode::Eco && hand.summary.interaction_mode == InteractionMode::Takeover
        {
            hand.summary.interaction_mode = InteractionMode::Headless;
            hand.summary.state = HandState::Running;
            hand.agent_queue_frozen = false;
            hand.takeover_token = None;
        }
        hand.summary.updated_at = Utc::now();

        let storage = StorageSnapshot {
            url: hand.effective_url(),
            cookies: hand.cookies.clone(),
            local_storage: hand.local_storage.clone(),
        };
        Ok(LocalMigrationState {
            prev_state,
            from_mode,
            to_mode,
            from_engine,
            to_engine,
            summary: hand.summary.clone(),
            storage,
        })
    }

    async fn migrate_hand_inner(
        &self,
        hand_id: HandId,
        req: MigrateRequest,
    ) -> SahasraResult<MigrationReport> {
        let started = Instant::now();
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (canonical_id, hand.summary.enclave.clone())
        };
        let hand_id = canonical_id;
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(ToOwned::to_owned);

        let migrated = self.apply_local_migration(&hand_id, &req).await?;
        let cookies_total = migrated.storage.cookies.len();
        let local_storage_total = migrated.storage.local_storage.len();
        let dom_state_preserved =
            migrated.from_mode == migrated.to_mode && migrated.from_engine == migrated.to_engine;

        self.persist_storage_checkpoint(
            &migrated.summary,
            &migrated.storage,
            serde_json::json!({
                "event": "migrate",
                "from_mode": migrated.from_mode,
                "to_mode": migrated.to_mode,
                "from_engine": migrated.from_engine,
                "to_engine": migrated.to_engine,
                "reason": reason,
                "snapshot_rev": migrated.summary.snapshot_rev,
            }),
        )
        .await?;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: migrated.prev_state,
            to: migrated.summary.state,
            interaction_mode: migrated.summary.interaction_mode,
            url: migrated.summary.url.clone(),
            rss_mb: migrated.summary.rss_mb,
            reason: reason.clone().or_else(|| {
                Some(format!(
                    "migrate:{:?}->{:?}",
                    migrated.from_mode, migrated.to_mode
                ))
            }),
            timestamp: migrated.summary.updated_at,
        });

        self.record_audit(AuditRecord::new(
            &migrated.summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.migrate",
            "ok",
            serde_json::json!({
                "from_mode": migrated.from_mode,
                "to_mode": migrated.to_mode,
                "from_engine": migrated.from_engine,
                "to_engine": migrated.to_engine,
                "cookies_migrated": cookies_total,
                "local_storage_migrated": local_storage_total,
                "reason": reason,
            }),
        ))
        .await?;

        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (warnings, non_migratable_items) =
            MigrationReport::default_non_migratable(dom_state_preserved);
        Ok(MigrationReport {
            hand_id,
            from_mode: migrated.from_mode,
            to_mode: migrated.to_mode,
            from_engine: migrated.from_engine,
            to_engine: migrated.to_engine,
            url: migrated.summary.url,
            url_preserved: true,
            cookies_migrated: cookies_total,
            cookies_total,
            local_storage_migrated: local_storage_total,
            local_storage_total,
            dom_state_preserved,
            duration_ms,
            fallback_reason: None,
            warnings,
            non_migratable_items,
        })
    }

    async fn start_dag_run_inner(&self, req: DagRunRequest) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let default_enclave = self.current_config_snapshot().default_enclave;
        let audit_enclave = req
            .enclave
            .clone()
            .unwrap_or_else(|| default_enclave.clone());
        let summary = self
            .phase456
            .start_dag_run_with_caller(req, &default_enclave, Some(req_auth))
            .await?;

        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.run",
            "ok",
            serde_json::json!({
                "run_id": summary.run_id,
                "workflow_name": summary.workflow_name,
                "state": summary.state,
                "total_nodes": summary.total_nodes,
                "completed_nodes": summary.completed_nodes,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn approve_dag_node_inner(
        &self,
        run_id: String,
        req: DagApproveRequest,
    ) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let node_id = req.node_id.clone();
        let approved = req.approved;
        let summary = self
            .phase456
            .approve_dag_node_with_caller(&run_id, req, &auth.principal, Some(req_auth))
            .await?;

        let audit_enclave = summary
            .enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.approve",
            "ok",
            serde_json::json!({
                "run_id": summary.run_id,
                "node_id": node_id,
                "approved": approved,
                "state": summary.state,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn resume_dag_run_inner(
        &self,
        run_id: String,
        req: DagResumeRequest,
    ) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let summary = self
            .phase456
            .resume_dag_run_with_caller(&run_id, req, Some(req_auth))
            .await?;

        let audit_enclave = summary
            .enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.resume",
            "ok",
            serde_json::json!({
                "run_id": summary.run_id,
                "state": summary.state,
                "total_nodes": summary.total_nodes,
                "completed_nodes": summary.completed_nodes,
            }),
        ))
        .await?;
        Ok(summary)
    }

    fn resolve_enclave_name(&self, requested: Option<&str>) -> SahasraResult<String> {
        let default_enclave = self.current_config_snapshot().default_enclave;
        let enclave_name = requested
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&default_enclave)
            .to_owned();
        EnclaveConfig::default_for(&enclave_name).validate()?;
        Ok(enclave_name)
    }

    async fn enclave_isolation_inner(
        &self,
        enclave: String,
    ) -> SahasraResult<EnclaveIsolationReport> {
        let req_auth = self.resolve_request_auth().await?;
        EnclaveConfig::default_for(&enclave).validate()?;
        let enclave_cfg = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let proxy_status = self.phase456.enclave_proxy_status(&enclave).await?;
        let live_proxy_addr = proxy_status
            .listen_addr
            .as_deref()
            .and_then(|raw| raw.parse::<SocketAddr>().ok());
        self.phase7.enclave_isolation(&enclave_cfg, live_proxy_addr)
    }

    async fn export_audit_inner(
        &self,
        query: AuditExportQuery,
    ) -> SahasraResult<AuditExportResponse> {
        let req_auth = self.resolve_request_auth().await?;
        if let Some(vault) = &self.vault
            && self.vault_owns_audit_sink
        {
            let entries = vault.list_signed_audit_entries().await?;
            return self.phase7.export_audit_signed(
                &entries,
                &query,
                req_auth.allowed_enclaves.as_deref(),
                true,
            );
        }

        let entries: Vec<SignedAuditEntry> = {
            let store = self.store.read().await;
            store.audit_chain.iter().cloned().collect()
        };
        let require_genesis = entries.first().is_none_or(|entry| entry.sequence == 0);
        self.phase7.export_audit_signed(
            &entries,
            &query,
            req_auth.allowed_enclaves.as_deref(),
            require_genesis,
        )
    }

    async fn invoke_api_hand_inner(
        &self,
        req: ApiHandInvokeRequest,
    ) -> SahasraResult<ApiResponseResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &enclave_name,
                Some(&PolicyAction::Navigate {
                    url: req.request.url.clone(),
                }),
            )
            .await?;
        let response = self.phase7.invoke_api_hand(enclave_cfg, req).await?;

        let target_host = NetPolicyGuard::parse_url_host_port(&response.url)
            .map(|(host, port)| format!("{host}:{port}"));
        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(response.hand_id.clone()),
            &auth.principal,
            "hand.api.invoke",
            "ok",
            serde_json::json!({
                "method": response.method.as_str(),
                "target_host": target_host,
                "status_code": response.status_code,
                "truncated": response.truncated,
                "latency_ms": response.latency_ms,
            }),
        ))
        .await?;
        Ok(response)
    }

    async fn call_mcp_hand_inner(
        &self,
        req: McpHandCallRequest,
    ) -> SahasraResult<McpToolCallResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &enclave_name,
                Some(&PolicyAction::ExecuteAction {
                    action_name: format!("mcp:{}", req.tool_name),
                    url: None,
                }),
            )
            .await?;
        let mock = req.mock;
        let result = self.phase7.call_mcp_hand(enclave_cfg, req).await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(result.hand_id.clone()),
            &auth.principal,
            "hand.mcp.call",
            if result.is_error { "error" } else { "ok" },
            serde_json::json!({
                "tool_name": result.tool_name,
                "mock": mock,
                "is_error": result.is_error,
                "latency_ms": result.latency_ms,
            }),
        ))
        .await?;
        Ok(result)
    }

    async fn execute_desktop_action_inner(
        &self,
        req: DesktopHandActionRequest,
    ) -> SahasraResult<DesktopActionResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        req_auth.require_enclave(&enclave_name)?;
        let enclave_cfg = self.net_guard.resolve_enclave(&enclave_name).await;
        let approved = req.approved;
        let use_mock = req.use_mock;
        let result = self
            .phase7
            .execute_desktop_action_with_source(enclave_cfg, req, req_auth.caller_source)
            .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(result.hand_id.clone()),
            &auth.principal,
            "hand.desktop.action",
            if result.ok { "ok" } else { "error" },
            serde_json::json!({
                "action_kind": result.action_kind,
                "approved": approved,
                "use_mock": use_mock,
                "ok": result.ok,
                "latency_ms": result.latency_ms,
            }),
        ))
        .await?;
        Ok(result)
    }

    async fn activate_license_inner(
        &self,
        req: LicenseKeyRequest,
    ) -> SahasraResult<LicenseStatusResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let status = self.phase7.license().activate_license(&req.license_key)?;
        self.refresh_swarm_bridge_gate();

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "license.activate",
            "ok",
            serde_json::json!({
                "edition": status.edition,
                "license_id": status.license_id,
                "seats": status.seats,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn verify_license_inner(
        &self,
        req: LicenseKeyRequest,
    ) -> SahasraResult<LicenseVerifyResponse> {
        let _auth = self.resolve_request_auth().await?;
        Ok(self.phase7.license().verify_license(&req.license_key))
    }

    async fn rbac_status_inner(
        &self,
        auth_header: Option<String>,
    ) -> SahasraResult<RbacStatusResponse> {
        let auth = match auth_header
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(cred) => self.phase7.rbac().authenticate(Some(cred))?,
            None => self.resolve_request_auth().await?.auth,
        };
        Ok(self.phase7.rbac().status(&auth))
    }

    async fn mint_rbac_token_inner(
        &self,
        req: MintTokenRequest,
    ) -> SahasraResult<MintTokenResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let caller_scope = req_auth.token_caller_scope();
        let (minted, record) = self
            .phase7
            .rbac()
            .mint_token_with_record_for_caller(req, Some(&caller_scope))?;
        if let Some(vault) = &self.vault {
            vault.upsert_rbac_token(&record).await?;
        }

        let audit_enclave = record
            .allowed_enclaves
            .first()
            .filter(|name| name.as_str() != "*")
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "rbac.token.mint",
            "ok",
            serde_json::json!({
                "token_id": minted.token_id,
                "principal": minted.principal,
                "role": minted.role,
            }),
        ))
        .await?;
        Ok(minted)
    }

    async fn revoke_rbac_token_inner(
        &self,
        token_id: String,
    ) -> SahasraResult<RevokeTokenResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let caller_scope = req_auth.token_caller_scope();
        let trimmed = token_id.trim();
        let mut revoked = self
            .phase7
            .rbac()
            .revoke_token_for_caller(trimmed, Some(&caller_scope))?;
        if let Some(vault) = &self.vault
            && (revoked || !caller_scope.is_enclave_scoped())
        {
            revoked = vault.revoke_rbac_token(trimmed).await? || revoked;
        }

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "rbac.token.revoke",
            "ok",
            serde_json::json!({
                "token_id": trimmed,
                "revoked": revoked,
            }),
        ))
        .await?;

        Ok(RevokeTokenResponse {
            token_id: trimmed.to_owned(),
            revoked,
        })
    }

    async fn list_fleet_nodes_inner(&self) -> SahasraResult<FleetSnapshot> {
        let _auth = self.resolve_request_auth().await?;
        let overflow_mode = self.current_config_snapshot().overflow_mode;
        Ok(self.phase7.fleet().snapshot(overflow_mode))
    }

    async fn register_fleet_node_inner(
        &self,
        req: RegisterFleetNodeRequest,
    ) -> SahasraResult<CloudNodeSpec> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let spec = self.phase7.fleet().register_node(req)?;
        if let Some(vault) = &self.vault {
            vault.upsert_fleet_node(&spec).await?;
        }
        let default_enclave = self.current_config_snapshot().default_enclave;

        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "fleet.node.register",
            "ok",
            serde_json::json!({
                "node_id": spec.node_id,
                "region": spec.region,
                "total_ram_mb": spec.total_ram_mb,
                "max_hands": spec.max_hands,
            }),
        ))
        .await?;
        Ok(spec)
    }

    async fn delete_fleet_node_inner(
        &self,
        node_id: String,
    ) -> SahasraResult<DeleteFleetNodeResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let mut response = self.phase7.fleet().remove_node(&node_id);
        if let Some(vault) = &self.vault {
            response.removed =
                vault.delete_fleet_node(&response.node_id).await? || response.removed;
        }

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "fleet.node.delete",
            "ok",
            serde_json::json!({
                "node_id": response.node_id,
                "removed": response.removed,
            }),
        ))
        .await?;
        Ok(response)
    }

    async fn plan_fleet_placement_inner(
        &self,
        req: FleetPlanRequest,
    ) -> SahasraResult<FleetPlacementDecision> {
        let req_auth = self.resolve_request_auth().await?;
        let cfg = self.current_config_snapshot();
        let target_enclave = req
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&cfg.default_enclave);
        req_auth.require_enclave(target_enclave)?;
        let current_ram_mb = {
            let store = self.store.read().await;
            store.total_rss_mb()
        };
        let gate = self.phase7.license().current_gate();
        self.phase7.fleet().plan_placement(
            &gate,
            &req,
            &cfg.default_enclave,
            cfg.overflow_mode,
            current_ram_mb,
            cfg.max_ram_mb,
        )
    }

    async fn create_multicursor_group_inner(
        &self,
        mut req: CreateMultiCursorGroupRequest,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let default_enclave = self.current_config_snapshot().default_enclave;

        let mut participating = BTreeSet::new();
        {
            let store = self.store.read().await;
            if let Ok(canonical_leader) = resolve_hand_id_in_store(&store, &req.leader)
                && let Some(leader_hand) = store.hands.get(&canonical_leader)
            {
                req.leader = canonical_leader;
                participating.insert(leader_hand.summary.enclave.clone());
            }
            for follower in &mut req.followers {
                if let Ok(canonical_follower) = resolve_hand_id_in_store(&store, &follower.hand_id)
                    && let Some(follower_hand) = store.hands.get(&canonical_follower)
                {
                    let actual_enclave = follower_hand.summary.enclave.clone();
                    if let Some(ref declared) = follower.enclave {
                        let trimmed = declared.trim();
                        if !trimmed.is_empty() && trimmed != actual_enclave {
                            return Err(SahasraError::PolicyDenied(format!(
                                "follower hand `{canonical_follower}` belongs to enclave `{actual_enclave}`, not `{trimmed}`"
                            )));
                        }
                    }
                    follower.hand_id = canonical_follower;
                    follower.enclave = Some(actual_enclave.clone());
                    participating.insert(actual_enclave);
                } else if let Some(ref declared) = follower.enclave {
                    let trimmed = declared.trim();
                    if !trimmed.is_empty() {
                        validate_enclave_name(trimmed)?;
                        participating.insert(trimmed.to_owned());
                    }
                }
            }
        }
        if participating.is_empty() {
            participating.insert(default_enclave.clone());
        }
        let extra_enclaves: Vec<String> = participating.into_iter().collect();
        for enclave in &extra_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave, Some(&PolicyAction::CreateHand))
                .await?;
        }

        let audit_enclave = extra_enclaves.first().cloned().unwrap_or(default_enclave);
        let info = self
            .phase456
            .create_multicursor_group_with_enclaves(req, extra_enclaves)
            .await?;

        self.record_audit(AuditRecord::new(
            &audit_enclave,
            Some(info.leader.clone()),
            &auth.principal,
            "multicursor.group.create",
            "ok",
            serde_json::json!({
                "group_id": info.group_id,
                "leader": info.leader,
                "follower_count": info.followers.len(),
            }),
        ))
        .await?;
        Ok(info)
    }

    async fn broadcast_multicursor_inner(
        &self,
        group_id: String,
        req: MultiCursorBroadcastRequest,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let group_enclaves = self.phase456.multicursor_group_enclaves(&group_id).await?;
        if !req_auth.allows_all_enclaves(&group_enclaves) {
            return Err(SahasraError::PolicyDenied(format!(
                "principal `{}` is not permitted to broadcast to multi-cursor group `{group_id}`",
                auth.principal
            )));
        }
        for enclave in &group_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave, Some(&PolicyAction::CreateHand))
                .await?;
        }
        let summary = self
            .phase456
            .broadcast_multicursor_with_executor(&group_id, req, Some(self))
            .await?;

        let audit_enclave = group_enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            Some(summary.leader.clone()),
            &auth.principal,
            "multicursor.broadcast",
            "ok",
            serde_json::json!({
                "group_id": summary.group_id,
                "seq": summary.seq,
                "total_followers": summary.total_followers,
                "delivered": summary.delivered,
                "skipped": summary.skipped,
                "failed": summary.failed,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn resolve_local_follower_handle(
        &self,
        hand_id: &HandId,
        target: &sahasra_swarm::SemanticTarget,
        action_label: &str,
    ) -> SahasraResult<String> {
        let snap =
            <Self as ControlPlaneBackend>::snapshot(self, hand_id, SnapshotRequest::default())
                .await?;
        resolve_semantic_target_handle(hand_id, &snap.nodes, target).ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "multicursor follower `{hand_id}` could not resolve {action_label} target `{target:?}`"
            ))
        })
    }

    async fn execute_follower_action_inner(
        &self,
        hand_id: HandId,
        action: SemanticAction,
        jitter_ms: u64,
    ) -> SahasraResult<MultiCursorFollowerOutcome> {
        let is_live = {
            let store = self.store.read().await;
            store
                .hands
                .get(&hand_id)
                .is_some_and(|hand| hand.summary.state.is_live())
        };
        if !is_live {
            return Ok(MultiCursorFollowerOutcome::BusOnly);
        }

        if jitter_ms > 0 {
            tokio::time::sleep(Duration::from_millis(jitter_ms.min(5_000))).await;
        }

        match action {
            SemanticAction::Navigate { url_template } => {
                let _ = self
                    .navigate_inner(
                        hand_id,
                        NavigateRequest {
                            url: Some(url_template),
                            action: NavigateAction::Goto,
                        },
                    )
                    .await?;
            }
            SemanticAction::Click { target } => {
                let handle = self
                    .resolve_local_follower_handle(&hand_id, &target, "click")
                    .await?;
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Click { handle }],
                        },
                    )
                    .await?;
            }
            SemanticAction::Type {
                target,
                text_template,
                submit,
            } => {
                let handle = self
                    .resolve_local_follower_handle(&hand_id, &target, "type")
                    .await?;
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Type {
                                handle,
                                text: text_template,
                                submit,
                            }],
                        },
                    )
                    .await?;
            }
            SemanticAction::Scroll {
                delta_x, delta_y, ..
            } => {
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Eval {
                                expression: format!("window.scrollBy({delta_x}, {delta_y})"),
                            }],
                        },
                    )
                    .await?;
            }
            SemanticAction::Key { key } => {
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Key { key }],
                        },
                    )
                    .await?;
            }
        }

        Ok(MultiCursorFollowerOutcome::Executed {
            redacted_summary: None,
        })
    }

    async fn start_enclave_proxy_inner(
        &self,
        enclave: String,
        req: StartProxyRequest,
    ) -> SahasraResult<EnclaveProxyStatus> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let status = self.phase456.start_enclave_proxy(&enclave, req).await?;

        self.record_audit(AuditRecord::new(
            &status.enclave,
            None,
            &auth.principal,
            "enclave.proxy.start",
            "ok",
            serde_json::json!({
                "listen_addr": status.listen_addr,
                "routing_mode": status.routing_mode,
                "fail_closed": status.fail_closed,
                "upstream_configured": status.upstream_configured,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn stop_enclave_proxy_inner(&self, enclave: String) -> SahasraResult<EnclaveProxyStatus> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let status = self.phase456.stop_enclave_proxy(&enclave).await?;

        self.record_audit(AuditRecord::new(
            &status.enclave,
            None,
            &auth.principal,
            "enclave.proxy.stop",
            "ok",
            serde_json::json!({
                "requests_allowed": status.requests_allowed,
                "requests_blocked": status.requests_blocked,
                "fail_closed_blocks": status.fail_closed_blocks,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn request_shutdown_inner(
        &self,
        req: ShutdownRequest,
    ) -> SahasraResult<ShutdownResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let closed_hands = self.shutdown().await;

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "daemon.shutdown",
            "ok",
            serde_json::json!({
                "closed_hands": closed_hands,
                "force": req.force,
                "reason": req.reason,
            }),
        ))
        .await?;

        Ok(ShutdownResponse {
            shutting_down: true,
            closed_hands,
        })
    }

    async fn start_swarm_run_inner(
        &self,
        req: SwarmRunRequest,
    ) -> SahasraResult<SwarmRunStatusResponse> {
        validate_swarm_request(&req)?;
        self.phase7
            .license()
            .current_gate()
            .require(CommercialFeature::LocalEnclaveAndSwarm)?;
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let participating_enclaves = collect_swarm_enclaves(&req);
        for enclave_name in &participating_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave_name, Some(&PolicyAction::CreateHand))
                .await?;
        }
        for task in &req.tasks {
            let task_enclave = task
                .enclave
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(&req.enclave);
            let enclave_cfg = self.net_guard.resolve_enclave(task_enclave).await;
            enforce_policy_or_deny(
                &*self.policy_hook,
                auth,
                req_auth.caller_source,
                &enclave_cfg,
                &PolicyAction::Navigate {
                    url: task.url.clone(),
                },
            )
            .await?;
            self.enforce_action_policies(
                &req_auth,
                &enclave_cfg,
                Some(task.url.clone()),
                &task.actions,
            )
            .await?;
        }

        let enclave = req.enclave.clone();
        let concurrency = req.concurrency;
        let bridge = self
            .swarm_bridge
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let status = bridge
            .run_with_caller(req, auth.clone(), req_auth.caller_source)
            .await?;

        {
            let mut store = self.store.write().await;
            store.swarms.insert(status.swarm_id.clone(), status.clone());
            store
                .swarm_enclaves
                .insert(status.swarm_id.clone(), participating_enclaves.clone());
        }

        if let Some(vault) = &self.vault {
            vault.persist_swarm_status(&status).await?;
        }

        self.record_audit(AuditRecord::new(
            &enclave,
            None,
            &auth.principal,
            "swarm.run",
            "ok",
            serde_json::json!({
                "swarm_id": status.swarm_id,
                "total": status.total,
                "completed": status.completed,
                "failed": status.failed,
                "concurrency": concurrency,
                "enclaves": participating_enclaves,
            }),
        ))
        .await?;

        Ok(SwarmRunStatusResponse {
            status,
            enclaves: participating_enclaves,
        })
    }

    async fn start_hand_screencast_inner(
        &self,
        hand_id: HandId,
        config: ScreencastConfig,
    ) -> SahasraResult<mpsc::Receiver<ScreencastWireFrame>> {
        let req_auth = self.resolve_request_auth().await?;

        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if !matches!(hand.summary.state, HandState::Running | HandState::Paused) {
                return Err(SahasraError::InvalidStateTransition {
                    from: hand.summary.state,
                    to: HandState::Running,
                });
            }
            (canonical_id, hand.summary.enclave.clone())
        };
        let hand_id = canonical_id;
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let sanitized = sanitize_screencast_config(&config);
        let fps_target = every_nth_frame_to_fps(sanitized.every_nth_frame);
        let frame_interval = Duration::from_millis((1_000 / u64::from(fps_target.max(1))).max(33));
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::clone(&self.store);

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(frame_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut seq: u64 = 0;

            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    _ = ticker.tick() => {
                        let is_live = {
                            let guard = store.read().await;
                            guard
                                .hands
                                .get(&hand_id)
                                .is_some_and(|hand| hand.summary.state.is_live())
                        };
                        if !is_live {
                            break;
                        }

                        seq = seq.saturating_add(1);
                        let frame = synthetic_screencast_frame(
                            hand_id.as_str(),
                            seq,
                            &sanitized,
                            fps_target,
                        );
                        if tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Ok(rx)
    }

    fn emit_and_summarize_human_input(
        &self,
        hand_id: &HandId,
        kind: &str,
        validated: &ValidatedHumanInput,
    ) -> serde_json::Value {
        match validated {
            ValidatedHumanInput::Pointer(ptr) => {
                self.emit_event(DaemonEvent::CursorMoved {
                    hand_id: hand_id.clone(),
                    actor: "human".to_owned(),
                    color_token: "amber".to_owned(),
                    x: ptr.x,
                    y: ptr.y,
                    viewport_width: DEFAULT_VIEWPORT_WIDTH,
                    viewport_height: DEFAULT_VIEWPORT_HEIGHT,
                    target_handle: None,
                    label: Some(format!("human:{}", ptr.kind.as_cdp_type())),
                    timestamp: Utc::now(),
                });
                serde_json::json!({
                    "kind": kind,
                    "event": ptr.kind.as_cdp_type(),
                    "x": ptr.x,
                    "y": ptr.y,
                    "button": ptr.button.as_cdp_button(),
                    "click_count": ptr.click_count,
                })
            }
            ValidatedHumanInput::Key(key) => serde_json::json!({
                "kind": kind,
                "event": key.kind.as_cdp_type(),
                "key": key.key,
                "modifiers": key.modifiers,
            }),
        }
    }

    async fn send_human_input_inner(
        &self,
        hand_id: HandId,
        req: HumanInputRequest,
    ) -> SahasraResult<HumanInputResponse> {
        let started = Instant::now();
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let validated = req.to_proto_event()?;
        let kind = req.kind_str().to_owned();

        let status_note = match &validated {
            ValidatedHumanInput::Pointer(ptr) => {
                format!("human_input:pointer:{}", ptr.kind.as_cdp_type())
            }
            ValidatedHumanInput::Key(key) => {
                format!("human_input:key:{}:{}", key.kind.as_cdp_type(), key.key)
            }
        };

        let (canonical_id, enclave_name) = {
            let store = self.store.read().await;
            let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
            let hand = store
                .hands
                .get(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if !matches!(hand.summary.state, HandState::Running | HandState::Paused) {
                return Err(SahasraError::InvalidStateTransition {
                    from: hand.summary.state,
                    to: HandState::Paused,
                });
            }
            (canonical_id, hand.summary.enclave.clone())
        };
        let hand_id = canonical_id;
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        {
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if !matches!(hand.summary.state, HandState::Running | HandState::Paused) {
                return Err(SahasraError::InvalidStateTransition {
                    from: hand.summary.state,
                    to: HandState::Paused,
                });
            }
            hand.summary.updated_at = Utc::now();
            hand.upsert_status_node(status_note);
        };

        let audit_detail = self.emit_and_summarize_human_input(&hand_id, &kind, &validated);

        if let Err(err) = self
            .record_audit(AuditRecord::new(
                &enclave_name,
                Some(hand_id.clone()),
                &auth.principal,
                "hand.input",
                "ok",
                audit_detail,
            ))
            .await
        {
            tracing::warn!(
                hand_id = %hand_id,
                error = %err,
                "failed to record hand.input audit"
            );
        }

        let rtt_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(HumanInputResponse {
            hand_id: hand_id.to_string(),
            accepted: true,
            kind,
            rtt_ms,
        })
    }

    async fn governor_status_inner(&self) -> SahasraResult<RamGovernorStatus> {
        let _auth = self.auth_provider.authenticate(None).await?;
        let limit_mb = self.current_config_snapshot().max_ram_mb;
        let (used_mb, active_hands, hibernated_hands, candidates) = {
            let store = self.store.read().await;
            snapshot_local_governor_state(&store)
        };

        let utilization_pct = compute_utilization_pct(used_mb, limit_mb);
        let overshoot_pct = compute_overshoot_pct(used_mb, limit_mb);
        let watermark = watermark_for_usage(used_mb, limit_mb);
        let recommended_evictions = if watermark == "critical" {
            let target_reclaim_mb = used_mb.saturating_sub(target_mb_below_warn(limit_mb));
            RamGovernor::select_lru_evictions(&candidates, target_reclaim_mb)
                .into_iter()
                .map(|id| id.to_string())
                .collect()
        } else {
            Vec::new()
        };

        Ok(RamGovernorStatus {
            watermark: watermark.to_owned(),
            used_mb,
            limit_mb,
            utilization_pct,
            overshoot_pct,
            active_hands,
            hibernated_hands,
            recommended_evictions,
        })
    }

    async fn enforce_governor_inner(
        &self,
        req: RamGovernorEnforceRequest,
    ) -> SahasraResult<RamGovernorEnforceResponse> {
        let started = Instant::now();
        let _auth = self.auth_provider.authenticate(None).await?;
        let dry_run = req.dry_run.unwrap_or(false);
        let limit_mb = self.current_config_snapshot().max_ram_mb;

        let (used_mb_before, _active_before, _hibernated_before, candidates) = {
            let store = self.store.read().await;
            snapshot_local_governor_state(&store)
        };
        let watermark_before = watermark_for_usage(used_mb_before, limit_mb);

        let target_reclaim_mb = if let Some(force_target) = req.force_target_mb {
            used_mb_before.saturating_sub(force_target)
        } else if watermark_before == "critical" {
            used_mb_before.saturating_sub(target_mb_below_warn(limit_mb))
        } else {
            0
        };

        let selected = RamGovernor::select_lru_evictions(&candidates, target_reclaim_mb);

        if dry_run {
            let enforcement_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(RamGovernorEnforceResponse {
                watermark_before: watermark_before.to_owned(),
                watermark_after: watermark_before.to_owned(),
                used_mb_before,
                used_mb_after: used_mb_before,
                limit_mb,
                overshoot_pct: compute_overshoot_pct(used_mb_before, limit_mb),
                evicted_hands: selected.into_iter().map(|id| id.to_string()).collect(),
                enforcement_ms,
                dry_run: true,
            });
        }

        let mut evicted_hands = Vec::with_capacity(selected.len());
        let mut affected_ids = Vec::with_capacity(selected.len());
        for hand_id in selected {
            match self
                .hibernate_hand_inner(
                    hand_id.clone(),
                    HibernateRequest {
                        reason: Some("ram governor lru auto-eviction".to_owned()),
                    },
                )
                .await
            {
                Ok(_) => {
                    evicted_hands.push(hand_id.to_string());
                    affected_ids.push(hand_id);
                }
                Err(err) => {
                    tracing::warn!(
                        hand_id = %hand_id,
                        error = %err,
                        "RAM governor failed to hibernate candidate hand"
                    );
                }
            }
        }

        let (used_mb_after, active_hands_after) = {
            let store = self.store.read().await;
            (store.total_rss_mb(), store.active_hands_count())
        };
        let watermark_after = watermark_for_usage(used_mb_after, limit_mb);
        let overshoot_pct = compute_overshoot_pct(used_mb_after, limit_mb);

        if !evicted_hands.is_empty() || watermark_before != "normal" {
            self.emit_event(DaemonEvent::RamPressureWarning {
                used_mb: used_mb_after,
                limit_mb,
                active_hands: active_hands_after,
                watermark: watermark_after.to_owned(),
                affected_hands: affected_ids,
                timestamp: Utc::now(),
            });
        }

        let enforcement_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(RamGovernorEnforceResponse {
            watermark_before: watermark_before.to_owned(),
            watermark_after: watermark_after.to_owned(),
            used_mb_before,
            used_mb_after,
            limit_mb,
            overshoot_pct,
            evicted_hands,
            enforcement_ms,
            dry_run: false,
        })
    }
}

impl ControlPlaneBackend for LocalDaemonBackend {
    fn health(&self) -> BoxFuture<'_, SahasraResult<HealthResponse>> {
        Box::pin(async move {
            let (active_hands, total_rss_mb) = {
                let store = self.store.read().await;
                (store.active_hands_count(), store.total_rss_mb())
            };

            let max_ram_mb = self.current_config_snapshot().max_ram_mb;
            Ok(HealthResponse {
                status: "ok".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: std::process::id(),
                uptime_secs: self.started_at.elapsed().as_secs(),
                edition: self.phase7.license().edition(),
                active_hands,
                total_rss_mb,
                max_ram_mb,
                socket_path: self.socket_path.clone(),
                driver: Some("simulated".to_owned()),
            })
        })
    }

    fn license_status(&self) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>> {
        Box::pin(async move { Ok(self.phase7.license().status()) })
    }

    fn list_enclaves(&self) -> BoxFuture<'_, SahasraResult<Vec<EnclaveConfig>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let default_enclave = self.current_config_snapshot().default_enclave;
            let mut enclaves = self.net_guard.list_enclaves().await;
            if !enclaves
                .iter()
                .any(|cfg| cfg.enclave.name == default_enclave)
            {
                enclaves.push(EnclaveConfig::default_for(&default_enclave));
                enclaves.sort_by(|left, right| left.enclave.name.cmp(&right.enclave.name));
            }
            enclaves.retain(|cfg| {
                req_auth.allows_enclave(&cfg.enclave.name)
                    && self
                        .policy_hook
                        .is_enclave_visible(req_auth.caller_source, cfg)
            });
            Ok(enclaves)
        })
    }

    fn list_hands(&self, filter: HandListFilter) -> BoxFuture<'_, SahasraResult<Vec<HandSummary>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let include_hibernated = filter.include_hibernated.unwrap_or(true);
            let candidates: Vec<HandSummary> = {
                let store = self.store.read().await;
                store
                    .hands
                    .values()
                    .filter(|hand| req_auth.allows_enclave(&hand.summary.enclave))
                    .filter(|hand| {
                        filter
                            .state
                            .is_none_or(|expected| hand.summary.state == expected)
                    })
                    .filter(|hand| {
                        include_hibernated
                            || filter.state == Some(HandState::Hibernated)
                            || hand.summary.state != HandState::Hibernated
                    })
                    .filter(|hand| {
                        filter
                            .enclave
                            .as_deref()
                            .is_none_or(|expected| hand.summary.enclave == expected)
                    })
                    .map(|hand| hand.summary.clone())
                    .collect()
            };
            let mut visible = Vec::with_capacity(candidates.len());
            for hand in candidates {
                let enclave_cfg = self.net_guard.resolve_enclave(&hand.enclave).await;
                if self
                    .policy_hook
                    .is_enclave_visible(req_auth.caller_source, &enclave_cfg)
                {
                    visible.push(hand);
                }
            }
            Ok(visible)
        })
    }

    fn create_hand(&self, req: CreateHandRequest) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        Box::pin(self.create_hand_inner(req))
    }

    fn get_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let summary = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                store
                    .hands
                    .get(&canonical_id)
                    .map(|hand| hand.summary.clone())
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?
            };
            let _ = self
                .check_enclave_access(&req_auth, &summary.enclave, None)
                .await?;
            Ok(summary)
        })
    }

    fn delete_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            let (canonical_id, enclave_name) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;

            let (previous_state, closed_summary) = {
                let mut store = self.store.write().await;
                let previous_state = {
                    let hand = store
                        .hands
                        .get(&canonical_id)
                        .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                    let from = hand.summary.state;
                    let _ = from.transition_to(HandState::Closed)?;
                    from
                };

                let Some(mut removed) = store.hands.remove(&canonical_id) else {
                    return Err(SahasraError::HandNotFound(hand_id.to_string()));
                };
                store.recordings.remove(&canonical_id);
                removed.summary.state = HandState::Closed;
                removed.summary.rss_mb = 0;
                removed.summary.pid = None;
                removed.summary.updated_at = Utc::now();
                (previous_state, removed.summary)
            };

            self.emit_event(DaemonEvent::HandStateChanged {
                hand_id: closed_summary.hand_id.clone(),
                from: previous_state,
                to: HandState::Closed,
                interaction_mode: closed_summary.interaction_mode,
                url: closed_summary.url.clone(),
                rss_mb: 0,
                reason: Some("hand deleted".to_owned()),
                timestamp: closed_summary.updated_at,
            });

            if let Some(vault) = &self.vault {
                vault.persist_hand(&closed_summary).await?;
            }

            self.record_audit(AuditRecord::new(
                &closed_summary.enclave,
                Some(closed_summary.hand_id.clone()),
                &auth.principal,
                "hand.delete",
                "ok",
                serde_json::json!({
                    "previous_state": previous_state,
                }),
            ))
            .await?;

            Ok(closed_summary)
        })
    }

    fn navigate(
        &self,
        hand_id: &HandId,
        req: NavigateRequest,
    ) -> BoxFuture<'_, SahasraResult<NavigateResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.navigate_inner(hand_id, req))
    }

    fn snapshot(
        &self,
        hand_id: &HandId,
        req: SnapshotRequest,
    ) -> BoxFuture<'_, SahasraResult<SnapshotResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let selector = normalize_optional_selector(req.selector.as_deref(), "snapshot")?;
            let mut normalized_req = req;
            normalized_req.selector = selector;

            let (canonical_id, enclave_name) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;

            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if !hand.summary.state.is_live() {
                return Err(SahasraError::InvalidStateTransition {
                    from: hand.summary.state,
                    to: HandState::Running,
                });
            }

            Ok(build_snapshot_response(hand, &normalized_req))
        })
    }

    fn console_logs(
        &self,
        hand_id: &HandId,
        query: ConsoleQuery,
    ) -> BoxFuture<'_, SahasraResult<ConsoleLogResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.console_logs_inner(hand_id, query))
    }

    fn network_logs(
        &self,
        hand_id: &HandId,
        query: NetworkQuery,
    ) -> BoxFuture<'_, SahasraResult<NetworkLogResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.network_logs_inner(hand_id, query))
    }

    fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: ScreenshotRequest,
    ) -> BoxFuture<'_, SahasraResult<ScreenshotResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.capture_screenshot_inner(hand_id, req))
    }

    fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: PdfExportRequest,
    ) -> BoxFuture<'_, SahasraResult<PdfExportResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.capture_pdf_inner(hand_id, req))
    }

    fn act(&self, hand_id: &HandId, req: ActRequest) -> BoxFuture<'_, SahasraResult<ActResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.act_inner(hand_id, req))
    }

    fn takeover(
        &self,
        hand_id: &HandId,
        req: TakeoverRequest,
    ) -> BoxFuture<'_, SahasraResult<TakeoverResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.takeover_inner(hand_id, req))
    }

    fn resume(
        &self,
        hand_id: &HandId,
        req: ResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<ResumeResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.resume_inner(hand_id, req))
    }

    fn hibernate_hand(
        &self,
        hand_id: &HandId,
        req: HibernateRequest,
    ) -> BoxFuture<'_, SahasraResult<HibernateResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.hibernate_hand_inner(hand_id, req))
    }

    fn migrate_hand(
        &self,
        hand_id: &HandId,
        req: MigrateRequest,
    ) -> BoxFuture<'_, SahasraResult<MigrationReport>> {
        let hand_id = hand_id.clone();
        Box::pin(self.migrate_hand_inner(hand_id, req))
    }

    fn start_swarm_run(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        Box::pin(async move {
            self.start_swarm_run_inner(req)
                .await
                .map(|resp| resp.status)
        })
    }

    fn start_swarm_run_with_enclaves(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>> {
        Box::pin(self.start_swarm_run_inner(req))
    }

    fn list_swarm_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatus>>> {
        Box::pin(async move {
            self.list_swarm_runs_with_enclaves()
                .await
                .map(|runs| runs.into_iter().map(|resp| resp.status).collect())
        })
    }

    fn list_swarm_runs_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatusResponse>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let runs: Vec<SwarmRunStatusResponse> = {
                let store = self.store.read().await;
                store
                    .swarms
                    .values()
                    .map(|status| SwarmRunStatusResponse {
                        enclaves: store
                            .swarm_enclaves
                            .get(&status.swarm_id)
                            .cloned()
                            .unwrap_or_default(),
                        status: status.clone(),
                    })
                    .collect()
            };
            let all = if runs.is_empty() {
                if let Some(vault) = &self.vault {
                    vault
                        .list_swarm_statuses(1_000)
                        .await?
                        .into_iter()
                        .map(|status| SwarmRunStatusResponse {
                            status,
                            enclaves: Vec::new(),
                        })
                        .collect()
                } else {
                    runs
                }
            } else {
                runs
            };
            Ok(all
                .into_iter()
                .filter(|run| req_auth.allows_all_enclaves(&run.enclaves))
                .collect())
        })
    }

    fn get_swarm_run(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            self.get_swarm_run_with_enclaves(&swarm_id)
                .await
                .map(|resp| resp.status)
        })
    }

    fn get_swarm_run_with_enclaves(
        &self,
        swarm_id: &str,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let found = {
                let store = self.store.read().await;
                store
                    .swarms
                    .get(&swarm_id)
                    .map(|status| SwarmRunStatusResponse {
                        enclaves: store
                            .swarm_enclaves
                            .get(&swarm_id)
                            .cloned()
                            .unwrap_or_default(),
                        status: status.clone(),
                    })
            };
            let resp = if let Some(resp) = found {
                resp
            } else if let Some(vault) = &self.vault
                && let Some(status) = vault.get_swarm_status(&swarm_id).await?
            {
                SwarmRunStatusResponse {
                    status,
                    enclaves: Vec::new(),
                }
            } else {
                return Err(SahasraError::HandNotFound(format!(
                    "swarm run `{swarm_id}`"
                )));
            };
            if !req_auth.allows_all_enclaves(&resp.enclaves) {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to access swarm run `{swarm_id}`",
                    req_auth.auth.principal
                )));
            }
            Ok(resp)
        })
    }

    fn swarm_run_enclaves(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<Vec<String>>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            {
                let store = self.store.read().await;
                if let Some(enclaves) = store.swarm_enclaves.get(&swarm_id) {
                    return Ok(enclaves.clone());
                }
                if store.swarms.contains_key(&swarm_id) {
                    return Ok(Vec::new());
                }
            }
            if let Some(vault) = &self.vault
                && vault.get_swarm_status(&swarm_id).await?.is_some()
            {
                return Ok(Vec::new());
            }
            Err(SahasraError::HandNotFound(format!(
                "swarm run `{swarm_id}`"
            )))
        })
    }

    fn start_dag_run(&self, req: DagRunRequest) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        Box::pin(self.start_dag_run_inner(req))
    }

    fn list_dag_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<DagRunSummary>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_dag_runs()
                .await
                .into_iter()
                .filter(|run| req_auth.allows_all_enclaves(&run.enclaves))
                .collect())
        })
    }

    fn get_dag_run(&self, run_id: &str) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let summary = self.phase456.get_dag_run(&run_id).await?;
            if !req_auth.allows_all_enclaves(&summary.enclaves) {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to access DAG run `{run_id}`",
                    req_auth.auth.principal
                )));
            }
            Ok(summary)
        })
    }

    fn approve_dag_node(
        &self,
        run_id: &str,
        req: DagApproveRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(self.approve_dag_node_inner(run_id, req))
    }

    fn resume_dag_run(
        &self,
        run_id: &str,
        req: DagResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(self.resume_dag_run_inner(run_id, req))
    }

    fn engine_matrix(&self) -> BoxFuture<'_, SahasraResult<EngineMatrixReport>> {
        Box::pin(async move {
            let _auth = self.auth_provider.authenticate(None).await?;
            let chromium_bin = self.current_config_snapshot().chromium_bin;
            Ok(self.phase7.engine_matrix(chromium_bin.as_deref()))
        })
    }

    fn enclave_isolation(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveIsolationReport>> {
        let enclave = enclave.to_owned();
        Box::pin(self.enclave_isolation_inner(enclave))
    }

    fn export_audit(
        &self,
        query: AuditExportQuery,
    ) -> BoxFuture<'_, SahasraResult<AuditExportResponse>> {
        Box::pin(self.export_audit_inner(query))
    }

    fn invoke_api_hand(
        &self,
        req: ApiHandInvokeRequest,
    ) -> BoxFuture<'_, SahasraResult<ApiResponseResult>> {
        Box::pin(self.invoke_api_hand_inner(req))
    }

    fn call_mcp_hand(
        &self,
        req: McpHandCallRequest,
    ) -> BoxFuture<'_, SahasraResult<McpToolCallResult>> {
        Box::pin(self.call_mcp_hand_inner(req))
    }

    fn execute_desktop_action(
        &self,
        req: DesktopHandActionRequest,
    ) -> BoxFuture<'_, SahasraResult<DesktopActionResult>> {
        Box::pin(self.execute_desktop_action_inner(req))
    }

    fn activate_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>> {
        Box::pin(self.activate_license_inner(req))
    }

    fn verify_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseVerifyResponse>> {
        Box::pin(self.verify_license_inner(req))
    }

    fn rbac_status(
        &self,
        auth_header: Option<String>,
    ) -> BoxFuture<'_, SahasraResult<RbacStatusResponse>> {
        Box::pin(self.rbac_status_inner(auth_header))
    }

    fn mint_rbac_token(
        &self,
        req: MintTokenRequest,
    ) -> BoxFuture<'_, SahasraResult<MintTokenResponse>> {
        Box::pin(self.mint_rbac_token_inner(req))
    }

    fn revoke_rbac_token(
        &self,
        token_id: &str,
    ) -> BoxFuture<'_, SahasraResult<RevokeTokenResponse>> {
        let token_id = token_id.to_owned();
        Box::pin(self.revoke_rbac_token_inner(token_id))
    }

    fn rbac_authorize_request(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclave: Option<&str>,
    ) -> SahasraResult<AuthContext> {
        self.phase7
            .rbac()
            .authorize_request(credential, permission, target_enclave)
    }

    fn rbac_authorize_request_with_context(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclaves: &[String],
        caller_source: CallerSource,
    ) -> SahasraResult<RequestAuthContext> {
        self.phase7.rbac().authorize_request_with_context(
            credential,
            permission,
            target_enclaves,
            caller_source,
        )
    }

    fn list_fleet_nodes(&self) -> BoxFuture<'_, SahasraResult<FleetSnapshot>> {
        Box::pin(self.list_fleet_nodes_inner())
    }

    fn register_fleet_node(
        &self,
        req: RegisterFleetNodeRequest,
    ) -> BoxFuture<'_, SahasraResult<CloudNodeSpec>> {
        Box::pin(self.register_fleet_node_inner(req))
    }

    fn delete_fleet_node(
        &self,
        node_id: &str,
    ) -> BoxFuture<'_, SahasraResult<DeleteFleetNodeResponse>> {
        let node_id = node_id.to_owned();
        Box::pin(self.delete_fleet_node_inner(node_id))
    }

    fn plan_fleet_placement(
        &self,
        req: FleetPlanRequest,
    ) -> BoxFuture<'_, SahasraResult<FleetPlacementDecision>> {
        Box::pin(self.plan_fleet_placement_inner(req))
    }

    fn create_multicursor_group(
        &self,
        req: CreateMultiCursorGroupRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorGroupInfo>> {
        Box::pin(self.create_multicursor_group_inner(req))
    }

    fn list_multicursor_groups(&self) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupInfo>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_multicursor_groups_with_enclaves()
                .await
                .into_iter()
                .filter(|(_, enclaves)| req_auth.allows_all_enclaves(enclaves))
                .map(|(info, _)| info)
                .collect())
        })
    }

    fn list_multicursor_groups_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupWithEnclaves>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_multicursor_groups_with_enclaves()
                .await
                .into_iter()
                .filter(|(_, enclaves)| req_auth.allows_all_enclaves(enclaves))
                .collect())
        })
    }

    fn multicursor_group_enclaves(
        &self,
        group_id: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<String>>> {
        let group_id = group_id.to_owned();
        Box::pin(async move { self.phase456.multicursor_group_enclaves(&group_id).await })
    }

    fn broadcast_multicursor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorBroadcastSummary>> {
        let group_id = group_id.to_owned();
        Box::pin(self.broadcast_multicursor_inner(group_id, req))
    }

    fn start_enclave_proxy(
        &self,
        enclave: &str,
        req: StartProxyRequest,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(self.start_enclave_proxy_inner(enclave, req))
    }

    fn stop_enclave_proxy(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(self.stop_enclave_proxy_inner(enclave))
    }

    fn enclave_proxy_status(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            self.phase456.enclave_proxy_status(&enclave).await
        })
    }

    fn list_audit_records(
        &self,
        query: AuditQuery,
    ) -> BoxFuture<'_, SahasraResult<Vec<AuditRecord>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            if let Some(vault) = &self.vault
                && self.vault_owns_audit_sink
            {
                let needs_post_filter = req_auth.is_enclave_scoped()
                    || query.hand_id.is_some()
                    || query.actor.is_some()
                    || query.action.is_some()
                    || query.outcome.is_some()
                    || query.since.is_some();
                let fetch_limit = if needs_post_filter {
                    usize::MAX
                } else {
                    query.limit.unwrap_or(usize::MAX)
                };
                let mut records = vault
                    .list_audit_records(query.enclave.as_deref(), fetch_limit)
                    .await?;
                records.reverse();
                return filter_audit_records(records, &query, &req_auth);
            }

            let records: Vec<AuditRecord> = {
                let store = self.store.read().await;
                store
                    .audit_chain
                    .iter()
                    .map(|entry| entry.record.clone())
                    .collect()
            };
            filter_audit_records(records, &query, &req_auth)
        })
    }

    fn request_shutdown(
        &self,
        req: ShutdownRequest,
    ) -> BoxFuture<'_, SahasraResult<ShutdownResponse>> {
        Box::pin(self.request_shutdown_inner(req))
    }

    fn start_hand_screencast(
        &self,
        hand_id: HandId,
        config: ScreencastConfig,
    ) -> BoxFuture<'_, SahasraResult<mpsc::Receiver<ScreencastWireFrame>>> {
        Box::pin(self.start_hand_screencast_inner(hand_id, config))
    }

    fn send_human_input(
        &self,
        hand_id: HandId,
        req: HumanInputRequest,
    ) -> BoxFuture<'_, SahasraResult<HumanInputResponse>> {
        Box::pin(self.send_human_input_inner(hand_id, req))
    }

    fn governor_status(&self) -> BoxFuture<'_, SahasraResult<RamGovernorStatus>> {
        Box::pin(self.governor_status_inner())
    }

    fn enforce_governor(
        &self,
        req: RamGovernorEnforceRequest,
    ) -> BoxFuture<'_, SahasraResult<RamGovernorEnforceResponse>> {
        Box::pin(self.enforce_governor_inner(req))
    }

    fn check_enclave_url_policy(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        let enclave = enclave.to_owned();
        let url = url.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self
                .check_enclave_access(
                    &req_auth,
                    &enclave,
                    Some(&PolicyAction::Navigate { url: url.clone() }),
                )
                .await?;
            self.enforce_network_url(&enclave, &url, hand_id, &req_auth.auth.principal)
                .await
        })
    }

    fn check_enclave_policy(
        &self,
        enclave: &str,
        action: PolicyAction,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self
                .check_enclave_access(&req_auth, &enclave, Some(&action))
                .await?;
            Ok(())
        })
    }

    fn inject_hand_cookies(
        &self,
        hand_id: &HandId,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let (canonical_id, enclave_name) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;

            let count = cookies.len();
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&canonical_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            for cookie in cookies {
                if let Some(existing) = hand.cookies.iter_mut().find(|c| {
                    c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path
                }) {
                    *existing = cookie;
                } else {
                    hand.cookies.push(cookie);
                }
            }
            hand.summary.updated_at = Utc::now();
            Ok(count)
        })
    }

    fn export_hand_cookies(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let (enclave_name, cookies) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                let cookies = if !hand.cookies.is_empty() {
                    hand.cookies.clone()
                } else if let Some(cp) = &hand.hibernated_checkpoint {
                    cp.cookies.clone()
                } else {
                    Vec::new()
                };
                (hand.summary.enclave.clone(), cookies)
            };
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;
            Ok(cookies)
        })
    }

    fn export_enclave_cookies(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let mut merged: Vec<CookieRecord> = if let Some(vault) = &self.vault {
                load_vault_enclave_cookies(vault, &enclave).await
            } else {
                Vec::new()
            };
            let store = self.store.read().await;
            if let Some(saved) = store.enclave_cookies.get(&enclave) {
                merge_cookies(&mut merged, saved.clone());
            }
            for hand in store.hands.values() {
                if hand.summary.enclave != enclave || hand.summary.state.is_terminal() {
                    continue;
                }
                let source = if !hand.cookies.is_empty() {
                    hand.cookies.as_slice()
                } else if let Some(cp) = &hand.hibernated_checkpoint {
                    cp.cookies.as_slice()
                } else {
                    &[]
                };
                merge_cookies(&mut merged, source.to_vec());
            }
            Ok(merged)
        })
    }

    fn save_enclave_cookies(
        &self,
        enclave: &str,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let target_enclave = if enclave.trim().is_empty() {
                self.current_config_snapshot().default_enclave
            } else {
                enclave
            };
            let _ = self
                .check_enclave_access(&req_auth, &target_enclave, None)
                .await?;
            let saved_count = cookies.len();
            let merged_snapshot = {
                let mut store = self.store.write().await;
                let entry = store
                    .enclave_cookies
                    .entry(target_enclave.clone())
                    .or_default();
                merge_cookies(entry, cookies);
                entry.clone()
            };
            if let Some(vault) = &self.vault {
                save_vault_enclave_cookies(vault, &target_enclave, &merged_snapshot).await?;
            }
            Ok(saved_count)
        })
    }

    fn start_hand_recording(
        &self,
        hand_id: &HandId,
        req: StartScriptRecordingRequest,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            let (canonical_id, enclave) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let status = {
                let mut store = self.store.write().await;
                if !store.hands.contains_key(&canonical_id) {
                    return Err(SahasraError::HandNotFound(hand_id.to_string()));
                }
                let buffer = RecordingBuffer::new(canonical_id.clone(), enclave.clone(), req);
                let status = buffer.status();
                store.recordings.insert(canonical_id.clone(), buffer);
                status
            };
            self.record_audit(AuditRecord::new(
                &enclave,
                Some(canonical_id),
                &auth.principal,
                "hand.record.start",
                "ok",
                serde_json::json!({
                    "ignore_static_assets": status.ignore_static_assets,
                    "max_entries": status.max_entries,
                    "include_hosts": status.include_hosts,
                }),
            ))
            .await?;
            Ok(status)
        })
    }

    fn hand_recording_status(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let (canonical_id, enclave) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let store = self.store.read().await;
            let status = store.recordings.get(&canonical_id).map_or_else(
                || ScriptRecordingStatus::idle(canonical_id.clone()),
                RecordingBuffer::status,
            );
            Ok(status)
        })
    }

    fn stop_hand_recording(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<StoppedRecordingCapture>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let (canonical_id, enclave) = {
                let store = self.store.read().await;
                let canonical_id = resolve_hand_id_in_store(&store, &hand_id)?;
                let hand = store
                    .hands
                    .get(&canonical_id)
                    .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                (canonical_id, hand.summary.enclave.clone())
            };
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let mut store = self.store.write().await;
            let Some(buffer) = store.recordings.remove(&canonical_id) else {
                return Err(SahasraError::InvalidConfig(format!(
                    "hand `{canonical_id}` is not currently recording"
                )));
            };
            Ok(buffer.into_stopped_capture())
        })
    }

    fn reload_config(
        &self,
        config: GlobalConfig,
        enclaves: Vec<EnclaveConfig>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            config.validate()?;
            for enclave in &enclaves {
                enclave.validate()?;
            }
            let loaded_count = enclaves.len();
            *self.config.write().unwrap_or_else(PoisonError::into_inner) = config.clone();
            self.phase7
                .set_allow_live_desktop_mutations(config.allow_live_desktop_mutations);
            self.phase7.set_require_rbac(config.require_rbac);
            for enclave in enclaves {
                self.register_enclave(enclave).await?;
            }
            self.record_audit(AuditRecord::new(
                &config.default_enclave,
                None,
                &auth.principal,
                "system.config.reload",
                "ok",
                serde_json::json!({
                    "max_ram_mb": config.max_ram_mb,
                    "max_concurrent_hands": config.max_concurrent_hands,
                    "default_enclave": config.default_enclave,
                    "overflow_mode": config.overflow_mode,
                    "allow_live_desktop_mutations": config.allow_live_desktop_mutations,
                    "require_rbac": config.require_rbac,
                    "enclaves_loaded": loaded_count,
                }),
            ))
            .await?;
            Ok(loaded_count)
        })
    }

    fn current_config(&self) -> GlobalConfig {
        self.current_config_snapshot()
    }

    fn record_system_audit(
        &self,
        action: String,
        enclave: String,
        metadata: serde_json::Value,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            let target_enclave = if enclave.trim().is_empty() {
                self.current_config_snapshot().default_enclave
            } else {
                enclave
            };
            self.record_audit(AuditRecord::new(
                &target_enclave,
                None,
                &auth.principal,
                &action,
                "ok",
                metadata,
            ))
            .await
        })
    }

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }
}

impl MultiCursorActionExecutor for LocalDaemonBackend {
    fn execute_follower_action<'a>(
        &'a self,
        hand_id: &'a HandId,
        action: &'a SemanticAction,
        jitter_ms: u64,
    ) -> BoxFuture<'a, SahasraResult<MultiCursorFollowerOutcome>> {
        let hand_id = hand_id.clone();
        let action = action.clone();
        Box::pin(self.execute_follower_action_inner(hand_id, action, jitter_ms))
    }
}

fn snapshot_local_governor_state(
    store: &DaemonStore,
) -> (u64, usize, usize, Vec<EvictionCandidate>) {
    let used_mb = store.total_rss_mb();
    let active_hands = store.active_hands_count();
    let mut hibernated_hands = 0usize;
    let mut candidates = Vec::with_capacity(store.hands.len());

    for hand in store.hands.values() {
        if hand.summary.state == HandState::Hibernated {
            hibernated_hands += 1;
        }
        let in_takeover = hand.summary.interaction_mode == InteractionMode::Takeover
            || hand.takeover_token.is_some()
            || (hand.summary.state == HandState::Paused && hand.agent_queue_frozen);
        candidates.push(EvictionCandidate {
            hand_id: hand.summary.hand_id.clone(),
            state: hand.summary.state,
            rss_mb: hand.summary.rss_mb,
            last_active_at: hand.summary.updated_at,
            pinned: false,
            in_takeover,
        });
    }

    (used_mb, active_hands, hibernated_hands, candidates)
}

fn decode_checkpoint_storage(checkpoint: &SessionCheckpoint) -> StorageSnapshot {
    let cookies =
        serde_json::from_value::<Vec<CookieRecord>>(checkpoint.cookies.clone()).unwrap_or_default();
    let local_storage =
        serde_json::from_value::<BTreeMap<String, String>>(checkpoint.local_storage.clone())
            .unwrap_or_default();
    StorageSnapshot {
        url: checkpoint.url.clone(),
        cookies,
        local_storage,
    }
}

fn validate_create_hand_request(req: CreateHandRequest) -> SahasraResult<ValidatedCreateHand> {
    let name = req.name.trim();
    validate_hand_name(name)?;
    EnclaveConfig::default_for(&req.enclave).validate()?;

    let url = if let Some(raw) = req.url {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "hand url must not be empty when provided".to_owned(),
            ));
        }
        Some(trimmed.to_owned())
    } else {
        None
    };

    let engine = req
        .engine
        .unwrap_or_else(|| default_browser_engine(req.engine_mode));
    if !engine.supports_mode(req.engine_mode) {
        return Err(SahasraError::InvalidConfig(format!(
            "engine `{engine}` does not support mode `{}`",
            req.engine_mode
        )));
    }
    Ok(ValidatedCreateHand {
        name: name.to_owned(),
        enclave: req.enclave,
        url,
        engine_mode: req.engine_mode,
        engine,
        interaction_mode: req.interaction_mode,
    })
}

fn resolve_goto_url(req: &NavigateRequest) -> SahasraResult<Option<String>> {
    match req.action {
        NavigateAction::Goto => {
            let Some(url) = req.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) else {
                return Err(SahasraError::InvalidConfig(
                    "navigate action `goto` requires a non-empty `url`".to_owned(),
                ));
            };
            Ok(Some(url.to_owned()))
        }
        NavigateAction::Back | NavigateAction::Forward | NavigateAction::Reload => Ok(None),
    }
}

fn resolve_hand_id_in_store(store: &DaemonStore, raw_id: &HandId) -> SahasraResult<HandId> {
    if store.hands.contains_key(raw_id) {
        return Ok(raw_id.clone());
    }
    let needle = raw_id.as_str().trim();
    if needle.is_empty() || requires_exact_hand() {
        return Err(SahasraError::HandNotFound(raw_id.to_string()));
    }
    let mut matches = store
        .hands
        .values()
        .filter(|hand| hand.summary.state != HandState::Closed && hand.summary.name == needle);
    if let Some(first) = matches.next() {
        if matches.next().is_none() {
            return Ok(first.summary.hand_id.clone());
        }
        return Err(SahasraError::InvalidConfig(format!(
            "ambiguous hand name `{needle}`; specify exact hand_id"
        )));
    }
    Err(SahasraError::HandNotFound(raw_id.to_string()))
}

fn require_inspectable_state(state: HandState) -> SahasraResult<()> {
    if !matches!(state, HandState::Running | HandState::Paused) {
        return Err(SahasraError::InvalidStateTransition {
            from: state,
            to: HandState::Running,
        });
    }
    Ok(())
}

/// The simulator and live browser share policy names. Options on a click or
/// fill cannot grant access to a separately allowlisted action.
pub(crate) fn policy_for_action(action: &ActKind, active_url: &mut Option<String>) -> PolicyAction {
    let name = match action {
        ActKind::Navigate { url } => {
            let url = url.trim().to_owned();
            *active_url = Some(url.clone());
            return PolicyAction::Navigate { url };
        }
        ActKind::Click { .. } | ActKind::PointerClick { .. } => "click",
        ActKind::Drag { .. } => "drag",
        ActKind::Type { .. } => "type",
        ActKind::Fill { .. } | ActKind::FillDigits { .. } => "fill",
        ActKind::Clear { .. } => "clear",
        ActKind::Check { .. } => "check",
        ActKind::Uncheck { .. } => "uncheck",
        ActKind::Focus { .. } => "focus",
        ActKind::DoubleClick { .. } => "double_click",
        ActKind::Key { .. } => "key",
        ActKind::WaitMs { .. } => "wait_ms",
        ActKind::Eval { .. } => "eval",
        ActKind::Hover { .. } => "hover",
        ActKind::Select { .. } => "select",
        ActKind::Scroll { .. } => "scroll",
        ActKind::WaitForText { .. } | ActKind::WaitForValue { .. } => "wait_for_text",
        ActKind::WaitForUrl { .. } => "wait_for_url",
        ActKind::WaitForSelector { .. } => "wait_for_selector",
        ActKind::Upload { .. } => "upload",
    };
    PolicyAction::ExecuteAction {
        action_name: name.to_owned(),
        url: active_url.clone(),
    }
}

pub(crate) fn validate_act_actions(actions: &[ActKind]) -> SahasraResult<()> {
    for action in actions {
        action
            .validate_options()
            .map_err(|msg| SahasraError::InvalidConfig(msg.into()))?;
        validate_act_action(action)?;
    }
    Ok(())
}

fn validate_act_action(action: &ActKind) -> SahasraResult<()> {
    match action {
        ActKind::Navigate { url } if url.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "navigate action requires a non-empty url".to_owned(),
            ));
        }
        ActKind::WaitMs { ms } if *ms > MAX_WAIT_ACTION_MS => {
            return Err(SahasraError::InvalidConfig(format!(
                "wait_ms duration ({ms} ms) exceeds maximum allowed ({MAX_WAIT_ACTION_MS} ms)"
            )));
        }
        ActKind::Key { key } if key.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "key action requires a non-empty key name".to_owned(),
            ));
        }
        ActKind::Key { key } => sahasra_proto::driver::validate_key_action(key)?,
        ActKind::Eval { expression } if expression.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "eval action requires a non-empty expression".to_owned(),
            ));
        }
        ActKind::Hover { handle } if handle.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "hover action requires a non-empty handle".to_owned(),
            ));
        }
        ActKind::Drag {
            handle,
            target_handle,
        } if handle.trim().is_empty() || target_handle.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "drag action requires non-empty source and destination handles".to_owned(),
            ));
        }
        ActKind::Fill { handle, .. }
        | ActKind::Clear { handle }
        | ActKind::Check { handle }
        | ActKind::Uncheck { handle }
        | ActKind::Focus { handle }
        | ActKind::DoubleClick { handle }
            if handle.trim().is_empty() =>
        {
            return Err(SahasraError::InvalidConfig(
                "native form action requires a non-empty handle".to_owned(),
            ));
        }
        ActKind::Select { handle, .. } if handle.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "select action requires a non-empty handle".to_owned(),
            ));
        }
        ActKind::Select { value, .. } if value.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "select action requires a non-empty value".to_owned(),
            ));
        }
        ActKind::Scroll {
            handle: Some(handle),
            ..
        } if handle.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "scroll action handle must not be empty when provided".to_owned(),
            ));
        }
        ActKind::WaitForText { text, .. } if text.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "wait_for_text action requires non-empty text".to_owned(),
            ));
        }
        ActKind::WaitForUrl { pattern, .. } if pattern.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "wait_for_url action requires a non-empty pattern".to_owned(),
            ));
        }
        ActKind::WaitForSelector { selector, .. } if selector.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "wait_for_selector action requires a non-empty selector".to_owned(),
            ));
        }
        ActKind::Upload { handle, .. } if handle.trim().is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "upload action requires a non-empty handle".to_owned(),
            ));
        }
        ActKind::Upload { files, .. } if files.is_empty() => {
            return Err(SahasraError::InvalidConfig(
                "upload action requires at least one file path".to_owned(),
            ));
        }
        ActKind::Upload { files, .. } if files.iter().any(|path| path.trim().is_empty()) => {
            return Err(SahasraError::InvalidConfig(
                "upload action file paths must not be empty".to_owned(),
            ));
        }
        _ => {}
    }
    Ok(())
}

fn normalize_optional_selector(
    selector: Option<&str>,
    context: &str,
) -> SahasraResult<Option<String>> {
    let Some(raw) = selector else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SahasraError::InvalidConfig(format!(
            "{context} selector must not be empty when provided"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

fn normalize_simulated_screenshot_request(
    mut req: ScreenshotRequest,
) -> SahasraResult<ScreenshotRequest> {
    let fmt = req.format.trim().to_ascii_lowercase();
    req.format = match fmt.as_str() {
        "" | "png" => "png".to_owned(),
        "jpeg" | "jpg" => "jpeg".to_owned(),
        "webp" => "webp".to_owned(),
        other => {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported screenshot format `{other}`; expected `png`, `jpeg`, or `webp`"
            )));
        }
    };
    if let Some(quality) = req.quality
        && quality > 100
    {
        return Err(SahasraError::InvalidConfig(format!(
            "screenshot quality must be within 0..=100 (got {quality})"
        )));
    }
    req.selector = normalize_optional_selector(req.selector.as_deref(), "screenshot")?;
    Ok(req)
}

fn validate_pdf_export_request(mut req: PdfExportRequest) -> SahasraResult<PdfExportRequest> {
    if let Some(scale) = req.scale
        && (!scale.is_finite() || !(0.1..=2.0).contains(&scale))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "pdf scale must be finite and within 0.1..=2.0 (got {scale})"
        )));
    }
    if let Some(raw_ranges) = req.page_ranges.as_deref() {
        let trimmed = raw_ranges.trim();
        req.page_ranges = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
    }
    Ok(req)
}

fn normalize_console_level(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "warn" | "warning" => "warning".to_owned(),
        other => other.to_owned(),
    }
}

fn strip_console_call_arg(trimmed: &str, prefix: &str) -> Option<String> {
    let rest = trimmed.strip_prefix(prefix)?.trim();
    let inner = rest
        .strip_suffix(");")
        .or_else(|| rest.strip_suffix(')'))?
        .trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner);
    Some(unquoted.to_owned())
}

fn parse_simulated_eval_console(trimmed: &str, fallback_result: &str) -> (String, String) {
    if let Some(msg) = strip_console_call_arg(trimmed, "console.error(") {
        return ("error".to_owned(), msg);
    }
    if let Some(msg) = strip_console_call_arg(trimmed, "console.warn(") {
        return ("warning".to_owned(), msg);
    }
    if let Some(msg) = strip_console_call_arg(trimmed, "console.info(") {
        return ("info".to_owned(), msg);
    }
    if let Some(msg) = strip_console_call_arg(trimmed, "console.debug(") {
        return ("debug".to_owned(), msg);
    }
    if let Some(msg) = strip_console_call_arg(trimmed, "console.log(") {
        return ("log".to_owned(), msg);
    }
    if trimmed.starts_with("throw ") {
        return ("error".to_owned(), trimmed.to_owned());
    }
    (
        "log".to_owned(),
        format!("eval:{trimmed} => {fallback_result}"),
    )
}

fn current_timestamp_ms() -> u64 {
    u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0)
}

fn require_running_hand<'a>(
    store: &'a DaemonStore,
    hand_id: &HandId,
) -> SahasraResult<&'a HandRecord> {
    let hand = store
        .hands
        .get(hand_id)
        .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
    if hand.summary.state != HandState::Running {
        return Err(SahasraError::InvalidStateTransition {
            from: hand.summary.state,
            to: HandState::Running,
        });
    }
    Ok(hand)
}

fn require_running_hand_mut<'a>(
    store: &'a mut DaemonStore,
    hand_id: &HandId,
) -> SahasraResult<&'a mut HandRecord> {
    let hand = store
        .hands
        .get_mut(hand_id)
        .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
    if hand.summary.state != HandState::Running {
        return Err(SahasraError::InvalidStateTransition {
            from: hand.summary.state,
            to: HandState::Running,
        });
    }
    Ok(hand)
}

const fn default_browser_engine(mode: EngineMode) -> BrowserEngine {
    match mode {
        EngineMode::Full => BrowserEngine::Chromium,
        EngineMode::Eco => BrowserEngine::Obscura,
    }
}

const fn estimated_ram_mb_for(mode: EngineMode) -> u64 {
    match mode {
        EngineMode::Full => FULL_ENGINE_ESTIMATED_RAM_MB,
        EngineMode::Eco => ECO_ENGINE_ESTIMATED_RAM_MB,
    }
}

fn derive_page_title(url: &str, fallback_name: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed == "about:blank" {
        return if fallback_name.trim().is_empty() {
            "New Tab".to_owned()
        } else {
            fallback_name.trim().to_owned()
        };
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let normalized = without_scheme.trim_end_matches('/');
    if normalized.is_empty() {
        trimmed.to_owned()
    } else {
        normalized.to_owned()
    }
}

fn initial_snapshot_nodes(hand_id: &HandId, title: &str) -> Vec<SnapshotNode> {
    vec![
        SnapshotNode {
            handle: format!("@{hand_id}:e1"),
            role: "heading".to_owned(),
            name: title.to_owned(),
            value: None,
            focusable: false,
            states: sahasra_core::AxStates::default(),
        },
        SnapshotNode {
            handle: format!("@{hand_id}:e2"),
            role: "textbox".to_owned(),
            name: "Search".to_owned(),
            value: Some(String::new()),
            focusable: true,
            states: sahasra_core::AxStates::default(),
        },
        SnapshotNode {
            handle: format!("@{hand_id}:e3"),
            role: "button".to_owned(),
            name: "Submit".to_owned(),
            value: None,
            focusable: true,
            states: sahasra_core::AxStates::default(),
        },
    ]
}

fn cursor_event(
    hand_id: &HandId,
    actor: &str,
    node_index: usize,
    target_handle: Option<String>,
    label: Option<String>,
    timestamp: DateTime<Utc>,
) -> DaemonEvent {
    let slot = u32::try_from(node_index).unwrap_or(0).min(16);
    let x = 180.0 + f64::from(slot) * 40.0;
    let y = 140.0 + f64::from(slot) * 32.0;
    DaemonEvent::CursorMoved {
        hand_id: hand_id.clone(),
        actor: actor.to_owned(),
        color_token: "cyan-500".to_owned(),
        x,
        y,
        viewport_width: DEFAULT_VIEWPORT_WIDTH,
        viewport_height: DEFAULT_VIEWPORT_HEIGHT,
        target_handle,
        label,
        timestamp,
    }
}

fn format_snapshot_node(node: &SnapshotNode) -> String {
    let mut out = format!("{} {} {:?}", node.handle, node.role, node.name);
    if let Some(value) = &node.value
        && !value.is_empty()
    {
        let _ = write!(out, " value={value:?}");
    }
    if node.focusable {
        out.push_str(" [focusable]");
    }
    out
}

fn node_matches_simulated_selector(node: &SnapshotNode, selector: &str) -> bool {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with('@') {
        return node.handle == trimmed;
    }
    let needle = trimmed.trim_start_matches(['#', '.']).to_ascii_lowercase();
    let role = node.role.to_ascii_lowercase();
    let name = node.name.to_ascii_lowercase();
    let tag_match = match needle.as_str() {
        "button" => role == "button",
        "input" | "textarea" => role == "textbox" || role == "searchbox",
        "a" => role == "link",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => role == "heading",
        _ => false,
    };
    tag_match || role.contains(&needle) || name.contains(&needle)
}

fn filter_simulated_nodes(nodes: &[SnapshotNode], selector: Option<&str>) -> Vec<SnapshotNode> {
    let Some(sel) = selector.map(str::trim).filter(|s| !s.is_empty()) else {
        return nodes.to_vec();
    };
    nodes
        .iter()
        .filter(|node| node_matches_simulated_selector(node, sel))
        .cloned()
        .collect()
}

fn format_snapshot_header(
    hand_id: &HandId,
    rev: u64,
    url: &str,
    title: &str,
    selector: Option<&str>,
    include_iframes: bool,
) -> String {
    let mut text = format!("[hand={hand_id} rev={rev} url={url:?} title={title:?}");
    if let Some(sel) = selector {
        let _ = write!(text, " selector={sel:?}");
    }
    if include_iframes {
        text.push_str(" iframes=true");
    }
    text.push(']');
    text
}

fn build_snapshot_response(hand: &mut HandRecord, req: &SnapshotRequest) -> SnapshotResponse {
    match req.mode {
        SnapshotMode::Full => build_full_snapshot(hand, req),
        SnapshotMode::Diff => build_diff_snapshot(hand, req),
    }
}

fn build_full_snapshot(hand: &mut HandRecord, req: &SnapshotRequest) -> SnapshotResponse {
    let hand_id = hand.summary.hand_id.clone();
    let rev = hand.summary.snapshot_rev;
    let url = hand.effective_url();
    let title = hand.effective_title();

    let mut nodes = filter_simulated_nodes(&hand.nodes, req.selector.as_deref());
    if let Some(limit) = req.max_nodes {
        nodes.truncate(limit);
    }
    let mut text = format_snapshot_header(
        &hand_id,
        rev,
        &url,
        &title,
        req.selector.as_deref(),
        req.include_iframes,
    );
    for node in &nodes {
        text.push('\n');
        text.push_str(&format_snapshot_node(node));
    }
    hand.last_observed_rev = Some(rev);

    SnapshotResponse {
        hand_id,
        rev,
        url,
        title,
        changed: true,
        mode: SnapshotMode::Full,
        nodes,
        removed_handles: Vec::new(),
        text,
    }
}

fn build_diff_snapshot(hand: &mut HandRecord, req: &SnapshotRequest) -> SnapshotResponse {
    let hand_id = hand.summary.hand_id.clone();
    let rev = hand.summary.snapshot_rev;
    let url = hand.effective_url();
    let title = hand.effective_title();

    let base_rev = req.since_rev.or(hand.last_observed_rev);
    if base_rev == Some(rev) {
        hand.last_observed_rev = Some(rev);
        let mut text = format!("[hand={hand_id} rev={rev} url={url:?} title={title:?}");
        if req.include_iframes {
            text.push_str(" iframes=true");
        }
        text.push_str(" unchanged]");
        return SnapshotResponse {
            hand_id,
            rev,
            url,
            title,
            changed: false,
            mode: SnapshotMode::Diff,
            nodes: Vec::new(),
            removed_handles: Vec::new(),
            text,
        };
    }

    let maybe_prev = base_rev.and_then(|target| {
        hand.snapshot_history
            .iter()
            .find(|entry| entry.rev == target)
            .cloned()
    });
    hand.last_observed_rev = Some(rev);

    let scoped_current = filter_simulated_nodes(&hand.nodes, req.selector.as_deref());
    if let Some(mut prev) = maybe_prev {
        prev.nodes = filter_simulated_nodes(&prev.nodes, req.selector.as_deref());
        diff_against_revision(&hand_id, rev, url, title, &scoped_current, &prev, req)
    } else {
        let mut nodes = scoped_current;
        if let Some(limit) = req.max_nodes {
            nodes.truncate(limit);
        }
        let mut text = format_snapshot_header(
            &hand_id,
            rev,
            &url,
            &title,
            req.selector.as_deref(),
            req.include_iframes,
        );
        for node in &nodes {
            let _ = write!(text, "\n+ {}", format_snapshot_node(node));
        }
        SnapshotResponse {
            hand_id,
            rev,
            url,
            title,
            changed: true,
            mode: SnapshotMode::Diff,
            nodes,
            removed_handles: Vec::new(),
            text,
        }
    }
}

fn diff_against_revision(
    hand_id: &HandId,
    rev: u64,
    url: String,
    title: String,
    current_nodes: &[SnapshotNode],
    prev: &SnapshotRevision,
    req: &SnapshotRequest,
) -> SnapshotResponse {
    let prev_map: HashMap<&str, &SnapshotNode> = prev
        .nodes
        .iter()
        .map(|node| (node.handle.as_str(), node))
        .collect();
    let curr_handles: HashSet<&str> = current_nodes
        .iter()
        .map(|node| node.handle.as_str())
        .collect();

    let mut deltas: Vec<(char, SnapshotNode)> = Vec::new();
    for node in current_nodes {
        match prev_map.get(node.handle.as_str()) {
            None => deltas.push(('+', node.clone())),
            Some(old) if *old != node => deltas.push(('~', node.clone())),
            Some(_) => {}
        }
    }
    if let Some(limit) = req.max_nodes {
        deltas.truncate(limit);
    }

    let removed_handles: Vec<String> = prev
        .nodes
        .iter()
        .filter(|node| !curr_handles.contains(node.handle.as_str()))
        .map(|node| node.handle.clone())
        .collect();

    let meta_changed = prev.url != url || prev.title != title;
    let changed = meta_changed || !deltas.is_empty() || !removed_handles.is_empty();

    let mut text = format!(
        "[hand={hand_id} rev={rev} since={} url={url:?} title={title:?}",
        prev.rev
    );
    if req.include_iframes {
        text.push_str(" iframes=true");
    }
    if changed {
        text.push(']');
    } else {
        text.push_str(" unchanged]");
    }

    for (prefix, node) in &deltas {
        let _ = write!(text, "\n{prefix} {}", format_snapshot_node(node));
    }
    for removed in &removed_handles {
        let _ = write!(text, "\n- {removed}");
    }

    let nodes = deltas.into_iter().map(|(_, node)| node).collect();
    SnapshotResponse {
        hand_id: hand_id.clone(),
        rev,
        url,
        title,
        changed,
        mode: SnapshotMode::Diff,
        nodes,
        removed_handles,
        text,
    }
}

fn validate_swarm_request(req: &SwarmRunRequest) -> SahasraResult<()> {
    if req.concurrency == 0 {
        return Err(SahasraError::InvalidConfig(
            "swarm concurrency must be at least 1".to_owned(),
        ));
    }
    if req.tasks.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "swarm run must define at least one task".to_owned(),
        ));
    }
    EnclaveConfig::default_for(&req.enclave).validate()?;

    let mut seen_ids = HashSet::with_capacity(req.tasks.len());
    for task in &req.tasks {
        if task.id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "swarm task id must not be empty".to_owned(),
            ));
        }
        if !seen_ids.insert(task.id.as_str()) {
            return Err(SahasraError::InvalidConfig(format!(
                "duplicate swarm task id `{}`",
                task.id
            )));
        }
        if task.url.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(format!(
                "swarm task `{}` must specify a non-empty url",
                task.id
            )));
        }
        if let Some(enclave) = &task.enclave {
            EnclaveConfig::default_for(enclave).validate()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sahasra_core::{Edition, ErrorCode, SwarmTaskSpec};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn resume_request_defaults_snapshot_true() -> TestResult {
        let def = ResumeRequest::default();
        assert_eq!(def.human_note, None);
        assert!(def.snapshot);

        let parsed: ResumeRequest = serde_json::from_str("{}")?;
        assert_eq!(parsed, def);

        let custom: ResumeRequest =
            serde_json::from_str(r#"{"human_note":"solved","snapshot":false}"#)?;
        assert_eq!(custom.human_note.as_deref(), Some("solved"));
        assert!(!custom.snapshot);

        let cli_alias: ResumeRequest = serde_json::from_str(r#"{"note":"cli-solved"}"#)?;
        assert_eq!(cli_alias.human_note.as_deref(), Some("cli-solved"));
        assert!(cli_alias.snapshot);
        Ok(())
    }

    #[tokio::test]
    async fn hand_lifecycle_navigate_and_snapshot_diff() -> TestResult {
        let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/test.sock");
        let health = backend.health().await?;
        assert_eq!(health.status, "ok");
        assert_eq!(health.edition, Edition::Community);
        assert_eq!(health.active_hands, 0);
        assert_eq!(health.driver.as_deref(), Some("simulated"));

        let created = backend
            .create_hand(CreateHandRequest {
                name: "smoke".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        assert_eq!(created.hand_id, HandId::new("h1"));
        assert_eq!(created.state, HandState::Running);
        assert!(created.pid.is_some());

        let full = backend
            .snapshot(&created.hand_id, SnapshotRequest::default())
            .await?;
        assert!(full.changed);
        assert_eq!(full.nodes.len(), 3);
        assert_eq!(full.nodes[0].handle, "@h1:e1");

        let diff_same = backend
            .snapshot(
                &created.hand_id,
                SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: None,
                    max_nodes: None,
                    include_text: false,
                    selector: None,
                    include_iframes: false,
                },
            )
            .await?;
        assert!(!diff_same.changed);
        assert!(diff_same.nodes.is_empty());

        let nav = backend
            .navigate(
                &created.hand_id,
                NavigateRequest {
                    url: Some("https://example.com".to_owned()),
                    action: NavigateAction::Goto,
                },
            )
            .await?;
        assert_eq!(nav.url, "https://example.com");
        assert_eq!(nav.snapshot_rev, 2);

        let diff_after_nav = backend
            .snapshot(
                &created.hand_id,
                SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: None,
                    max_nodes: None,
                    include_text: false,
                    selector: None,
                    include_iframes: false,
                },
            )
            .await?;
        assert!(diff_after_nav.changed);
        assert!(diff_after_nav.text.contains("~ @h1:e1"));
        assert!(diff_after_nav.text.contains("+ @h1:e4"));

        let deleted = backend.delete_hand(&created.hand_id).await?;
        assert_eq!(deleted.state, HandState::Closed);
        assert_eq!(deleted.rss_mb, 0);
        assert_eq!(deleted.pid, None);
        Ok(())
    }

    #[tokio::test]
    async fn act_executes_all_kinds_and_rejects_stale_handles() -> TestResult {
        let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/test-act.sock");
        let created = backend
            .create_hand(CreateHandRequest {
                name: "ops".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://example.com".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        let act_res = backend
            .act(
                &created.hand_id,
                ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: "@h1:e2".to_owned(),
                            text: "rust".to_owned(),
                            submit: true,
                        },
                        ActKind::Click {
                            handle: "@h1:e3".to_owned(),
                        },
                        ActKind::Key {
                            key: "Enter".to_owned(),
                        },
                        ActKind::WaitMs { ms: 1 },
                        ActKind::Eval {
                            expression: "document.title".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "1 + 1".to_owned(),
                        },
                    ],
                },
            )
            .await?;
        assert_eq!(act_res.applied, 6);
        assert_eq!(act_res.snapshot_rev, 2);
        assert_eq!(
            act_res.eval_results,
            vec![
                serde_json::json!({
                    "simulated": true,
                    "expression": "document.title",
                }),
                serde_json::json!({
                    "simulated": true,
                    "expression": "1 + 1",
                }),
            ]
        );

        let stale_err = backend
            .act(
                &created.hand_id,
                ActRequest {
                    actions: vec![ActKind::Click {
                        handle: "@h1:e999".to_owned(),
                    }],
                },
            )
            .await
            .err()
            .ok_or("expected stale handle error")?;
        assert_eq!(stale_err.code(), ErrorCode::ProtocolError);
        Ok(())
    }

    #[tokio::test]
    async fn takeover_resume_events_and_audit() -> TestResult {
        let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/test-takeover.sock");
        let mut events = backend.subscribe_events();
        let created = backend
            .create_hand(CreateHandRequest {
                name: "ops".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://example.com".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        let takeover = backend
            .takeover(
                &created.hand_id,
                TakeoverRequest {
                    reason: Some("solve MFA".to_owned()),
                },
            )
            .await?;
        assert_eq!(takeover.state, HandState::Paused);
        assert_eq!(takeover.interaction_mode, InteractionMode::Takeover);
        assert!(takeover.agent_queue_frozen);
        assert!(takeover.zero_restart);
        assert_eq!(takeover.takeover_token, "tk_1");

        let second_takeover = backend
            .takeover(&created.hand_id, TakeoverRequest::default())
            .await
            .err()
            .ok_or("expected 409 on duplicate takeover")?;
        assert_eq!(second_takeover.code(), ErrorCode::InvalidStateTransition);

        let paused_act = backend
            .act(
                &created.hand_id,
                ActRequest {
                    actions: vec![ActKind::Key {
                        key: "Enter".to_owned(),
                    }],
                },
            )
            .await
            .err()
            .ok_or("expected 409 on paused act")?;
        assert_eq!(paused_act.code(), ErrorCode::InvalidStateTransition);

        let resumed = backend
            .resume(
                &created.hand_id,
                ResumeRequest {
                    human_note: Some("MFA solved".to_owned()),
                    snapshot: true,
                },
            )
            .await?;
        assert_eq!(resumed.previous_state, HandState::Paused);
        assert_eq!(resumed.state, HandState::Running);
        assert!(!resumed.agent_queue_frozen);
        assert_eq!(resumed.snapshot_rev, 2);

        let second_resume = backend
            .resume(&created.hand_id, ResumeRequest::default())
            .await
            .err()
            .ok_or("expected 409 on duplicate resume")?;
        assert_eq!(second_resume.code(), ErrorCode::InvalidStateTransition);

        let mut saw_takeover = false;
        while let Ok(evt) = events.try_recv() {
            if matches!(evt, DaemonEvent::TakeoverRequested { .. }) {
                saw_takeover = true;
            }
        }
        assert!(saw_takeover);

        let audit = backend
            .list_audit_records(AuditQuery {
                limit: Some(3),
                enclave: Some("default".to_owned()),
                hand_id: Some("h1".to_owned()),
                ..AuditQuery::default()
            })
            .await?;
        assert_eq!(audit.len(), 3);
        assert!(audit.iter().all(|rec| rec.actor == "local-user"));
        Ok(())
    }

    #[tokio::test]
    async fn swarm_run_and_budget_enforcement() -> TestResult {
        let cfg = GlobalConfig {
            max_concurrent_hands: 1,
            overflow_mode: OverflowMode::CloudOnPressure,
            ..GlobalConfig::default()
        };
        let backend = LocalDaemonBackend::new(cfg, "/tmp/test-budget.sock");

        let _ = backend
            .create_hand(CreateHandRequest {
                name: "first".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        let err = backend
            .create_hand(CreateHandRequest {
                name: "second".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await
            .err()
            .ok_or("expected license required on CloudOnPressure")?;
        assert_eq!(err.code(), ErrorCode::LicenseRequired);

        let status = backend
            .start_swarm_run(SwarmRunRequest {
                concurrency: 2,
                enclave: "default".to_owned(),
                tasks: vec![
                    SwarmTaskSpec {
                        id: "t1".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://example.com".to_owned(),
                        actions: vec![ActKind::WaitMs { ms: 1 }],
                        timeout_secs: Some(10),
                    },
                    SwarmTaskSpec {
                        id: "t2".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://rust-lang.org".to_owned(),
                        actions: vec![ActKind::Eval {
                            expression: "document.title".to_owned(),
                        }],
                        timeout_secs: None,
                    },
                ],
            })
            .await?;
        assert!(status.swarm_id.starts_with("sw-"));
        assert_eq!(status.total, 2);
        assert_eq!(status.completed, 2);
        assert_eq!(status.failed, 0);
        assert_eq!(status.running, 0);

        let fetched = backend.get_swarm_run(&status.swarm_id).await?;
        assert_eq!(fetched, status);
        assert_eq!(backend.list_swarm_runs().await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn vault_net_guard_and_swarm_bridge_integration() -> TestResult {
        let backend =
            LocalDaemonBackend::in_memory_with_vault(GlobalConfig::default(), "/tmp/test-v.sock")
                .await?;
        assert!(backend.vault().is_some());

        let mut strict = EnclaveConfig::default_for("strict");
        strict.network.deny_domains = vec!["blocked.example.test".to_owned()];
        backend.register_enclave(strict).await?;

        let enclaves = backend.list_enclaves().await?;
        assert!(enclaves.iter().any(|cfg| cfg.enclave.name == "default"));
        assert!(enclaves.iter().any(|cfg| cfg.enclave.name == "strict"));

        let created = backend
            .create_hand(CreateHandRequest {
                name: "guarded".to_owned(),
                enclave: "strict".to_owned(),
                url: Some("https://allowed.example.com".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        let nav_err = backend
            .navigate(
                &created.hand_id,
                NavigateRequest {
                    url: Some("https://blocked.example.test/path".to_owned()),
                    action: NavigateAction::Goto,
                },
            )
            .await
            .err()
            .ok_or("expected blocked navigate error")?;
        assert_eq!(nav_err.code(), ErrorCode::NetworkBlocked);

        let act_err = backend
            .act(
                &created.hand_id,
                ActRequest {
                    actions: vec![ActKind::Navigate {
                        url: "https://blocked.example.test/via-act".to_owned(),
                    }],
                },
            )
            .await
            .err()
            .ok_or("expected blocked act navigate error")?;
        assert_eq!(act_err.code(), ErrorCode::NetworkBlocked);

        let swarm = backend
            .start_swarm_run(SwarmRunRequest {
                concurrency: 2,
                enclave: "strict".to_owned(),
                tasks: vec![
                    SwarmTaskSpec {
                        id: "ok-1".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://allowed.example.com/a".to_owned(),
                        actions: Vec::new(),
                        timeout_secs: Some(5),
                    },
                    SwarmTaskSpec {
                        id: "blocked-1".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://blocked.example.test/b".to_owned(),
                        actions: Vec::new(),
                        timeout_secs: Some(5),
                    },
                ],
            })
            .await?;
        assert!(swarm.swarm_id.starts_with("sw-"));
        assert_eq!(swarm.total, 2);
        assert_eq!(swarm.completed, 1);
        assert_eq!(swarm.failed, 1);

        let vault = backend.vault().ok_or("expected attached vault")?;
        assert!(vault.get_hand(&created.hand_id).await?.is_some());
        assert!(
            vault
                .load_hand_checkpoint(&created.hand_id)
                .await?
                .is_some()
        );
        assert!(vault.get_swarm_status(&swarm.swarm_id).await?.is_some());

        let audits = backend
            .list_audit_records(AuditQuery {
                limit: None,
                enclave: Some("strict".to_owned()),
                hand_id: None,
                ..AuditQuery::default()
            })
            .await?;
        assert!(audits.iter().any(|rec| rec.outcome == "block"));
        assert!(audits.iter().any(|rec| rec.action == "swarm.run"));
        Ok(())
    }

    #[tokio::test]
    async fn hibernate_resume_migrate_and_shutdown_roundtrip() -> TestResult {
        let cfg = GlobalConfig {
            max_concurrent_hands: 1,
            ..GlobalConfig::default()
        };
        let backend = LocalDaemonBackend::in_memory_with_vault(cfg, "/tmp/test-p456.sock").await?;

        let created = backend
            .create_hand(CreateHandRequest {
                name: "hib-worker".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://example.com/app".to_owned()),
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(created.engine, BrowserEngine::Obscura);

        // Seed simulated cookies and localStorage to verify checkpoint round-trip.
        {
            let mut store = backend.store.write().await;
            let hand = store
                .hands
                .get_mut(&created.hand_id)
                .ok_or("missing created hand")?;
            hand.cookies.push(CookieRecord {
                name: "sid".to_owned(),
                value: "tok123".to_owned(),
                domain: "example.com".to_owned(),
                path: "/".to_owned(),
                secure: true,
                http_only: true,
                same_site: Some("Lax".to_owned()),
                expires: None,
            });
            hand.local_storage
                .insert("theme".to_owned(), "dark".to_owned());
        }

        // Migrate Eco -> Full preserves URL, cookies, and localStorage.
        let report = backend
            .migrate_hand(
                &created.hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Full,
                    target_engine: None,
                    reason: Some("upgrade to full".to_owned()),
                },
            )
            .await?;
        assert_eq!(report.from_mode, EngineMode::Eco);
        assert_eq!(report.to_mode, EngineMode::Full);
        assert_eq!(report.from_engine, BrowserEngine::Obscura);
        assert_eq!(report.to_engine, BrowserEngine::Chromium);
        assert!(report.url_preserved);
        assert_eq!(report.cookies_migrated, 1);
        assert_eq!(report.local_storage_migrated, 1);
        assert!(!report.dom_state_preserved);

        // Hibernate reclaims active hand slot & RSS.
        let hib = backend
            .hibernate_hand(
                &created.hand_id,
                HibernateRequest {
                    reason: Some("idle".to_owned()),
                },
            )
            .await?;
        assert_eq!(hib.previous_state, HandState::Running);
        assert_eq!(hib.state, HandState::Hibernated);
        assert_eq!(hib.child_processes, 0);
        assert_eq!(hib.rss_mb, 0);
        assert!(hib.checkpoint_saved);
        assert_eq!(hib.cookies_saved, 1);
        assert_eq!(hib.local_storage_keys, 1);

        let health = backend.health().await?;
        assert_eq!(health.active_hands, 0);
        assert_eq!(health.total_rss_mb, 0);

        // Hibernated hand rejects navigate/snapshot/migrate cleanly.
        let snap_err = backend
            .snapshot(&created.hand_id, SnapshotRequest::default())
            .await
            .err()
            .ok_or("expected hibernated snapshot error")?;
        assert_eq!(snap_err.code(), ErrorCode::InvalidStateTransition);

        // Resume wakes from checkpoint via Hibernated -> Starting -> Running.
        let woken = backend
            .resume(&created.hand_id, ResumeRequest::default())
            .await?;
        assert_eq!(woken.previous_state, HandState::Hibernated);
        assert_eq!(woken.state, HandState::Running);
        assert!(woken.restored_from_checkpoint);
        assert_eq!(woken.cookies_restored, 1);
        assert_eq!(woken.local_storage_restored, 1);
        assert_eq!(woken.url.as_deref(), Some("https://example.com/app"));

        let shutdown = backend
            .request_shutdown(ShutdownRequest {
                reason: Some("test done".to_owned()),
                force: false,
            })
            .await?;
        assert!(shutdown.shutting_down);
        assert_eq!(shutdown.closed_hands, 1);
        assert_eq!(backend.health().await?.active_hands, 0);
        Ok(())
    }

    #[tokio::test]
    async fn capture_pdf_validates_scale_bounds_and_finiteness() -> TestResult {
        let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/pdf-scale.sock");
        let hand = backend
            .create_hand(CreateHandRequest {
                name: "pdf-scale".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://example.com".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        for valid_scale in [0.1, 1.0, 2.0] {
            let resp = backend
                .capture_pdf(
                    &hand.hand_id,
                    PdfExportRequest {
                        scale: Some(valid_scale),
                        ..PdfExportRequest::default()
                    },
                )
                .await?;
            assert_eq!(resp.mime_type, "application/pdf");
            assert_eq!(resp.byte_len, SIMULATED_PDF_BYTES.len());
        }

        for invalid_scale in [
            0.09,
            0.0,
            -1.0,
            2.01,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let err = backend
                .capture_pdf(
                    &hand.hand_id,
                    PdfExportRequest {
                        scale: Some(invalid_scale),
                        ..PdfExportRequest::default()
                    },
                )
                .await
                .err()
                .ok_or("expected InvalidConfig for invalid pdf scale")?;
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        // Closed and Hibernated states MUST reject capture_pdf with InvalidStateTransition (409).
        for blocked_state in [HandState::Hibernated, HandState::Closed] {
            if let Some(record) = backend.store.write().await.hands.get_mut(&hand.hand_id) {
                record.summary.state = blocked_state;
            }
            let err = backend
                .capture_pdf(&hand.hand_id, PdfExportRequest::default())
                .await
                .err()
                .ok_or("expected InvalidStateTransition for non-inspectable state")?;
            assert_eq!(err.code(), ErrorCode::InvalidStateTransition);
        }

        Ok(())
    }
}
