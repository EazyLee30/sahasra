//! Scheduled Watch-and-Order, Hybrid Protocol Turbo Dispatch & Human-in-the-Loop
//! Payment Handoff engine for `sahasrad`.
//!
//! Provides daemon-managed countdown (`at` + pre-warming) and condition-watching (`poll`)
//! workflows across four [`ExecutionProfile`] tiers built strictly around
//! **human-in-the-loop safety**:
//!
//! - **`standard_browser`**: low-memory `EngineMode::Eco` watching (~2 MiB) or `At` pre-warming,
//!   automatically upgrading (`Eco -> Full`) to live Chromium on match.
//! - **`turbo_browser`**: pre-warms target page in pooled Full Chromium at `T - prewarm_secs`,
//!   pre-resolves the target action element handle ahead of `T=0`, and dispatches on
//!   server-calibrated `T=0` without an extra navigate/snapshot roundtrip.
//! - **`hybrid_protocol`**: calibrates target HTTP server clock (`Date` header + half-RTT),
//!   maintains a persistent keep-alive HTTP/1.1 connection pool strictly governed by Enclave
//!   `NetPolicyGuard`, optionally polls `protocol_probe` with `ETag`/`If-None-Match` and
//!   `429`/`503` `Retry-After` compliance, fires `protocol_action` directly in single-digit
//!   milliseconds at `T=0` or match, transfers `Set-Cookie` headers and extracted `checkout_url`
//!   into the pre-warmed Full Chromium Hand, and hands off via zero-restart `Takeover`.
//! - **Automatic CAPTCHA / anti-bot guard (FAIL-CLOSED)**: never attempts to solve or bypass
//!   CAPTCHAs, sliders, Turnstile/reCAPTCHA/hCaptcha, or proof-of-work gates. Any detected
//!   challenge (HTTP `403`, `cf-mitigated` / challenge header, or [`DEFAULT_CAPTCHA_GUARD_KEYWORDS`]
//!   in protocol response OR browser DOM) immediately halts in
//!   [`WatchTaskState::WaitingHumanVerification`] via zero-restart `Takeover`.
//! - **Mandatory human payment handoff**: after pre-payment steps finish, the Hand always pauses
//!   in `Takeover` ([`WatchTaskState::WaitingHumanPayment`]) with optional OS desktop notification.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDateTime, Utc};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use sahasra_core::{
    ActKind, ActRequest, CreateHandRequest, EngineMode, HandId, HandState, InteractionMode,
    PolicyAction, SahasraError, SahasraResult, SnapshotMode, SnapshotNode, SnapshotRequest,
    SnapshotResponse, TakeoverRequest, validate_enclave_name,
};
use sahasra_net::{
    EnvProxyHttpsClient, apply_http_proxy_auth_if_needed, build_env_proxy_https_client,
    format_error_chain,
};
use sahasra_proto::CookieRecord;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, RwLock, watch};

use crate::backend::{ControlPlaneBackend, NavigateAction, NavigateRequest, ResumeRequest};
use crate::integrations::NetPolicyGuard;
use crate::phase456::MigrateRequest;
use crate::scripts::{
    ProtocolPipelineSpec, ScriptHandoffAction, ScriptKind, ScriptManager, ScriptRunRequest,
    validate_pipeline_spec, validate_script_name,
};

/// Minimum allowed polling interval (500 ms) to prevent abusive rapid-fire request loops.
pub const MIN_POLL_INTERVAL_MS: u64 = 500;
const DEFAULT_POLL_INTERVAL_MS: u64 = 2_000;
const DEFAULT_PREWARM_SECS: u64 = 15;
const MAX_WAIT_STEP_MS: u64 = 2_000;
const MAX_PROTOCOL_BODY_BYTES: usize = 1024 * 1024;
const PROTOCOL_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CLOCK_CALIBRATION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RETRY_AFTER_SECS: u64 = 300;
const PERSISTENCE_SCHEMA_VERSION: u32 = 1;

/// Default case-insensitive keywords indicating a human verification / CAPTCHA challenge.
pub const DEFAULT_CAPTCHA_GUARD_KEYWORDS: [&str; 10] = [
    "captcha",
    "recaptcha",
    "hcaptcha",
    "turnstile",
    "verify you are human",
    "robot check",
    "验证码",
    "滑块",
    "人机验证",
    "安全验证",
];

type ScheduleHttpClient = EnvProxyHttpsClient<Full<Bytes>>;

const fn default_prewarm_secs() -> u64 {
    DEFAULT_PREWARM_SECS
}

const fn default_poll_interval_ms() -> u64 {
    DEFAULT_POLL_INTERVAL_MS
}

const fn default_true() -> bool {
    true
}

fn default_get_method() -> String {
    "GET".to_owned()
}

fn default_post_method() -> String {
    "POST".to_owned()
}

const fn default_status_min() -> u16 {
    200
}

const fn default_status_max() -> u16 {
    299
}

/// Execution profile controlling how a scheduled task pre-warms and dispatches at trigger time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProfile {
    /// Standard browser schedule using Eco watching or Full pre-warming.
    #[default]
    StandardBrowser,
    /// Pre-warms target page in pooled Full Chromium at `T - prewarm_secs`, pre-resolves the
    /// target action handle ahead of `T=0`, and dispatches on calibrated `T=0` without an extra
    /// navigate/snapshot roundtrip.
    TurboBrowser,
    /// Calibrates target HTTP server clock (`Date` header + half-RTT), pre-warms a persistent
    /// keep-alive HTTP client pool under Enclave `NetPolicyGuard`, optionally polls a structured
    /// HTTP probe (`protocol_probe`) with `ETag`/`If-None-Match`, fires `protocol_action` directly
    /// in single-digit milliseconds, transfers cookies and `checkout_url` into the pre-warmed Full
    /// Chromium Hand, and hands off via `Takeover`.
    HybridProtocol,
    /// Zero-browser script or multi-step protocol pipeline profile: consumes 0 Chromium processes
    /// during `Scheduled` / `Watching` phases, supports server-clock calibration and
    /// `protocol_probe`, executes via [`ScriptManager`] at trigger time, and materializes a browser
    /// Hand only when `HandoffPayment` or `HaltVerification` requires human takeover.
    ScriptPipeline,
}

/// Declarative HTTP probe configuration used by [`ExecutionProfile::HybridProtocol`] during `Poll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolProbeSpec {
    pub url: String,
    #[serde(default = "default_get_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_contains: Option<String>,
    #[serde(default = "default_true")]
    pub respect_etag: bool,
}

/// Declarative pre-validated HTTP action dispatched at `T=0` or probe match by
/// [`ExecutionProfile::HybridProtocol`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolActionSpec {
    pub url: String,
    #[serde(default = "default_post_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_checkout_url_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_order_id_json_path: Option<String>,
    #[serde(default = "default_status_min")]
    pub expected_status_min: u16,
    #[serde(default = "default_status_max")]
    pub expected_status_max: u16,
}

/// Measured HTTP target server clock offset and round-trip latency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerClockCalibration {
    /// Target server clock minus local clock in milliseconds (`None` if no `Date` header).
    pub clock_offset_ms: Option<i64>,
    /// Measured HTTP probe round-trip time in milliseconds.
    pub probe_rtt_ms: u64,
}

/// Trigger strategy controlling when a scheduled watch-and-order task fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchTrigger {
    /// Fires at an exact UTC timestamp, optionally pre-warming a Full Hand `prewarm_secs` earlier.
    At {
        run_at: DateTime<Utc>,
        #[serde(default = "default_prewarm_secs")]
        prewarm_secs: u64,
    },
    /// Periodically inspects the target URL until [`WatchCondition`] matches.
    Poll {
        #[serde(default = "default_poll_interval_ms")]
        interval_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_attempts: Option<u32>,
        #[serde(default)]
        watch_mode: EngineMode,
        #[serde(default)]
        condition: WatchCondition,
    },
}

/// Availability / stock / UI condition evaluated against a live page snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchCondition {
    /// Matches immediately (default for countdown `At` triggers).
    #[default]
    Always,
    /// Matches when `needle` appears in the page title, URL, or compact AXTree text.
    TextContains {
        needle: String,
        #[serde(default)]
        case_sensitive: bool,
    },
    /// Matches when `needle` is NO LONGER present (e.g. `"Out of Stock"` / `"已售罄"` disappears).
    TextAbsent {
        needle: String,
        #[serde(default)]
        case_sensitive: bool,
    },
    /// Matches when an interactive AXTree element matching `name_contains` (and optional `role`) appears.
    ElementPresent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        name_contains: String,
    },
}

/// Declarative pre-payment automation step executed after the trigger fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchActionStep {
    /// Navigates the Hand to an explicit URL.
    Navigate { url: String },
    /// Finds a visible element whose accessible name contains `name_contains` and clicks it.
    ClickText {
        name_contains: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    /// Finds an input/textbox whose accessible name contains `name_contains` and types `text`.
    TypeInto {
        name_contains: String,
        text: String,
        #[serde(default)]
        submit: bool,
    },
    /// Dispatches a keyboard key press (e.g. `"Enter"`).
    PressKey { key: String },
    /// Sleeps up to `2_000 ms` between UI transitions.
    WaitMs { ms: u64 },
}

/// Mandatory human-in-the-loop pause posture reached once pre-payment actions finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HumanHandoffMode {
    /// Pause in Focus Takeover and alert the user to inspect & complete payment manually.
    #[default]
    WaitForHumanPayment,
    /// Pause in Focus Takeover for general human inspection/confirmation.
    WaitForHumanReview,
}

/// Lifecycle state of a scheduled watch-and-order task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchTaskState {
    /// Waiting for an `At` trigger countdown to reach its pre-warm window.
    Scheduled,
    /// Pre-warming a Full Chromium Hand ahead of the target launch timestamp.
    Prewarming,
    /// Actively polling the target URL waiting for [`WatchCondition`] or protocol probe to match.
    Watching,
    /// Condition matched / launch time reached; running pre-payment actions.
    Executing,
    /// CAPTCHA or human verification challenge detected; halted in Takeover for human action.
    WaitingHumanVerification,
    /// Checkout / order stage reached; paused in Takeover waiting for human payment.
    WaitingHumanPayment,
    /// Human confirmed completion of the workflow.
    Completed,
    /// Cancelled by the user or daemon shutdown.
    Cancelled,
    /// Terminated with an unrecoverable error.
    Failed,
}

impl WatchTaskState {
    /// Returns `true` when the task has reached a terminal state.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }

    /// Returns `true` when the task represents active human-attended or in-flight work that
    /// should defer disruptive daemon swaps.
    pub const fn is_busy_work(self) -> bool {
        matches!(
            self,
            Self::WaitingHumanPayment | Self::WaitingHumanVerification | Self::Executing
        )
    }
}

/// Request payload for `POST /v1/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateScheduleRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_hand_id: Option<HandId>,
    pub trigger: WatchTrigger,
    #[serde(default)]
    pub pre_payment_actions: Vec<WatchActionStep>,
    #[serde(default)]
    pub handoff_mode: HumanHandoffMode,
    #[serde(default = "default_true")]
    pub notify_desktop: bool,
    #[serde(default)]
    pub captcha_guard_keywords: Vec<String>,
    #[serde(default)]
    pub execution_profile: ExecutionProfile,
    #[serde(default)]
    pub calibrate_server_clock: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_probe: Option<ProtocolProbeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_action: Option<ProtocolActionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_pipeline: Option<ProtocolPipelineSpec>,
    #[serde(default)]
    pub script_vars: BTreeMap<String, String>,
}

/// Request payload for `POST /v1/schedules/{id}/complete`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompleteScheduleRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When `true` on a `WaitingHumanVerification` task, resumes the Hand and finishes
    /// remaining pre-payment actions up to `WaitingHumanPayment`.
    #[serde(default)]
    pub resume_after_verification: bool,
}

/// Status snapshot returned by `/v1/schedules*` endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleTaskSummary {
    pub schedule_id: String,
    pub name: String,
    pub enclave: String,
    pub url: String,
    pub state: WatchTaskState,
    pub trigger: WatchTrigger,
    pub handoff_mode: HumanHandoffMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<HandId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_token: Option<String>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub countdown_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub notify_desktop: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub execution_profile: ExecutionProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_offset_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_rtt_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dispatch_latency_ms: Option<u64>,
    /// Same dispatch interval as `trigger_dispatch_latency_ms`, truncated to microseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dispatch_latency_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default)]
    pub persisted: bool,
}

impl ScheduleTaskSummary {
    fn record_dispatch_latency(&mut self, elapsed: Option<Duration>) {
        self.trigger_dispatch_latency_ms =
            elapsed.map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX));
        self.trigger_dispatch_latency_us =
            elapsed.and_then(|duration| u64::try_from(duration.as_micros()).ok());
    }
}

/// Response payload for `DELETE /v1/schedules/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelScheduleResponse {
    pub cancelled: bool,
    pub schedule_id: String,
}

struct ManagedScheduleEntry {
    spec: ValidatedScheduleSpec,
    summary: RwLock<ScheduleTaskSummary>,
    next_action_index: RwLock<usize>,
    pre_resolved_handle_id: RwLock<Option<String>>,
    cancel_tx: watch::Sender<bool>,
    trigger_now: Arc<Notify>,
    resume_notify: Arc<Notify>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ValidatedScheduleSpec {
    name: String,
    enclave: String,
    url: String,
    existing_hand_id: Option<HandId>,
    trigger: WatchTrigger,
    pre_payment_actions: Vec<WatchActionStep>,
    handoff_mode: HumanHandoffMode,
    notify_desktop: bool,
    captcha_guard_keywords: Vec<String>,
    #[serde(default)]
    execution_profile: ExecutionProfile,
    #[serde(default)]
    calibrate_server_clock: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol_probe: Option<ProtocolProbeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol_action: Option<ProtocolActionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    script_pipeline: Option<ProtocolPipelineSpec>,
    #[serde(default)]
    script_vars: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedScheduleRecord {
    schedule_id: String,
    spec: ValidatedScheduleSpec,
    summary: ScheduleTaskSummary,
    #[serde(default)]
    next_action_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSchedulesFile {
    version: u32,
    next_seq: u64,
    tasks: Vec<PersistedScheduleRecord>,
}

struct ScheduleRuntimeCtx {
    backend: Arc<dyn ControlPlaneBackend>,
    scripts: Arc<ScriptManager>,
    http_client: ScheduleHttpClient,
    tasks: Arc<RwLock<BTreeMap<String, Arc<ManagedScheduleEntry>>>>,
    next_seq: Arc<AtomicU64>,
    state_path: Option<PathBuf>,
    persist_lock: Arc<Mutex<()>>,
}

impl ScheduleRuntimeCtx {
    async fn persist_best_effort(&self) {
        if let Err(err) = persist_schedules_to_disk(
            self.state_path.as_deref(),
            &self.tasks,
            &self.next_seq,
            &self.persist_lock,
        )
        .await
        {
            tracing::warn!(error = %err, "failed to persist schedules state to disk");
        }
    }
}

/// Daemon-wide supervisor managing active scheduled watch-and-order background tasks.
pub struct ScheduleManager {
    backend: Arc<dyn ControlPlaneBackend>,
    scripts: Arc<ScriptManager>,
    http_client: ScheduleHttpClient,
    next_seq: Arc<AtomicU64>,
    tasks: Arc<RwLock<BTreeMap<String, Arc<ManagedScheduleEntry>>>>,
    state_path: Option<PathBuf>,
    persist_lock: Arc<Mutex<()>>,
}

impl std::fmt::Debug for ScheduleManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleManager")
            .field("next_seq", &self.next_seq.load(Ordering::Relaxed))
            .field("state_path", &self.state_path)
            .finish_non_exhaustive()
    }
}

impl ScheduleManager {
    /// Creates a new in-memory [`ScheduleManager`] bound to the given [`ControlPlaneBackend`].
    pub fn new(backend: Arc<dyn ControlPlaneBackend>) -> Self {
        Self::build(backend, None)
    }

    /// Creates a disk-persisted [`ScheduleManager`] that atomically saves non-terminal schedule
    /// state to `state_path` for hot-upgrade and daemon-restart rehydration.
    pub fn with_state_path(backend: Arc<dyn ControlPlaneBackend>, state_path: PathBuf) -> Self {
        Self::build(backend, Some(state_path))
    }

    fn build(backend: Arc<dyn ControlPlaneBackend>, state_path: Option<PathBuf>) -> Self {
        let http_client = build_keepalive_http_client();
        let scripts_dir = state_path.as_deref().and_then(Path::parent).map_or_else(
            || std::env::temp_dir().join(format!("sahasra-scripts-{}", std::process::id())),
            |parent| parent.join("scripts"),
        );
        let scripts = Arc::new(ScriptManager::new(Arc::clone(&backend), scripts_dir));
        Self {
            backend,
            scripts,
            http_client,
            next_seq: Arc::new(AtomicU64::new(0)),
            tasks: Arc::new(RwLock::new(BTreeMap::new())),
            state_path,
            persist_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Attaches a shared [`ScriptManager`] used by [`ExecutionProfile::ScriptPipeline`] schedules.
    pub fn with_scripts(mut self, scripts: Arc<ScriptManager>) -> Self {
        self.scripts = scripts;
        self
    }

    /// Returns the configured schedule persistence file path, if enabled.
    pub fn state_path(&self) -> Option<&Path> {
        self.state_path.as_deref()
    }

    fn runtime_ctx(&self) -> Arc<ScheduleRuntimeCtx> {
        Arc::new(ScheduleRuntimeCtx {
            backend: Arc::clone(&self.backend),
            scripts: Arc::clone(&self.scripts),
            http_client: self.http_client.clone(),
            tasks: Arc::clone(&self.tasks),
            next_seq: Arc::clone(&self.next_seq),
            state_path: self.state_path.clone(),
            persist_lock: Arc::clone(&self.persist_lock),
        })
    }

    /// Atomically persists all non-terminal schedule tasks to the configured `state_path`.
    pub async fn persist_state(&self) -> SahasraResult<()> {
        persist_schedules_to_disk(
            self.state_path.as_deref(),
            &self.tasks,
            &self.next_seq,
            &self.persist_lock,
        )
        .await
    }

    /// Rehydrates persisted non-terminal schedule tasks from disk on daemon startup.
    ///
    /// Returns the number of tasks restored and re-attached to live supervisor loops.
    pub async fn rehydrate_from_disk(&self) -> SahasraResult<usize> {
        let Some(path) = self.state_path.as_deref() else {
            return Ok(0);
        };
        if !path.exists() {
            return Ok(0);
        }

        let raw = tokio::fs::read_to_string(path).await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to read persisted schedules from `{}`: {err}",
                path.display()
            ))
        })?;
        let persisted: PersistedSchedulesFile = serde_json::from_str(&raw).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to parse persisted schedules `{}`: {err}",
                path.display()
            ))
        })?;

        let _ = self
            .next_seq
            .fetch_max(persisted.next_seq, Ordering::SeqCst);

        let mut rehydrated = 0usize;
        for record in persisted.tasks {
            if record.summary.state.is_terminal() {
                continue;
            }
            let mut summary = record.summary;
            summary.persisted = true;
            let state_before = summary.state;
            let schedule_id = record.schedule_id;

            let (cancel_tx, cancel_rx) = watch::channel(false);
            let entry = Arc::new(ManagedScheduleEntry {
                spec: record.spec,
                summary: RwLock::new(summary),
                next_action_index: RwLock::new(record.next_action_index),
                pre_resolved_handle_id: RwLock::new(None),
                cancel_tx,
                trigger_now: Arc::new(Notify::new()),
                resume_notify: Arc::new(Notify::new()),
            });

            {
                let mut tasks = self.tasks.write().await;
                if tasks.contains_key(&schedule_id) {
                    continue;
                }
                tasks.insert(schedule_id, Arc::clone(&entry));
            }

            let ctx = self.runtime_ctx();
            match state_before {
                WatchTaskState::WaitingHumanVerification => {
                    tokio::spawn(async move {
                        resume_rehydrated_verification_waiter(ctx, entry, cancel_rx).await;
                    });
                }
                WatchTaskState::Scheduled
                | WatchTaskState::Prewarming
                | WatchTaskState::Watching
                | WatchTaskState::Executing => {
                    tokio::spawn(async move {
                        run_schedule_lifecycle(ctx, entry, cancel_rx).await;
                    });
                }
                WatchTaskState::WaitingHumanPayment
                | WatchTaskState::Completed
                | WatchTaskState::Cancelled
                | WatchTaskState::Failed => {}
            }
            rehydrated += 1;
        }

        Ok(rehydrated)
    }

    /// Validates, registers, persists (when disk-backed), and spawns a new scheduled task.
    pub async fn create_schedule(
        &self,
        req: CreateScheduleRequest,
    ) -> SahasraResult<ScheduleTaskSummary> {
        let mut spec = validate_schedule_request(req)?;
        self.backend
            .check_enclave_policy(&spec.enclave, PolicyAction::CreateHand)
            .await?;
        if let Some(ref existing_id) = spec.existing_hand_id {
            let hand = self.backend.get_hand(existing_id).await?;
            if hand.enclave != spec.enclave {
                return Err(SahasraError::PolicyDenied(format!(
                    "existing hand `{}` belongs to enclave `{}` and cannot be bound to schedule enclave `{}`",
                    hand.hand_id, hand.enclave, spec.enclave
                )));
            }
            spec.existing_hand_id = Some(hand.hand_id);
        }
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let schedule_id = format!("sch-{seq}");
        let now = Utc::now();

        let initial_state = match &spec.trigger {
            WatchTrigger::At { .. } => WatchTaskState::Scheduled,
            WatchTrigger::Poll { .. } => WatchTaskState::Watching,
        };
        let countdown_secs = compute_countdown_secs(&spec.trigger, initial_state, now);
        let persisted = self.state_path.is_some();

        let initial_summary = ScheduleTaskSummary {
            schedule_id: schedule_id.clone(),
            name: spec.name.clone(),
            enclave: spec.enclave.clone(),
            url: spec.url.clone(),
            state: initial_state,
            trigger: spec.trigger.clone(),
            handoff_mode: spec.handoff_mode,
            hand_id: spec.existing_hand_id.clone(),
            takeover_token: None,
            attempts: 0,
            countdown_secs,
            last_title: None,
            last_message: Some("schedule created".to_owned()),
            error: None,
            notify_desktop: spec.notify_desktop,
            created_at: now,
            updated_at: now,
            execution_profile: spec.execution_profile,
            clock_offset_ms: None,
            probe_rtt_ms: None,
            trigger_dispatch_latency_ms: None,
            trigger_dispatch_latency_us: None,
            checkout_url: None,
            order_id: None,
            persisted,
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let entry = Arc::new(ManagedScheduleEntry {
            spec,
            summary: RwLock::new(initial_summary.clone()),
            next_action_index: RwLock::new(0),
            pre_resolved_handle_id: RwLock::new(None),
            cancel_tx,
            trigger_now: Arc::new(Notify::new()),
            resume_notify: Arc::new(Notify::new()),
        });

        {
            let mut tasks = self.tasks.write().await;
            tasks.insert(schedule_id, Arc::clone(&entry));
        }

        self.persist_state().await?;

        let ctx = self.runtime_ctx();
        tokio::spawn(async move {
            run_schedule_lifecycle(ctx, entry, cancel_rx).await;
        });

        Ok(initial_summary)
    }

    /// Lists all scheduled watch-and-order tasks with freshly computed countdowns.
    pub async fn list_schedules(&self) -> Vec<ScheduleTaskSummary> {
        let entries: Vec<Arc<ManagedScheduleEntry>> = {
            let tasks = self.tasks.read().await;
            tasks.values().cloned().collect()
        };
        let now = Utc::now();
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut summary = entry.summary.read().await.clone();
            summary.countdown_secs = compute_countdown_secs(&summary.trigger, summary.state, now);
            out.push(summary);
        }
        out
    }

    /// Returns the number of active tasks in busy states (`WaitingHumanPayment`,
    /// `WaitingHumanVerification`, or `Executing`) for OTA idle-swap guarding.
    pub async fn busy_task_count(&self) -> usize {
        let entries: Vec<Arc<ManagedScheduleEntry>> = {
            let tasks = self.tasks.read().await;
            tasks.values().cloned().collect()
        };
        let mut busy = 0usize;
        for entry in entries {
            if entry.summary.read().await.state.is_busy_work() {
                busy += 1;
            }
        }
        busy
    }

    /// Returns the live status of a single scheduled task by ID.
    pub async fn get_schedule(&self, schedule_id: &str) -> SahasraResult<ScheduleTaskSummary> {
        let entry = self.find_entry(schedule_id).await?;
        let mut summary = entry.summary.read().await.clone();
        summary.countdown_secs =
            compute_countdown_secs(&summary.trigger, summary.state, Utc::now());
        Ok(summary)
    }

    /// Manually triggers a waiting `Scheduled` or `Watching` task immediately.
    pub async fn trigger_schedule(&self, schedule_id: &str) -> SahasraResult<ScheduleTaskSummary> {
        let entry = self.find_entry(schedule_id).await?;
        {
            let mut summary = entry.summary.write().await;
            if summary.state.is_terminal() {
                return Err(SahasraError::InvalidConfig(format!(
                    "cannot trigger schedule `{schedule_id}` in terminal state `{:?}`",
                    summary.state
                )));
            }
            summary.last_message = Some("manual trigger requested".to_owned());
            summary.updated_at = Utc::now();
        }
        entry.trigger_now.notify_one();
        self.get_schedule(schedule_id).await
    }

    /// Marks a human-paused task completed, or resumes execution after manual verification.
    pub async fn complete_schedule(
        &self,
        schedule_id: &str,
        req: CompleteScheduleRequest,
    ) -> SahasraResult<ScheduleTaskSummary> {
        let entry = self.find_entry(schedule_id).await?;
        let (state, hand_id) = {
            let summary = entry.summary.read().await;
            (summary.state, summary.hand_id.clone())
        };

        if state == WatchTaskState::WaitingHumanVerification && req.resume_after_verification {
            if let Some(hid) = hand_id {
                let _ = self
                    .backend
                    .resume(
                        &hid,
                        ResumeRequest {
                            human_note: req
                                .note
                                .or_else(|| Some("human completed verification".to_owned())),
                            snapshot: true,
                        },
                    )
                    .await?;
            }
            {
                let mut summary = entry.summary.write().await;
                summary.state = WatchTaskState::Executing;
                summary.takeover_token = None;
                summary.last_message =
                    Some("human verification complete; resuming pre-payment steps".to_owned());
                summary.updated_at = Utc::now();
            }
            entry.resume_notify.notify_one();
            self.persist_state().await?;
            return self.get_schedule(schedule_id).await;
        }

        let _ = entry.cancel_tx.send(true);
        {
            let mut summary = entry.summary.write().await;
            summary.state = WatchTaskState::Completed;
            summary.countdown_secs = None;
            summary.last_message = Some(
                req.note
                    .unwrap_or_else(|| "completed by human operator".to_owned()),
            );
            summary.updated_at = Utc::now();
        }
        self.persist_state().await?;
        self.get_schedule(schedule_id).await
    }

    /// Cancels a scheduled task and stops its background supervisor loop.
    pub async fn cancel_schedule(
        &self,
        schedule_id: &str,
    ) -> SahasraResult<CancelScheduleResponse> {
        let removed = {
            let mut tasks = self.tasks.write().await;
            tasks.remove(schedule_id)
        };
        let Some(entry) = removed else {
            return Err(SahasraError::InvalidConfig(format!(
                "schedule `{schedule_id}` not found"
            )));
        };
        let _ = entry.cancel_tx.send(true);
        {
            let mut summary = entry.summary.write().await;
            if !summary.state.is_terminal() {
                summary.state = WatchTaskState::Cancelled;
                summary.countdown_secs = None;
                summary.last_message = Some("cancelled by user".to_owned());
                summary.updated_at = Utc::now();
            }
        }
        self.persist_state().await?;
        Ok(CancelScheduleResponse {
            cancelled: true,
            schedule_id: schedule_id.to_owned(),
        })
    }

    /// Cancels all active background schedules cleanly during daemon shutdown.
    pub async fn cancel_all(&self) {
        let entries: Vec<Arc<ManagedScheduleEntry>> = {
            let tasks = self.tasks.read().await;
            tasks.values().cloned().collect()
        };
        for entry in entries {
            let _ = entry.cancel_tx.send(true);
        }
    }

    async fn find_entry(&self, schedule_id: &str) -> SahasraResult<Arc<ManagedScheduleEntry>> {
        let trimmed = schedule_id.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "schedule_id must not be empty".to_owned(),
            ));
        }
        let tasks = self.tasks.read().await;
        tasks
            .get(trimmed)
            .cloned()
            .ok_or_else(|| SahasraError::InvalidConfig(format!("schedule `{trimmed}` not found")))
    }
}

fn build_keepalive_http_client() -> ScheduleHttpClient {
    build_env_proxy_https_client()
}

async fn persist_schedules_to_disk(
    state_path: Option<&Path>,
    tasks_lock: &RwLock<BTreeMap<String, Arc<ManagedScheduleEntry>>>,
    next_seq: &AtomicU64,
    persist_lock: &Mutex<()>,
) -> SahasraResult<()> {
    let Some(path) = state_path else {
        return Ok(());
    };

    let _persist_guard = persist_lock.lock().await;

    let entries: Vec<(String, Arc<ManagedScheduleEntry>)> = {
        let guard = tasks_lock.read().await;
        guard
            .iter()
            .map(|(id, entry)| (id.clone(), Arc::clone(entry)))
            .collect()
    };

    let mut records = Vec::with_capacity(entries.len());
    for (schedule_id, entry) in entries {
        let summary = entry.summary.read().await.clone();
        if summary.state.is_terminal() {
            continue;
        }
        let next_action_index = *entry.next_action_index.read().await;
        records.push(PersistedScheduleRecord {
            schedule_id,
            spec: entry.spec.clone(),
            summary,
            next_action_index,
        });
    }

    let payload = PersistedSchedulesFile {
        version: PERSISTENCE_SCHEMA_VERSION,
        next_seq: next_seq.load(Ordering::SeqCst),
        tasks: records,
    };
    let encoded = serde_json::to_vec_pretty(&payload).map_err(|err| {
        SahasraError::Internal(format!("failed to serialize schedules state: {err}"))
    })?;

    let target = path.to_path_buf();
    tokio::task::spawn_blocking(move || atomic_write_bytes(&target, &encoded))
        .await
        .map_err(|err| {
            SahasraError::Internal(format!("schedule persistence join error: {err}"))
        })??;
    Ok(())
}

static NEXT_ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> SahasraResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create schedule state directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }

    let tmp_seq = NEXT_ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.tmp.{}.{tmp_seq}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("schedules_state.json"),
        std::process::id(),
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut file = fs::File::create(&tmp_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create temporary schedule state `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    if let Err(err) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(SahasraError::Internal(format!(
            "failed to write temporary schedule state `{}`: {err}",
            tmp_path.display()
        )));
    }
    if let Err(err) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(SahasraError::Internal(format!(
            "failed to sync temporary schedule state `{}`: {err}",
            tmp_path.display()
        )));
    }
    drop(file);

    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        SahasraError::Internal(format!(
            "failed to atomically rename `{}` to `{}`: {err}",
            tmp_path.display(),
            path.display()
        ))
    })?;
    Ok(())
}

fn validate_schedule_request(req: CreateScheduleRequest) -> SahasraResult<ValidatedScheduleSpec> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "schedule name must not be empty".to_owned(),
        ));
    }
    let url = req.url.trim();
    validate_http_url("schedule url", url)?;

    let enclave = req
        .enclave
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();
    validate_enclave_name(&enclave)?;

    if let WatchTrigger::Poll {
        interval_ms,
        ref condition,
        ..
    } = req.trigger
    {
        if interval_ms < MIN_POLL_INTERVAL_MS {
            return Err(SahasraError::InvalidConfig(format!(
                "poll interval_ms must be >= {MIN_POLL_INTERVAL_MS} ms (got {interval_ms} ms)"
            )));
        }
        validate_condition(condition)?;
    }

    if let Some(ref probe) = req.protocol_probe {
        validate_http_url("protocol_probe.url", probe.url.trim())?;
        validate_http_method("protocol_probe.method", probe.method.trim())?;
    }

    if let Some(ref action) = req.protocol_action {
        validate_http_url("protocol_action.url", action.url.trim())?;
        validate_http_method("protocol_action.method", action.method.trim())?;
        if action.expected_status_min < 100
            || action.expected_status_max > 599
            || action.expected_status_min > action.expected_status_max
        {
            return Err(SahasraError::InvalidConfig(format!(
                "invalid protocol_action expected status range {}..={}",
                action.expected_status_min, action.expected_status_max
            )));
        }
    }

    let script_name = validate_schedule_script_fields(
        req.execution_profile,
        req.script_name.as_deref(),
        req.script_pipeline.as_ref(),
    )?;

    let captcha_guard_keywords = if req.captcha_guard_keywords.is_empty() {
        DEFAULT_CAPTCHA_GUARD_KEYWORDS
            .iter()
            .map(|kw| (*kw).to_owned())
            .collect()
    } else {
        req.captcha_guard_keywords
            .into_iter()
            .map(|kw| kw.trim().to_owned())
            .filter(|kw| !kw.is_empty())
            .collect()
    };

    let calibrate_server_clock = req.calibrate_server_clock
        || (matches!(
            req.execution_profile,
            ExecutionProfile::HybridProtocol | ExecutionProfile::ScriptPipeline
        ) && matches!(req.trigger, WatchTrigger::At { .. }));

    Ok(ValidatedScheduleSpec {
        name: name.to_owned(),
        enclave,
        url: url.to_owned(),
        existing_hand_id: req.existing_hand_id,
        trigger: req.trigger,
        pre_payment_actions: req.pre_payment_actions,
        handoff_mode: req.handoff_mode,
        notify_desktop: req.notify_desktop,
        captcha_guard_keywords,
        execution_profile: req.execution_profile,
        calibrate_server_clock,
        protocol_probe: req.protocol_probe,
        protocol_action: req.protocol_action,
        script_name,
        script_pipeline: req.script_pipeline,
        script_vars: req.script_vars,
    })
}

fn validate_schedule_script_fields(
    profile: ExecutionProfile,
    raw_name: Option<&str>,
    pipeline: Option<&ProtocolPipelineSpec>,
) -> SahasraResult<Option<String>> {
    let script_name = raw_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref sname) = script_name {
        validate_script_name(sname)?;
    }
    if let Some(spec) = pipeline {
        validate_pipeline_spec(spec)?;
    }
    if profile == ExecutionProfile::ScriptPipeline && script_name.is_none() && pipeline.is_none() {
        return Err(SahasraError::InvalidConfig(
            "execution_profile `script_pipeline` requires `script_name` or `script_pipeline`"
                .to_owned(),
        ));
    }
    Ok(script_name)
}

fn validate_http_url(label: &str, url: &str) -> SahasraResult<()> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(SahasraError::InvalidConfig(format!(
            "{label} must start with http:// or https://, got `{url}`"
        )));
    }
    url.parse::<Uri>().map_err(|err| {
        SahasraError::InvalidConfig(format!("{label} is not a valid URI `{url}`: {err}"))
    })?;
    Ok(())
}

fn validate_http_method(label: &str, method: &str) -> SahasraResult<Method> {
    if method.is_empty() {
        return Err(SahasraError::InvalidConfig(format!(
            "{label} must not be empty"
        )));
    }
    Method::from_bytes(method.as_bytes())
        .map_err(|err| SahasraError::InvalidConfig(format!("{label} `{method}` is invalid: {err}")))
}

fn validate_condition(condition: &WatchCondition) -> SahasraResult<()> {
    match condition {
        WatchCondition::Always => Ok(()),
        WatchCondition::TextContains { needle, .. } | WatchCondition::TextAbsent { needle, .. } => {
            if needle.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "watch condition needle must not be empty".to_owned(),
                ));
            }
            Ok(())
        }
        WatchCondition::ElementPresent { name_contains, .. } => {
            if name_contains.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "watch condition name_contains must not be empty".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

fn compute_countdown_secs(
    trigger: &WatchTrigger,
    state: WatchTaskState,
    now: DateTime<Utc>,
) -> Option<i64> {
    if !matches!(
        state,
        WatchTaskState::Scheduled | WatchTaskState::Prewarming
    ) {
        return None;
    }
    match trigger {
        WatchTrigger::At { run_at, .. } => Some((*run_at - now).num_seconds().max(0)),
        WatchTrigger::Poll { .. } => None,
    }
}

/// Calibrates target HTTP server wall-clock offset (`Date` header + half-RTT) and round-trip time
/// using a keep-alive HTTP `HEAD` (falling back to `GET` on 405/501), enforcing Enclave network
/// policy beforehand.
pub async fn calibrate_server_clock(
    backend: &dyn ControlPlaneBackend,
    enclave: &str,
    url: &str,
    hand_id: Option<HandId>,
) -> SahasraResult<ServerClockCalibration> {
    let client = build_keepalive_http_client();
    calibrate_server_clock_with_client(&client, backend, enclave, url, hand_id).await
}

async fn calibrate_server_clock_with_client(
    client: &ScheduleHttpClient,
    backend: &dyn ControlPlaneBackend,
    enclave: &str,
    url: &str,
    hand_id: Option<HandId>,
) -> SahasraResult<ServerClockCalibration> {
    backend
        .check_enclave_url_policy(enclave, url, hand_id)
        .await?;

    let head_res = send_calibration_probe(client, Method::HEAD, url).await?;
    let (date_header, rtt_ms, local_before) =
        if matches!(head_res.0, 405 | 501) || head_res.1.is_none() {
            let get_res = send_calibration_probe(client, Method::GET, url).await?;
            if get_res.1.is_some() || matches!(head_res.0, 405 | 501) {
                (get_res.1, get_res.2, get_res.3)
            } else {
                (head_res.1, head_res.2, head_res.3)
            }
        } else {
            (head_res.1, head_res.2, head_res.3)
        };

    let clock_offset_ms = date_header.as_deref().and_then(parse_http_date).map(|srv| {
        let half_rtt_ms = i64::try_from(rtt_ms / 2).unwrap_or(0);
        let local_mid = local_before + chrono::Duration::milliseconds(half_rtt_ms);
        (srv - local_mid).num_milliseconds()
    });

    Ok(ServerClockCalibration {
        clock_offset_ms,
        probe_rtt_ms: rtt_ms,
    })
}

async fn send_calibration_probe(
    client: &ScheduleHttpClient,
    method: Method,
    url: &str,
) -> SahasraResult<(u16, Option<String>, u64, DateTime<Utc>)> {
    let uri: Uri = url.parse().map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid calibration URL `{url}`: {err}"))
    })?;
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("connection", "keep-alive")
        .header(
            "user-agent",
            concat!("sahasrad/", env!("CARGO_PKG_VERSION")),
        )
        .body(Full::new(Bytes::new()))
        .map_err(|err| SahasraError::ProtocolError(format!("build calibration request: {err}")))?;
    apply_http_proxy_auth_if_needed(&mut req, None);

    let local_before = Utc::now();
    let started = Instant::now();
    let resp = tokio::time::timeout(CLOCK_CALIBRATION_TIMEOUT, client.request(req))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!("clock calibration timed out for `{url}`"))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!(
                "clock calibration request failed for `{url}`: {}",
                format_error_chain(&err)
            ))
        })?;

    let status = resp.status().as_u16();
    let date_header = resp
        .headers()
        .get("date")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    // Drain body cleanly so HTTP/1.1 connection returns immediately to the keep-alive pool.
    let _ = resp.into_body().collect().await;
    let rtt_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok((status, date_header, rtt_ms, local_before))
}

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%a, %d %b %Y %H:%M:%S GMT") {
        return Some(naive.and_utc());
    }
    None
}

async fn resume_rehydrated_verification_waiter(
    ctx: Arc<ScheduleRuntimeCtx>,
    entry: Arc<ManagedScheduleEntry>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    tokio::select! {
        biased;
        _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
                return;
            }
        }
        () = entry.resume_notify.notified() => {}
    }
    if *cancel_rx.borrow() {
        return;
    }
    let hand_id = { entry.summary.read().await.hand_id.clone() };
    let hand_id = match hand_id {
        Some(hid) => hid,
        None => match ensure_watch_hand(&ctx.backend, &entry, EngineMode::Full).await {
            Ok(hid) => hid,
            Err(err) => {
                mark_failed(&ctx, &entry, &err.to_string()).await;
                return;
            }
        },
    };
    if let Err(err) = execute_pre_payment_and_handoff(&ctx, &entry, &hand_id, &mut cancel_rx).await
    {
        mark_failed(&ctx, &entry, &err.to_string()).await;
    }
}

async fn run_schedule_lifecycle(
    ctx: Arc<ScheduleRuntimeCtx>,
    entry: Arc<ManagedScheduleEntry>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    match entry.spec.execution_profile {
        ExecutionProfile::ScriptPipeline => {
            if let Err(err) = run_script_pipeline_lifecycle(&ctx, &entry, &mut cancel_rx).await {
                mark_failed(&ctx, &entry, &err.to_string()).await;
            }
            return;
        }
        ExecutionProfile::HybridProtocol => {
            if let Err(err) = run_hybrid_protocol_lifecycle(&ctx, &entry, &mut cancel_rx).await {
                mark_failed(&ctx, &entry, &err.to_string()).await;
            }
            return;
        }
        ExecutionProfile::TurboBrowser => {
            if let Err(err) = run_turbo_browser_lifecycle(&ctx, &entry, &mut cancel_rx).await {
                mark_failed(&ctx, &entry, &err.to_string()).await;
            }
            return;
        }
        ExecutionProfile::StandardBrowser => {}
    }

    if entry.spec.calibrate_server_clock {
        let _ = try_record_clock_calibration(&ctx, &entry, &entry.spec.url, None, false).await;
    }

    let outcome = match entry.spec.trigger.clone() {
        WatchTrigger::At {
            run_at,
            prewarm_secs,
        } => run_at_trigger(&ctx, &entry, run_at, prewarm_secs, &mut cancel_rx).await,
        WatchTrigger::Poll {
            interval_ms,
            max_attempts,
            watch_mode,
            condition,
        } => {
            run_poll_trigger(
                &ctx,
                &entry,
                interval_ms,
                max_attempts,
                watch_mode,
                &condition,
                &mut cancel_rx,
            )
            .await
        }
    };

    let hand_id = match outcome {
        Ok(Some(hid)) => hid,
        Ok(None) => return,
        Err(err) => {
            mark_failed(&ctx, &entry, &err.to_string()).await;
            return;
        }
    };

    if *cancel_rx.borrow() {
        return;
    }

    if let Err(err) = execute_pre_payment_and_handoff(&ctx, &entry, &hand_id, &mut cancel_rx).await
    {
        mark_failed(&ctx, &entry, &err.to_string()).await;
    }
}

async fn try_record_clock_calibration(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    url: &str,
    hand_id: Option<HandId>,
    strict_policy: bool,
) -> SahasraResult<Option<ServerClockCalibration>> {
    match calibrate_server_clock_with_client(
        &ctx.http_client,
        ctx.backend.as_ref(),
        &entry.spec.enclave,
        url,
        hand_id,
    )
    .await
    {
        Ok(cal) => {
            let mut summary = entry.summary.write().await;
            summary.clock_offset_ms = cal.clock_offset_ms;
            summary.probe_rtt_ms = Some(cal.probe_rtt_ms);
            summary.updated_at = Utc::now();
            Ok(Some(cal))
        }
        Err(err @ SahasraError::NetworkBlocked(_)) if strict_policy => Err(err),
        Err(err) => {
            tracing::debug!(
                schedule = %entry.spec.name,
                url = %url,
                error = %err,
                "server clock calibration unavailable; continuing with local clock"
            );
            Ok(None)
        }
    }
}

fn apply_clock_calibration_to_target(
    run_at: DateTime<Utc>,
    clock_offset_ms: Option<i64>,
) -> DateTime<Utc> {
    let Some(offset_ms) = clock_offset_ms else {
        return run_at;
    };
    // Guard against HTTP Date 1-second quantization jitter for tiny offsets (< 1500 ms) on
    // sub-second local test countdowns while honoring real clock skew accurately.
    let bounded = if offset_ms.abs() <= 1_500 {
        0
    } else {
        offset_ms
    };
    run_at - chrono::Duration::milliseconds(bounded)
}

#[derive(Debug)]
struct ProtocolHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    set_cookies: Vec<String>,
    etag: Option<String>,
    body_text: String,
    body_bytes: Vec<u8>,
}

struct ProtocolHttpRequest<'a> {
    enclave: &'a str,
    hand_id: Option<HandId>,
    method: &'a str,
    url: &'a str,
    headers: &'a BTreeMap<String, String>,
    body: Option<&'a str>,
    if_none_match: Option<&'a str>,
}

fn build_protocol_hyper_request(
    spec: &ProtocolHttpRequest<'_>,
) -> SahasraResult<Request<Full<Bytes>>> {
    let method = validate_http_method("protocol method", spec.method)?;
    let uri: Uri = spec.url.parse().map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid protocol URL `{}`: {err}", spec.url))
    })?;

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("connection", "keep-alive")
        .header(
            "user-agent",
            concat!("sahasrad/", env!("CARGO_PKG_VERSION")),
        );

    let mut has_content_type = false;
    for (k, v) in spec.headers {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid header name `{k}`: {err}"))
        })?;
        if name.as_str().eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        let val = HeaderValue::from_str(v).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid header value for `{k}`: {err}"))
        })?;
        builder = builder.header(name, val);
    }

    if let Some(etag) = spec.if_none_match
        && let Ok(val) = HeaderValue::from_str(etag)
    {
        builder = builder.header("if-none-match", val);
    }

    let body_bytes = if let Some(text) = spec.body {
        if !has_content_type {
            let trimmed = text.trim_start();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                builder = builder.header("content-type", "application/json");
            }
        }
        Bytes::copy_from_slice(text.as_bytes())
    } else {
        Bytes::new()
    };

    builder
        .body(Full::new(body_bytes))
        .map_err(|err| SahasraError::ProtocolError(format!("build protocol request: {err}")))
}

async fn execute_protocol_http_request(
    ctx: &Arc<ScheduleRuntimeCtx>,
    spec: ProtocolHttpRequest<'_>,
) -> SahasraResult<ProtocolHttpResponse> {
    // Non-negotiable: ALWAYS enforce Enclave network allowlist/policy before every request.
    ctx.backend
        .check_enclave_url_policy(spec.enclave, spec.url, spec.hand_id.clone())
        .await?;

    let url = spec.url;
    let mut req = build_protocol_hyper_request(&spec)?;
    apply_http_proxy_auth_if_needed(&mut req, None);

    let resp = tokio::time::timeout(PROTOCOL_REQUEST_TIMEOUT, ctx.http_client.request(req))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!("protocol HTTP request timed out for `{url}`"))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!(
                "protocol HTTP request failed for `{url}`: {}",
                format_error_chain(&err)
            ))
        })?;

    let status = resp.status().as_u16();
    let mut headers = Vec::with_capacity(resp.headers().len());
    let mut set_cookies = Vec::new();
    let mut etag = None;

    for (name, value) in resp.headers() {
        let key = name.as_str().to_ascii_lowercase();
        if let Ok(val_str) = value.to_str() {
            if key == "set-cookie" {
                set_cookies.push(val_str.to_owned());
            } else if key == "etag" {
                etag = Some(val_str.to_owned());
            }
            headers.push((key, val_str.to_owned()));
        }
    }

    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|err| {
            SahasraError::ProtocolError(format!("failed reading protocol response body: {err}"))
        })?
        .to_bytes();

    let bounded = if collected.len() > MAX_PROTOCOL_BODY_BYTES {
        collected[..MAX_PROTOCOL_BODY_BYTES].to_vec()
    } else {
        collected.to_vec()
    };
    let body_text = String::from_utf8_lossy(&bounded).into_owned();

    Ok(ProtocolHttpResponse {
        status,
        headers,
        set_cookies,
        etag,
        body_text,
        body_bytes: bounded,
    })
}

pub(crate) fn detect_protocol_challenge(
    status: u16,
    headers: &[(String, String)],
    body_text: &str,
    keywords: &[String],
) -> Option<String> {
    for (name, val) in headers {
        let lower_val = val.trim().to_ascii_lowercase();
        if name == "cf-mitigated" && !lower_val.is_empty() {
            return Some(format!("cf-mitigated: {val}"));
        }
        if matches!(
            name.as_str(),
            "x-captcha" | "x-captcha-required" | "x-bot-challenge" | "x-waf-challenge"
        ) && !lower_val.is_empty()
            && lower_val != "false"
            && lower_val != "0"
        {
            return Some(format!("{name}: {val}"));
        }
    }

    if status == 403 {
        return Some("HTTP 403 verification/challenge gate".to_owned());
    }

    let body_lower = body_text.to_lowercase();
    for kw in keywords {
        let trimmed = kw.trim();
        if !trimmed.is_empty() && body_lower.contains(&trimmed.to_lowercase()) {
            return Some(trimmed.to_owned());
        }
    }

    None
}

fn parse_retry_after_duration(headers: &[(String, String)]) -> Option<Duration> {
    let raw = headers
        .iter()
        .find(|(k, _)| k == "retry-after")
        .map(|(_, v)| v.trim())?;
    if let Ok(secs) = raw.parse::<u64>() {
        let clamped = secs.min(MAX_RETRY_AFTER_SECS);
        return Some(Duration::from_secs(clamped).max(Duration::from_millis(MIN_POLL_INTERVAL_MS)));
    }
    let target = parse_http_date(raw)?;
    let delta_ms = (target - Utc::now()).num_milliseconds();
    if delta_ms <= 0 {
        return Some(Duration::from_millis(MIN_POLL_INTERVAL_MS));
    }
    let ms = u64::try_from(delta_ms)
        .unwrap_or(MIN_POLL_INTERVAL_MS)
        .clamp(MIN_POLL_INTERVAL_MS, MAX_RETRY_AFTER_SECS * 1_000);
    Some(Duration::from_millis(ms))
}

/// Extracts a scalar string value from a JSON document using a dot-separated path
/// (e.g. `"data.checkout_url"` or `"items.0.id"`).
pub fn extract_json_path(value: &serde_json::Value, path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut current = value;
    for segment in trimmed.split('.') {
        if segment.is_empty() {
            return None;
        }
        current = match current {
            serde_json::Value::Object(map) => map.get(segment)?,
            serde_json::Value::Array(items) => {
                let idx = segment.parse::<usize>().ok()?;
                items.get(idx)?
            }
            _ => return None,
        };
    }
    match current {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn evaluate_protocol_probe_match(resp: &ProtocolHttpResponse, spec: &ProtocolProbeSpec) -> bool {
    if !(200..=299).contains(&resp.status) {
        return false;
    }

    let candidate_text = if let Some(ref json_path) = spec.match_json_path {
        let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&resp.body_bytes) else {
            return false;
        };
        let Some(extracted) = extract_json_path(&parsed, json_path) else {
            return false;
        };
        if spec.match_contains.is_none() && spec.absent_contains.is_none() {
            let lowered = extracted.trim().to_ascii_lowercase();
            return !lowered.is_empty()
                && lowered != "false"
                && lowered != "0"
                && lowered != "null";
        }
        extracted
    } else {
        resp.body_text.clone()
    };

    let lowered = candidate_text.to_lowercase();
    if let Some(ref needle) = spec.match_contains
        && !lowered.contains(&needle.to_lowercase())
    {
        return false;
    }
    if let Some(ref absent) = spec.absent_contains
        && lowered.contains(&absent.to_lowercase())
    {
        return false;
    }
    true
}

pub(crate) fn parse_set_cookie_headers(
    request_url: &str,
    set_cookies: &[String],
) -> Vec<CookieRecord> {
    let default_domain = NetPolicyGuard::parse_url_host_port(request_url)
        .map(|(host, _)| host)
        .unwrap_or_default();

    let mut out = Vec::with_capacity(set_cookies.len());
    for raw in set_cookies {
        let mut parts = raw.split(';');
        let Some(pair) = parts.next() else {
            continue;
        };
        let Some((name_raw, val_raw)) = pair.split_once('=') else {
            continue;
        };
        let name = name_raw.trim();
        if name.is_empty() {
            continue;
        }
        let value = val_raw.trim().to_owned();
        let mut domain = default_domain.clone();
        let mut path = "/".to_owned();
        let mut secure = false;
        let mut http_only = false;
        let mut same_site = None;
        let mut expires = None;

        for attr in parts {
            let trimmed = attr.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "domain" if !val.is_empty() => val.clone_into(&mut domain),
                    "path" if !val.is_empty() => val.clone_into(&mut path),
                    "samesite" if !val.is_empty() => same_site = Some(val.to_owned()),
                    "max-age" => {
                        if let Ok(secs) = val.parse::<i64>() {
                            let target = Utc::now() + chrono::Duration::seconds(secs.max(0));
                            #[allow(clippy::cast_precision_loss)]
                            {
                                expires = Some(target.timestamp() as f64);
                            }
                        }
                    }
                    "expires" => {
                        if let Some(dt) = parse_http_date(val) {
                            #[allow(clippy::cast_precision_loss)]
                            {
                                expires = Some(dt.timestamp() as f64);
                            }
                        }
                    }
                    _ => {}
                }
            } else if trimmed.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if trimmed.eq_ignore_ascii_case("httponly") {
                http_only = true;
            }
        }

        out.push(CookieRecord {
            name: name.to_owned(),
            value,
            domain,
            path,
            secure,
            http_only,
            same_site,
            expires,
        });
    }
    out
}

pub(crate) fn resolve_relative_url(base_url: &str, candidate: &str) -> String {
    let trimmed = candidate.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_owned();
    }
    let Some((scheme, after_scheme)) = base_url.trim().split_once("://") else {
        return trimmed.to_owned();
    };
    if trimmed.starts_with("//") {
        return format!("{scheme}:{trimmed}");
    }
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if trimmed.starts_with('/') {
        return format!("{scheme}://{authority}{trimmed}");
    }
    format!("{scheme}://{authority}/{trimmed}")
}

enum ScriptDispatchOutcome {
    Settled,
    Retry(u32),
}

async fn run_script_pipeline_lifecycle(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    let calibration_url = entry
        .spec
        .protocol_probe
        .as_ref()
        .map_or(entry.spec.url.as_str(), |p| p.url.as_str())
        .to_owned();

    let calibration = if entry.spec.calibrate_server_clock {
        try_record_clock_calibration(ctx, entry, &calibration_url, None, true).await?
    } else {
        None
    };

    match entry.spec.trigger.clone() {
        WatchTrigger::At { run_at, .. } => {
            let calibrated_run_at = apply_clock_calibration_to_target(
                run_at,
                calibration.and_then(|c| c.clock_offset_ms),
            );
            // Zero-browser countdown: never pre-warms or spawns Chromium while waiting.
            if wait_until_or_trigger(calibrated_run_at, cancel_rx, &entry.trigger_now).await
                == WaitOutcome::Cancelled
            {
                return Ok(());
            }
            match dispatch_script_pipeline_once(ctx, entry, cancel_rx).await? {
                ScriptDispatchOutcome::Settled => Ok(()),
                ScriptDispatchOutcome::Retry(_) => Err(SahasraError::ProtocolError(format!(
                    "script pipeline `{}` requested retry on one-shot At trigger",
                    entry.spec.name
                ))),
            }
        }
        WatchTrigger::Poll {
            interval_ms,
            max_attempts,
            ..
        } => {
            if let Some(probe_spec) = entry.spec.protocol_probe.clone() {
                if run_hybrid_protocol_poll_probe(
                    ctx,
                    entry,
                    &probe_spec,
                    interval_ms,
                    max_attempts,
                    cancel_rx,
                )
                .await?
                .is_none()
                {
                    return Ok(());
                }
                if *cancel_rx.borrow() {
                    return Ok(());
                }
                match dispatch_script_pipeline_once(ctx, entry, cancel_rx).await? {
                    ScriptDispatchOutcome::Settled => Ok(()),
                    ScriptDispatchOutcome::Retry(_) => Err(SahasraError::ProtocolError(format!(
                        "script pipeline `{}` requested retry after protocol_probe match",
                        entry.spec.name
                    ))),
                }
            } else {
                let interval = Duration::from_millis(interval_ms.max(MIN_POLL_INTERVAL_MS));
                loop {
                    if *cancel_rx.borrow() {
                        return Ok(());
                    }
                    match dispatch_script_pipeline_once(ctx, entry, cancel_rx).await? {
                        ScriptDispatchOutcome::Settled => return Ok(()),
                        ScriptDispatchOutcome::Retry(attempt) => {
                            if let Some(limit) = max_attempts
                                && attempt >= limit
                            {
                                return Err(SahasraError::Internal(format!(
                                    "script pipeline `{}` did not settle after {attempt} attempt(s)",
                                    entry.spec.name
                                )));
                            }
                            tokio::select! {
                                biased;
                                _ = cancel_rx.changed() => {
                                    if *cancel_rx.borrow() {
                                        return Ok(());
                                    }
                                }
                                () = entry.trigger_now.notified() => {}
                                () = tokio::time::sleep(interval) => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn dispatch_script_pipeline_once(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<ScriptDispatchOutcome> {
    let dispatch_start = Instant::now();
    update_state(
        entry,
        WatchTaskState::Executing,
        "executing zero-browser script pipeline",
    )
    .await;
    let attempt = increment_attempt(entry).await;

    let run_req = ScriptRunRequest {
        script_name: entry.spec.script_name.clone(),
        kind: entry
            .spec
            .script_pipeline
            .as_ref()
            .map(|_| ScriptKind::ProtocolPipeline),
        content: None,
        pipeline: entry.spec.script_pipeline.clone(),
        enclave: Some(entry.spec.enclave.clone()),
        source_hand_id: entry.spec.existing_hand_id.clone(),
        vars: entry.spec.script_vars.clone(),
        timeout_ms: None,
        materialize_browser_on_handoff: None,
        notify_desktop: Some(entry.spec.notify_desktop),
    };

    let result = ctx.scripts.run_script(run_req).await?;
    let dispatch_latency = dispatch_start.elapsed();
    apply_script_handoff_outcome(ctx, entry, result, attempt, dispatch_latency, cancel_rx).await
}

async fn apply_script_handoff_outcome(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    result: crate::scripts::ScriptRunResult,
    attempt: u32,
    dispatch_latency: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<ScriptDispatchOutcome> {
    if result.handoff_action == ScriptHandoffAction::Done && !result.ok {
        return Err(SahasraError::ProtocolError(
            result
                .error
                .unwrap_or_else(|| "script pipeline failed".to_owned()),
        ));
    }

    let (next_state, message, wait_verification) = match result.handoff_action {
        ScriptHandoffAction::HandoffPayment => (
            WatchTaskState::WaitingHumanPayment,
            format!(
                "Script pipeline `{}` reached checkout — waiting for human review & payment",
                entry.spec.name
            ),
            false,
        ),
        ScriptHandoffAction::HaltVerification => (
            WatchTaskState::WaitingHumanVerification,
            result.error.unwrap_or_else(|| {
                format!(
                    "Script pipeline `{}` halted fail-closed for human verification",
                    entry.spec.name
                )
            }),
            true,
        ),
        ScriptHandoffAction::Done => (
            WatchTaskState::Completed,
            format!(
                "Script pipeline `{}` completed on attempt #{attempt}",
                entry.spec.name
            ),
            false,
        ),
        ScriptHandoffAction::Retry => (
            WatchTaskState::Watching,
            format!("attempt #{attempt}: script pipeline requested retry"),
            false,
        ),
    };

    {
        let mut summary = entry.summary.write().await;
        summary.state = next_state;
        summary.record_dispatch_latency(Some(dispatch_latency));
        summary.order_id = result.order_id;
        summary.checkout_url = result.checkout_url;
        if result.hand_id.is_some() {
            summary.hand_id = result.hand_id;
        }
        if result.takeover_token.is_some() {
            summary.takeover_token = result.takeover_token;
        }
        if next_state != WatchTaskState::Watching {
            summary.countdown_secs = None;
        }
        summary.last_message = Some(message);
        summary.updated_at = Utc::now();
    }

    if result.handoff_action == ScriptHandoffAction::Retry {
        return Ok(ScriptDispatchOutcome::Retry(attempt));
    }

    ctx.persist_best_effort().await;
    if wait_verification {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {}
            () = entry.resume_notify.notified() => {}
        }
    }
    Ok(ScriptDispatchOutcome::Settled)
}

async fn run_hybrid_protocol_lifecycle(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    let calibration_url = entry
        .spec
        .protocol_probe
        .as_ref()
        .map_or(entry.spec.url.as_str(), |p| p.url.as_str())
        .to_owned();

    // Calibrate server clock & pre-warm keep-alive TCP pool (enforcing Enclave NetPolicyGuard).
    let calibration = if entry.spec.calibrate_server_clock {
        try_record_clock_calibration(ctx, entry, &calibration_url, None, true).await?
    } else {
        None
    };

    let prewarmed_hand = match entry.spec.trigger.clone() {
        WatchTrigger::At {
            run_at,
            prewarm_secs,
        } => {
            let Some(hid) = wait_and_prewarm_hybrid_at(
                ctx,
                entry,
                run_at,
                prewarm_secs,
                calibration,
                &calibration_url,
                cancel_rx,
            )
            .await?
            else {
                return Ok(());
            };
            Some(hid)
        }
        WatchTrigger::Poll {
            interval_ms,
            max_attempts,
            watch_mode,
            condition,
        } => {
            if let Some(probe_spec) = entry.spec.protocol_probe.clone() {
                let Some(hand_opt) = run_hybrid_protocol_poll_probe(
                    ctx,
                    entry,
                    &probe_spec,
                    interval_ms,
                    max_attempts,
                    cancel_rx,
                )
                .await?
                else {
                    return Ok(());
                };
                hand_opt
            } else {
                let Some(hid) = run_poll_trigger(
                    ctx,
                    entry,
                    interval_ms,
                    max_attempts,
                    watch_mode,
                    &condition,
                    cancel_rx,
                )
                .await?
                else {
                    return Ok(());
                };
                Some(hid)
            }
        }
    };

    if *cancel_rx.borrow() {
        return Ok(());
    }

    dispatch_hybrid_protocol_action_and_handoff(ctx, entry, prewarmed_hand, cancel_rx).await
}

async fn wait_and_prewarm_hybrid_at(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    run_at: DateTime<Utc>,
    prewarm_secs: u64,
    calibration: Option<ServerClockCalibration>,
    calibration_url: &str,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<HandId>> {
    let calibrated_run_at =
        apply_clock_calibration_to_target(run_at, calibration.and_then(|c| c.clock_offset_ms));
    let prewarm_delta = chrono::Duration::seconds(i64::try_from(prewarm_secs).unwrap_or(0));
    let prewarm_at = calibrated_run_at - prewarm_delta;

    let first_wait = wait_until_or_trigger(prewarm_at, cancel_rx, &entry.trigger_now).await;
    if first_wait == WaitOutcome::Cancelled {
        return Ok(None);
    }

    update_state(
        entry,
        WatchTaskState::Prewarming,
        "pre-warming Full Chromium Hand and keep-alive protocol pool",
    )
    .await;
    let hand_id = ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?;

    if entry.spec.calibrate_server_clock {
        let _ =
            try_record_clock_calibration(ctx, entry, calibration_url, Some(hand_id.clone()), true)
                .await?;
    }

    if first_wait != WaitOutcome::Triggered
        && Utc::now() < calibrated_run_at
        && wait_until_or_trigger(calibrated_run_at, cancel_rx, &entry.trigger_now).await
            == WaitOutcome::Cancelled
    {
        return Ok(None);
    }

    Ok(Some(hand_id))
}

async fn classify_probe_response_backoff(
    entry: &ManagedScheduleEntry,
    resp: &ProtocolHttpResponse,
    probe_spec: &ProtocolProbeSpec,
    attempt: u32,
    base_interval: Duration,
) -> Option<Duration> {
    if matches!(resp.status, 429 | 503) {
        let retry_wait = parse_retry_after_duration(&resp.headers)
            .unwrap_or(base_interval)
            .max(base_interval);
        update_state(
            entry,
            WatchTaskState::Watching,
            &format!(
                "attempt #{attempt}: HTTP {} rate-limit/backoff, honoring Retry-After ({} ms)",
                resp.status,
                retry_wait.as_millis()
            ),
        )
        .await;
        return Some(retry_wait);
    }
    if resp.status == 304 {
        update_state(
            entry,
            WatchTaskState::Watching,
            &format!("attempt #{attempt}: HTTP 304 Not Modified (ETag unchanged)"),
        )
        .await;
        return Some(base_interval);
    }
    if evaluate_protocol_probe_match(resp, probe_spec) {
        update_state(
            entry,
            WatchTaskState::Executing,
            &format!("protocol probe matched on attempt #{attempt}"),
        )
        .await;
        return None;
    }
    update_state(
        entry,
        WatchTaskState::Watching,
        &format!(
            "attempt #{attempt}: protocol probe status {} not matched yet",
            resp.status
        ),
    )
    .await;
    Some(base_interval)
}

async fn run_hybrid_protocol_poll_probe(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    probe_spec: &ProtocolProbeSpec,
    interval_ms: u64,
    max_attempts: Option<u32>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<Option<HandId>>> {
    let base_interval = Duration::from_millis(interval_ms.max(MIN_POLL_INTERVAL_MS));
    let mut last_etag: Option<String> = None;
    let mut prewarmed_hand: Option<HandId> = None;

    loop {
        if *cancel_rx.borrow() {
            return Ok(None);
        }

        let attempt = increment_attempt(entry).await;
        let if_none_match = if probe_spec.respect_etag {
            last_etag.as_deref()
        } else {
            None
        };
        let resp = execute_protocol_http_request(
            ctx,
            ProtocolHttpRequest {
                enclave: &entry.spec.enclave,
                hand_id: prewarmed_hand.clone(),
                method: &probe_spec.method,
                url: &probe_spec.url,
                headers: &probe_spec.headers,
                body: None,
                if_none_match,
            },
        )
        .await?;

        if let Some(reason) = detect_protocol_challenge(
            resp.status,
            &resp.headers,
            &resp.body_text,
            &entry.spec.captcha_guard_keywords,
        ) {
            let hand_id = if let Some(hid) = prewarmed_hand.clone() {
                hid
            } else {
                let hid = ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?;
                prewarmed_hand = Some(hid.clone());
                hid
            };
            pause_for_human_verification(ctx, entry, &hand_id, &reason, cancel_rx).await?;
            if *cancel_rx.borrow() {
                return Ok(None);
            }
            continue;
        }

        if let Some(new_etag) = resp.etag.clone() {
            last_etag = Some(new_etag);
        }

        let Some(sleep_duration) =
            classify_probe_response_backoff(entry, &resp, probe_spec, attempt, base_interval).await
        else {
            return Ok(Some(prewarmed_hand));
        };

        if let Some(limit) = max_attempts
            && attempt >= limit
        {
            return Err(SahasraError::Internal(format!(
                "protocol watch `{}` did not match after {attempt} attempt(s)",
                entry.spec.name
            )));
        }

        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Ok(None);
                }
            }
            () = entry.trigger_now.notified() => {
                update_state(
                    entry,
                    WatchTaskState::Executing,
                    "manual trigger received during hybrid protocol poll",
                )
                .await;
                return Ok(Some(prewarmed_hand));
            }
            () = tokio::time::sleep(sleep_duration) => {}
        }
    }
}

async fn record_protocol_action_outputs(
    entry: &ManagedScheduleEntry,
    action_spec: &ProtocolActionSpec,
    resp: &ProtocolHttpResponse,
) -> Option<String> {
    let Ok(parsed_json) = serde_json::from_slice::<serde_json::Value>(&resp.body_bytes) else {
        return None;
    };
    let order_id = action_spec
        .extract_order_id_json_path
        .as_deref()
        .and_then(|path| extract_json_path(&parsed_json, path));
    let checkout_url = action_spec
        .extract_checkout_url_json_path
        .as_deref()
        .and_then(|path| extract_json_path(&parsed_json, path))
        .map(|raw| resolve_relative_url(&action_spec.url, &raw));

    let mut summary = entry.summary.write().await;
    summary.order_id = order_id;
    summary.checkout_url.clone_from(&checkout_url);
    summary.updated_at = Utc::now();
    checkout_url
}

async fn dispatch_hybrid_protocol_action_and_handoff(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    prewarmed_hand: Option<HandId>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    let dispatch_start = Instant::now();
    update_state(
        entry,
        WatchTaskState::Executing,
        "dispatching hybrid protocol action on warm keep-alive pool",
    )
    .await;

    let mut extracted_checkout_url: Option<String> = None;
    let mut cookies_to_transfer: Vec<CookieRecord> = Vec::new();

    if let Some(action_spec) = entry.spec.protocol_action.clone() {
        let _ = increment_attempt(entry).await;
        let resp = execute_protocol_http_request(
            ctx,
            ProtocolHttpRequest {
                enclave: &entry.spec.enclave,
                hand_id: prewarmed_hand.clone(),
                method: &action_spec.method,
                url: &action_spec.url,
                headers: &action_spec.headers,
                body: action_spec.body.as_deref(),
                if_none_match: None,
            },
        )
        .await?;

        let dispatch_latency = dispatch_start.elapsed();
        {
            let mut summary = entry.summary.write().await;
            summary.record_dispatch_latency(Some(dispatch_latency));
            summary.updated_at = Utc::now();
        }

        if let Some(reason) = detect_protocol_challenge(
            resp.status,
            &resp.headers,
            &resp.body_text,
            &entry.spec.captcha_guard_keywords,
        ) {
            let hand_id = if let Some(hid) = prewarmed_hand {
                hid
            } else {
                ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?
            };
            pause_for_human_verification(ctx, entry, &hand_id, &reason, cancel_rx).await?;
            if *cancel_rx.borrow() {
                return Ok(());
            }
            return execute_pre_payment_and_handoff(ctx, entry, &hand_id, cancel_rx).await;
        }

        if resp.status < action_spec.expected_status_min
            || resp.status > action_spec.expected_status_max
        {
            return Err(SahasraError::ProtocolError(format!(
                "protocol_action `{}` returned unexpected HTTP {} (expected {}..={})",
                action_spec.url,
                resp.status,
                action_spec.expected_status_min,
                action_spec.expected_status_max
            )));
        }

        cookies_to_transfer = parse_set_cookie_headers(&action_spec.url, &resp.set_cookies);
        extracted_checkout_url = record_protocol_action_outputs(entry, &action_spec, &resp).await;
    } else {
        entry.summary.write().await.record_dispatch_latency(None);
    }

    let hand_id = if let Some(hid) = prewarmed_hand {
        ensure_full_engine_for_handoff(&ctx.backend, &hid).await?;
        hid
    } else {
        ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?
    };

    if !cookies_to_transfer.is_empty() {
        let _ = ctx
            .backend
            .inject_hand_cookies(&hand_id, cookies_to_transfer)
            .await?;
    }

    let handoff_url = extracted_checkout_url.unwrap_or_else(|| entry.spec.url.clone());
    let _ = ctx
        .backend
        .navigate(
            &hand_id,
            NavigateRequest {
                url: Some(handoff_url),
                action: NavigateAction::Goto,
            },
        )
        .await?;

    execute_pre_payment_and_handoff(ctx, entry, &hand_id, cancel_rx).await
}

async fn run_turbo_browser_lifecycle(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    let calibration = if entry.spec.calibrate_server_clock {
        try_record_clock_calibration(ctx, entry, &entry.spec.url, None, false).await?
    } else {
        None
    };

    let hand_id = match entry.spec.trigger.clone() {
        WatchTrigger::At {
            run_at,
            prewarm_secs,
        } => {
            let Some(hid) =
                run_turbo_browser_at(ctx, entry, run_at, prewarm_secs, calibration, cancel_rx)
                    .await?
            else {
                return Ok(());
            };
            hid
        }
        WatchTrigger::Poll {
            interval_ms,
            max_attempts,
            watch_mode,
            condition,
        } => {
            let Some(hid) = run_poll_trigger(
                ctx,
                entry,
                interval_ms,
                max_attempts,
                watch_mode,
                &condition,
                cancel_rx,
            )
            .await?
            else {
                return Ok(());
            };
            dispatch_pre_resolved_if_present(ctx, entry, &hid, true).await?;
            hid
        }
    };

    if *cancel_rx.borrow() {
        return Ok(());
    }

    execute_pre_payment_and_handoff(ctx, entry, &hand_id, cancel_rx).await
}

async fn run_turbo_browser_at(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    run_at: DateTime<Utc>,
    prewarm_secs: u64,
    calibration: Option<ServerClockCalibration>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<HandId>> {
    let calibrated_run_at =
        apply_clock_calibration_to_target(run_at, calibration.and_then(|c| c.clock_offset_ms));
    let prewarm_delta = chrono::Duration::seconds(i64::try_from(prewarm_secs).unwrap_or(0));
    let prewarm_at = calibrated_run_at - prewarm_delta;

    let first_wait = wait_until_or_trigger(prewarm_at, cancel_rx, &entry.trigger_now).await;
    if first_wait == WaitOutcome::Cancelled {
        return Ok(None);
    }

    update_state(
        entry,
        WatchTaskState::Prewarming,
        "pre-warming pooled Full Chromium Hand and pre-resolving target action handle",
    )
    .await;
    let hand_id = ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?;

    let prewarm_snap = fetch_full_snapshot(&ctx.backend, &hand_id).await?;
    record_snapshot_meta(entry, &prewarm_snap).await;
    if let Some(keyword) = detect_captcha_keyword(&prewarm_snap, &entry.spec.captcha_guard_keywords)
    {
        pause_for_human_verification(ctx, entry, &hand_id, &keyword, cancel_rx).await?;
        if *cancel_rx.borrow() {
            return Ok(None);
        }
    }

    if let Some(first_step) = entry.spec.pre_payment_actions.first() {
        *entry.pre_resolved_handle_id.write().await =
            pre_resolve_step_handle(&prewarm_snap, first_step);
    }

    if first_wait != WaitOutcome::Triggered
        && Utc::now() < calibrated_run_at
        && wait_until_or_trigger(calibrated_run_at, cancel_rx, &entry.trigger_now).await
            == WaitOutcome::Cancelled
    {
        return Ok(None);
    }

    increment_attempt(entry).await;
    dispatch_pre_resolved_if_present(ctx, entry, &hand_id, false).await?;
    Ok(Some(hand_id))
}

async fn dispatch_pre_resolved_if_present(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    hand_id: &HandId,
    ensure_full: bool,
) -> SahasraResult<()> {
    let dispatch_start = Instant::now();
    let pre_handle = entry.pre_resolved_handle_id.write().await.take();
    let elapsed = if let (Some(handle), Some(first_step)) =
        (pre_handle, entry.spec.pre_payment_actions.first())
    {
        if ensure_full {
            ensure_full_engine_for_handoff(&ctx.backend, hand_id).await?;
        }
        let dispatched =
            dispatch_pre_resolved_step(&ctx.backend, hand_id, &handle, first_step).await?;
        *entry.next_action_index.write().await = 1;
        dispatched.then(|| dispatch_start.elapsed())
    } else {
        None
    };
    entry.summary.write().await.record_dispatch_latency(elapsed);
    Ok(())
}

fn pre_resolve_step_handle(snapshot: &SnapshotResponse, step: &WatchActionStep) -> Option<String> {
    match step {
        WatchActionStep::ClickText {
            name_contains,
            role,
        } => find_matching_node(&snapshot.nodes, name_contains, role.as_deref())
            .map(|node| node.handle.clone()),
        WatchActionStep::TypeInto { name_contains, .. } => {
            find_matching_node(&snapshot.nodes, name_contains, Some("textbox"))
                .or_else(|| find_matching_node(&snapshot.nodes, name_contains, None))
                .map(|node| node.handle.clone())
        }
        WatchActionStep::Navigate { .. }
        | WatchActionStep::PressKey { .. }
        | WatchActionStep::WaitMs { .. } => None,
    }
}

async fn dispatch_pre_resolved_step(
    backend: &Arc<dyn ControlPlaneBackend>,
    hand_id: &HandId,
    handle: &str,
    step: &WatchActionStep,
) -> SahasraResult<bool> {
    let action = match step {
        WatchActionStep::ClickText { .. } => ActKind::Click {
            handle: handle.to_owned(),
        },
        WatchActionStep::TypeInto { text, submit, .. } => ActKind::Type {
            handle: handle.to_owned(),
            text: text.clone(),
            submit: *submit,
        },
        WatchActionStep::Navigate { .. }
        | WatchActionStep::PressKey { .. }
        | WatchActionStep::WaitMs { .. } => return Ok(false),
    };
    let response = backend
        .act(
            hand_id,
            ActRequest {
                actions: vec![action],
            },
        )
        .await?;
    Ok(response.applied > 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitOutcome {
    Elapsed,
    Triggered,
    Cancelled,
}

async fn run_at_trigger(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    run_at: DateTime<Utc>,
    prewarm_secs: u64,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<HandId>> {
    let prewarm_delta = chrono::Duration::seconds(i64::try_from(prewarm_secs).unwrap_or(0));
    let prewarm_at = run_at - prewarm_delta;

    let first_wait = wait_until_or_trigger(prewarm_at, cancel_rx, &entry.trigger_now).await;
    if first_wait == WaitOutcome::Cancelled {
        return Ok(None);
    }

    update_state(
        entry,
        WatchTaskState::Prewarming,
        "pre-warming Full Chromium Hand ahead of scheduled trigger",
    )
    .await;
    let hand_id = ensure_watch_hand(&ctx.backend, entry, EngineMode::Full).await?;

    if first_wait != WaitOutcome::Triggered
        && Utc::now() < run_at
        && wait_until_or_trigger(run_at, cancel_rx, &entry.trigger_now).await
            == WaitOutcome::Cancelled
    {
        return Ok(None);
    }

    // Refresh target URL right at trigger time.
    let _ = ctx
        .backend
        .navigate(
            &hand_id,
            NavigateRequest {
                url: Some(entry.spec.url.clone()),
                action: NavigateAction::Goto,
            },
        )
        .await?;
    increment_attempt(entry).await;
    Ok(Some(hand_id))
}

async fn run_poll_trigger(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    interval_ms: u64,
    max_attempts: Option<u32>,
    watch_mode: EngineMode,
    condition: &WatchCondition,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<HandId>> {
    let hand_id = ensure_watch_hand(&ctx.backend, entry, watch_mode).await?;
    let interval = Duration::from_millis(interval_ms.max(MIN_POLL_INTERVAL_MS));

    loop {
        if *cancel_rx.borrow() {
            return Ok(None);
        }

        let attempt = increment_attempt(entry).await;
        if attempt > 1 {
            let _ = ctx
                .backend
                .navigate(
                    &hand_id,
                    NavigateRequest {
                        url: Some(entry.spec.url.clone()),
                        action: NavigateAction::Goto,
                    },
                )
                .await?;
        }

        let snap = fetch_full_snapshot(&ctx.backend, &hand_id).await?;
        record_snapshot_meta(entry, &snap).await;

        if let Some(keyword) = detect_captcha_keyword(&snap, &entry.spec.captcha_guard_keywords) {
            pause_for_human_verification(ctx, entry, &hand_id, &keyword, cancel_rx).await?;
            if *cancel_rx.borrow() {
                return Ok(None);
            }
            continue;
        }

        if evaluate_watch_condition(&snap, condition) {
            if entry.spec.execution_profile == ExecutionProfile::TurboBrowser
                && let Some(first_step) = entry.spec.pre_payment_actions.first()
            {
                *entry.pre_resolved_handle_id.write().await =
                    pre_resolve_step_handle(&snap, first_step);
            }
            update_state(
                entry,
                WatchTaskState::Executing,
                &format!("watch condition matched on attempt #{attempt}"),
            )
            .await;
            return Ok(Some(hand_id));
        }

        if let Some(limit) = max_attempts
            && attempt >= limit
        {
            return Err(SahasraError::Internal(format!(
                "watch `{}` did not match after {attempt} attempt(s)",
                entry.spec.name
            )));
        }

        update_state(
            entry,
            WatchTaskState::Watching,
            &format!("attempt #{attempt}: condition not yet met, retrying in {interval_ms} ms"),
        )
        .await;

        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Ok(None);
                }
            }
            () = entry.trigger_now.notified() => {
                update_state(
                    entry,
                    WatchTaskState::Executing,
                    "manual trigger received during watch loop",
                )
                .await;
                return Ok(Some(hand_id));
            }
            () = tokio::time::sleep(interval) => {}
        }
    }
}

async fn execute_pre_payment_and_handoff(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    hand_id: &HandId,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    update_state(
        entry,
        WatchTaskState::Executing,
        "upgrading/preparing Full Hand for pre-payment steps",
    )
    .await;

    ensure_full_engine_for_handoff(&ctx.backend, hand_id).await?;

    let total_steps = entry.spec.pre_payment_actions.len();
    loop {
        if *cancel_rx.borrow() {
            return Ok(());
        }
        let idx = *entry.next_action_index.read().await;
        if idx >= total_steps {
            break;
        }

        let snap = fetch_full_snapshot(&ctx.backend, hand_id).await?;
        record_snapshot_meta(entry, &snap).await;

        if let Some(keyword) = detect_captcha_keyword(&snap, &entry.spec.captcha_guard_keywords) {
            pause_for_human_verification(ctx, entry, hand_id, &keyword, cancel_rx).await?;
            continue;
        }

        let step = &entry.spec.pre_payment_actions[idx];
        execute_single_watch_step(&ctx.backend, hand_id, &snap, step).await?;
        *entry.next_action_index.write().await = idx + 1;
    }

    // Final CAPTCHA guard check before payment handoff.
    let final_snap = fetch_full_snapshot(&ctx.backend, hand_id).await?;
    record_snapshot_meta(entry, &final_snap).await;
    if let Some(keyword) = detect_captcha_keyword(&final_snap, &entry.spec.captcha_guard_keywords) {
        pause_for_human_verification(ctx, entry, hand_id, &keyword, cancel_rx).await?;
        if *cancel_rx.borrow() {
            return Ok(());
        }
    }

    // Mandatory Human-in-the-Loop Payment Handoff via Zero-Restart Takeover.
    let reason = match entry.spec.handoff_mode {
        HumanHandoffMode::WaitForHumanPayment => {
            format!(
                "Schedule `{}` reached checkout — waiting for human review & payment",
                entry.spec.name
            )
        }
        HumanHandoffMode::WaitForHumanReview => {
            format!(
                "Schedule `{}` ready — waiting for human review",
                entry.spec.name
            )
        }
    };
    let takeover = ctx
        .backend
        .takeover(
            hand_id,
            TakeoverRequest {
                reason: Some(reason.clone()),
            },
        )
        .await?;

    {
        let mut summary = entry.summary.write().await;
        summary.state = WatchTaskState::WaitingHumanPayment;
        summary.takeover_token = Some(takeover.takeover_token);
        summary.countdown_secs = None;
        summary.last_message = Some(reason.clone());
        summary.updated_at = Utc::now();
    }
    ctx.persist_best_effort().await;

    if entry.spec.notify_desktop {
        dispatch_desktop_notification(&entry.spec.name, &reason).await;
    }

    Ok(())
}

async fn ensure_watch_hand(
    backend: &Arc<dyn ControlPlaneBackend>,
    entry: &Arc<ManagedScheduleEntry>,
    engine_mode: EngineMode,
) -> SahasraResult<HandId> {
    if let Some(existing_id) = entry.spec.existing_hand_id.clone() {
        let hand = backend.get_hand(&existing_id).await?;
        if hand.enclave != entry.spec.enclave {
            return Err(SahasraError::PolicyDenied(format!(
                "existing hand `{}` belongs to enclave `{}` and cannot be reused by schedule enclave `{}`",
                hand.hand_id, hand.enclave, entry.spec.enclave
            )));
        }
        let canonical_id = hand.hand_id;
        if hand.state == HandState::Hibernated {
            let _ = backend
                .resume(
                    &canonical_id,
                    ResumeRequest {
                        human_note: Some(format!("woken by schedule `{}`", entry.spec.name)),
                        snapshot: false,
                    },
                )
                .await?;
        }
        let _ = backend
            .navigate(
                &canonical_id,
                NavigateRequest {
                    url: Some(entry.spec.url.clone()),
                    action: NavigateAction::Goto,
                },
            )
            .await?;
        entry.summary.write().await.hand_id = Some(canonical_id.clone());
        return Ok(canonical_id);
    }

    let created = backend
        .create_hand(CreateHandRequest {
            name: format!("watch-{}", entry.spec.name),
            enclave: entry.spec.enclave.clone(),
            url: Some(entry.spec.url.clone()),
            engine_mode,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        })
        .await?;
    entry.summary.write().await.hand_id = Some(created.hand_id.clone());
    Ok(created.hand_id)
}

async fn ensure_full_engine_for_handoff(
    backend: &Arc<dyn ControlPlaneBackend>,
    hand_id: &HandId,
) -> SahasraResult<()> {
    let hand = backend.get_hand(hand_id).await?;
    if hand.engine_mode == EngineMode::Eco {
        let _ = backend
            .migrate_hand(
                hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Full,
                    target_engine: None,
                    reason: Some(
                        "upgrade Eco watcher to Full Chromium for interactive checkout & human payment handoff"
                            .to_owned(),
                    ),
                },
            )
            .await?;
    }
    Ok(())
}

async fn execute_single_watch_step(
    backend: &Arc<dyn ControlPlaneBackend>,
    hand_id: &HandId,
    snapshot: &SnapshotResponse,
    step: &WatchActionStep,
) -> SahasraResult<()> {
    match step {
        WatchActionStep::Navigate { url } => {
            let _ = backend
                .navigate(
                    hand_id,
                    NavigateRequest {
                        url: Some(url.clone()),
                        action: NavigateAction::Goto,
                    },
                )
                .await?;
        }
        WatchActionStep::ClickText {
            name_contains,
            role,
        } => {
            let node = find_matching_node(&snapshot.nodes, name_contains, role.as_deref())
                .ok_or_else(|| {
                    SahasraError::ProtocolError(format!(
                        "no visible element matched click_text `{name_contains}`"
                    ))
                })?;
            let _ = backend
                .act(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Click {
                            handle: node.handle.clone(),
                        }],
                    },
                )
                .await?;
        }
        WatchActionStep::TypeInto {
            name_contains,
            text,
            submit,
        } => {
            let node = find_matching_node(&snapshot.nodes, name_contains, Some("textbox"))
                .or_else(|| find_matching_node(&snapshot.nodes, name_contains, None))
                .ok_or_else(|| {
                    SahasraError::ProtocolError(format!(
                        "no visible input matched type_into `{name_contains}`"
                    ))
                })?;
            let _ = backend
                .act(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Type {
                            handle: node.handle.clone(),
                            text: text.clone(),
                            submit: *submit,
                        }],
                    },
                )
                .await?;
        }
        WatchActionStep::PressKey { key } => {
            let _ = backend
                .act(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Key { key: key.clone() }],
                    },
                )
                .await?;
        }
        WatchActionStep::WaitMs { ms } => {
            let bounded = (*ms).min(MAX_WAIT_STEP_MS);
            tokio::time::sleep(Duration::from_millis(bounded)).await;
        }
    }
    Ok(())
}

async fn pause_for_human_verification(
    ctx: &Arc<ScheduleRuntimeCtx>,
    entry: &Arc<ManagedScheduleEntry>,
    hand_id: &HandId,
    keyword: &str,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    ensure_full_engine_for_handoff(&ctx.backend, hand_id).await?;
    let reason = format!(
        "Human verification / anti-bot guard triggered (`{keyword}`) on `{}` — manual completion required",
        entry.spec.name
    );
    let takeover = ctx
        .backend
        .takeover(
            hand_id,
            TakeoverRequest {
                reason: Some(reason.clone()),
            },
        )
        .await?;

    {
        let mut summary = entry.summary.write().await;
        summary.state = WatchTaskState::WaitingHumanVerification;
        summary.takeover_token = Some(takeover.takeover_token);
        summary.last_message = Some(reason.clone());
        summary.updated_at = Utc::now();
    }
    ctx.persist_best_effort().await;

    if entry.spec.notify_desktop {
        dispatch_desktop_notification(&entry.spec.name, &reason).await;
    }

    tokio::select! {
        biased;
        _ = cancel_rx.changed() => {}
        () = entry.resume_notify.notified() => {}
    }
    Ok(())
}

async fn fetch_full_snapshot(
    backend: &Arc<dyn ControlPlaneBackend>,
    hand_id: &HandId,
) -> SahasraResult<SnapshotResponse> {
    backend
        .snapshot(
            hand_id,
            SnapshotRequest {
                mode: SnapshotMode::Full,
                since_rev: None,
                max_nodes: Some(500),
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await
}

async fn wait_until_or_trigger(
    target: DateTime<Utc>,
    cancel_rx: &mut watch::Receiver<bool>,
    trigger_now: &Notify,
) -> WaitOutcome {
    if *cancel_rx.borrow() {
        return WaitOutcome::Cancelled;
    }
    let Ok(wait_dur) = (target - Utc::now()).to_std() else {
        return WaitOutcome::Elapsed;
    };
    if wait_dur.is_zero() {
        return WaitOutcome::Elapsed;
    }
    tokio::select! {
        biased;
        _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
                WaitOutcome::Cancelled
            } else {
                WaitOutcome::Elapsed
            }
        }
        () = trigger_now.notified() => WaitOutcome::Triggered,
        () = tokio::time::sleep(wait_dur) => {
            if *cancel_rx.borrow() {
                WaitOutcome::Cancelled
            } else {
                WaitOutcome::Elapsed
            }
        }
    }
}

async fn increment_attempt(entry: &ManagedScheduleEntry) -> u32 {
    let mut summary = entry.summary.write().await;
    summary.attempts = summary.attempts.saturating_add(1);
    summary.updated_at = Utc::now();
    summary.attempts
}

async fn update_state(entry: &ManagedScheduleEntry, state: WatchTaskState, message: &str) {
    let mut summary = entry.summary.write().await;
    if summary.state.is_terminal() {
        return;
    }
    summary.state = state;
    summary.last_message = Some(message.to_owned());
    summary.updated_at = Utc::now();
}

async fn record_snapshot_meta(entry: &ManagedScheduleEntry, snap: &SnapshotResponse) {
    let mut summary = entry.summary.write().await;
    if !snap.title.is_empty() {
        summary.last_title = Some(snap.title.clone());
    }
    summary.updated_at = Utc::now();
}

async fn mark_failed(ctx: &Arc<ScheduleRuntimeCtx>, entry: &ManagedScheduleEntry, error: &str) {
    {
        let mut summary = entry.summary.write().await;
        if summary.state.is_terminal() {
            return;
        }
        summary.state = WatchTaskState::Failed;
        summary.countdown_secs = None;
        summary.error = Some(error.to_owned());
        summary.last_message = Some(format!("failed: {error}"));
        summary.updated_at = Utc::now();
    }
    ctx.persist_best_effort().await;
}

/// Evaluates whether a page [`SnapshotResponse`] satisfies a [`WatchCondition`].
pub fn evaluate_watch_condition(snap: &SnapshotResponse, condition: &WatchCondition) -> bool {
    match condition {
        WatchCondition::Always => true,
        WatchCondition::TextContains {
            needle,
            case_sensitive,
        } => snapshot_contains_text(snap, needle, *case_sensitive),
        WatchCondition::TextAbsent {
            needle,
            case_sensitive,
        } => !snapshot_contains_text(snap, needle, *case_sensitive),
        WatchCondition::ElementPresent {
            role,
            name_contains,
        } => find_matching_node(&snap.nodes, name_contains, role.as_deref()).is_some(),
    }
}

/// Checks whether a page snapshot contains any CAPTCHA / anti-bot guard keyword.
pub fn detect_captcha_keyword(snap: &SnapshotResponse, keywords: &[String]) -> Option<String> {
    for kw in keywords {
        if !kw.trim().is_empty() && snapshot_contains_text(snap, kw, false) {
            return Some(kw.clone());
        }
    }
    None
}

fn snapshot_contains_text(snap: &SnapshotResponse, needle: &str, case_sensitive: bool) -> bool {
    let haystacks = [snap.title.as_str(), snap.url.as_str(), snap.text.as_str()];
    if case_sensitive {
        if haystacks.iter().any(|h| h.contains(needle)) {
            return true;
        }
        return snap.nodes.iter().any(|node| {
            node.name.contains(needle)
                || node
                    .value
                    .as_deref()
                    .is_some_and(|val| val.contains(needle))
        });
    }
    let needle_lower = needle.to_lowercase();
    if haystacks
        .iter()
        .any(|h| h.to_lowercase().contains(&needle_lower))
    {
        return true;
    }
    snap.nodes.iter().any(|node| {
        node.name.to_lowercase().contains(&needle_lower)
            || node
                .value
                .as_deref()
                .is_some_and(|val| val.to_lowercase().contains(&needle_lower))
    })
}

fn find_matching_node<'a>(
    nodes: &'a [SnapshotNode],
    name_contains: &str,
    role_filter: Option<&str>,
) -> Option<&'a SnapshotNode> {
    let needle = name_contains.trim().to_lowercase();
    let role_lower = role_filter.map(str::to_lowercase);
    nodes.iter().find(|node| {
        let role_ok = role_lower
            .as_deref()
            .is_none_or(|expected| node.role.to_lowercase().contains(expected));
        role_ok
            && (node.name.to_lowercase().contains(&needle)
                || node
                    .value
                    .as_deref()
                    .is_some_and(|val| val.to_lowercase().contains(&needle)))
    })
}

pub(crate) async fn dispatch_desktop_notification(title: &str, message: &str) {
    #[cfg(target_os = "macos")]
    {
        let clean_title = sanitize_notification_text(title);
        let clean_msg = sanitize_notification_text(message);
        let script = format!(
            "display notification \"{clean_msg}\" with title \"Sahasra — {clean_title}\" sound name \"Glass\""
        );
        let _ = tokio::process::Command::new("osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
    #[cfg(target_os = "linux")]
    {
        let clean_title = format!("Sahasra — {}", sanitize_notification_text(title));
        let clean_msg = sanitize_notification_text(message);
        let _ = tokio::process::Command::new("notify-send")
            .args([&clean_title, &clean_msg])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (title, message);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn sanitize_notification_text(raw: &str) -> String {
    raw.chars()
        .map(|ch| match ch {
            '"' | '\\' | '\n' | '\r' => ' ',
            other => other,
        })
        .take(180)
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_snapshot(title: &str, text: &str, nodes: Vec<SnapshotNode>) -> SnapshotResponse {
        SnapshotResponse {
            hand_id: HandId::new("h1"),
            rev: 1,
            url: "http://127.0.0.1/item".to_owned(),
            title: title.to_owned(),
            changed: true,
            mode: SnapshotMode::Full,
            nodes,
            removed_handles: Vec::new(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn evaluates_watch_conditions_and_captcha_guards() {
        let buy_node = SnapshotNode {
            handle: "@h1:e3".to_owned(),
            role: "button".to_owned(),
            name: "立即购买".to_owned(),
            value: None,
            focusable: true,
            states: sahasra_core::AxStates::default(),
        };
        let snap = sample_snapshot("限量发售", "库存充足 立即购买", vec![buy_node]);

        assert!(evaluate_watch_condition(&snap, &WatchCondition::Always));
        assert!(evaluate_watch_condition(
            &snap,
            &WatchCondition::TextContains {
                needle: "立即购买".to_owned(),
                case_sensitive: false,
            }
        ));
        assert!(evaluate_watch_condition(
            &snap,
            &WatchCondition::TextAbsent {
                needle: "已售罄".to_owned(),
                case_sensitive: false,
            }
        ));
        assert!(evaluate_watch_condition(
            &snap,
            &WatchCondition::ElementPresent {
                role: Some("button".to_owned()),
                name_contains: "购买".to_owned(),
            }
        ));

        let defaults: Vec<String> = DEFAULT_CAPTCHA_GUARD_KEYWORDS
            .iter()
            .map(|kw| (*kw).to_owned())
            .collect();
        assert_eq!(detect_captcha_keyword(&snap, &defaults), None);

        let captcha_snap = sample_snapshot("安全验证", "请完成人机验证以继续", Vec::new());
        assert!(detect_captcha_keyword(&captcha_snap, &defaults).is_some());
    }

    #[test]
    fn rejects_abusive_sub_500ms_poll_interval() {
        let req = CreateScheduleRequest {
            name: "too-fast".to_owned(),
            enclave: None,
            url: "https://shop.example/item".to_owned(),
            existing_hand_id: None,
            trigger: WatchTrigger::Poll {
                interval_ms: 50,
                max_attempts: Some(3),
                watch_mode: EngineMode::Eco,
                condition: WatchCondition::Always,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: HumanHandoffMode::WaitForHumanPayment,
            notify_desktop: false,
            captcha_guard_keywords: Vec::new(),
            execution_profile: ExecutionProfile::StandardBrowser,
            calibrate_server_clock: false,
            protocol_probe: None,
            protocol_action: None,
            script_name: None,
            script_pipeline: None,
            script_vars: BTreeMap::new(),
        };
        let err = validate_schedule_request(req).expect_err("expected <500ms poll rejection");
        assert!(err.to_string().contains("500"));
    }

    #[test]
    fn extracts_nested_json_paths_and_resolves_relative_urls_and_cookies() {
        let json_val = serde_json::json!({
            "data": {
                "order_id": "ORD-991",
                "checkout_url": "/checkout?order=ORD-991",
                "items": [{ "in_stock": true }]
            }
        });
        assert_eq!(
            extract_json_path(&json_val, "data.order_id").as_deref(),
            Some("ORD-991")
        );
        assert_eq!(
            extract_json_path(&json_val, "data.checkout_url").as_deref(),
            Some("/checkout?order=ORD-991")
        );
        assert_eq!(
            extract_json_path(&json_val, "data.items.0.in_stock").as_deref(),
            Some("true")
        );
        assert_eq!(
            resolve_relative_url("http://127.0.0.1:8080/api/order", "/checkout?order=ORD-991"),
            "http://127.0.0.1:8080/checkout?order=ORD-991"
        );
        let cookies = parse_set_cookie_headers(
            "http://127.0.0.1:8080/api/order",
            &["session_tok=xyz; Path=/; HttpOnly; SameSite=Lax".to_owned()],
        );
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "session_tok");
        assert_eq!(cookies[0].value, "xyz");
        assert_eq!(cookies[0].domain, "127.0.0.1");
        assert!(cookies[0].http_only);
        assert_eq!(cookies[0].same_site.as_deref(), Some("Lax"));
    }

    #[test]
    fn detects_protocol_challenges_and_parses_retry_after_and_http_date() {
        let defaults: Vec<String> = DEFAULT_CAPTCHA_GUARD_KEYWORDS
            .iter()
            .map(|kw| (*kw).to_owned())
            .collect();
        assert!(
            detect_protocol_challenge(
                429,
                &[("cf-mitigated".to_owned(), "challenge".to_owned())],
                "",
                &defaults
            )
            .is_some()
        );
        assert!(detect_protocol_challenge(403, &[], "forbidden", &defaults).is_some());
        assert!(detect_protocol_challenge(200, &[], "请完成人机验证", &defaults).is_some());
        assert!(detect_protocol_challenge(200, &[], r#"{"ok":true}"#, &defaults).is_none());

        assert_eq!(
            parse_retry_after_duration(&[("retry-after".to_owned(), "2".to_owned())]),
            Some(Duration::from_secs(2))
        );
        assert!(parse_http_date("Thu, 03 Dec 2026 07:45:00 GMT").is_some());
    }

    #[test]
    fn sanitizes_os_notification_quotes_and_newlines() {
        let cleaned = sanitize_notification_text("Order \"#1\"\\\nready!");
        assert!(!cleaned.contains('"'));
        assert!(!cleaned.contains('\\'));
        assert!(!cleaned.contains('\n'));
    }
}
