//! Scheduled Watch-and-Order & Human-in-the-Loop Payment Handoff engine for `sahasrad`.
//!
//! Provides daemon-managed countdown (`at` + pre-warming) and condition-watching (`poll`)
//! workflows built strictly around **human-in-the-loop safety**:
//!
//! - **Low-memory watching**: `poll` tasks can watch target pages in `EngineMode::Eco`
//!   (~2 MiB via pure-Rust `NativeHttpEcoDriver`) and automatically migrate (`Eco -> Full`)
//!   to live Chromium the instant a restock or availability condition matches.
//! - **Pre-warmed countdown launches**: `at` tasks sleep at 0 browser RAM until
//!   `run_at - prewarm_secs`, then wake/prepare a Full Chromium Hand on the target URL so
//!   the logged-in Enclave session is warm when the launch timestamp arrives.
//! - **Automatic CAPTCHA / anti-bot guard**: never attempts to solve or bypass CAPTCHAs,
//!   sliders, or anti-bot challenges. If any guard keyword appears in page title/URL/AXTree,
//!   automation immediately halts and enters [`WatchTaskState::WaitingHumanVerification`]
//!   with zero-restart `Takeover`.
//! - **Mandatory human payment handoff**: after pre-payment actions finish, the Hand
//!   always transitions into `Takeover` ([`WatchTaskState::WaitingHumanPayment`] per
//!   [`HumanHandoffMode::WaitForHumanPayment`] / [`HumanHandoffMode::WaitForHumanReview`]) and
//!   optionally triggers a local OS desktop notification so the human user completes verification
//!   and payment directly.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sahasra_core::{
    ActKind, ActRequest, CreateHandRequest, EngineMode, HandId, HandState, InteractionMode,
    SahasraError, SahasraResult, SnapshotMode, SnapshotNode, SnapshotRequest, SnapshotResponse,
    TakeoverRequest,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, RwLock, watch};

use crate::backend::{ControlPlaneBackend, NavigateAction, NavigateRequest, ResumeRequest};
use crate::phase456::MigrateRequest;

/// Minimum allowed polling interval (500 ms) to prevent abusive rapid-fire request loops.
pub const MIN_POLL_INTERVAL_MS: u64 = 500;
const DEFAULT_POLL_INTERVAL_MS: u64 = 2_000;
const DEFAULT_PREWARM_SECS: u64 = 15;
const MAX_WAIT_STEP_MS: u64 = 2_000;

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

const fn default_prewarm_secs() -> u64 {
    DEFAULT_PREWARM_SECS
}

const fn default_poll_interval_ms() -> u64 {
    DEFAULT_POLL_INTERVAL_MS
}

const fn default_true() -> bool {
    true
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
    /// Actively polling the target URL waiting for [`WatchCondition`] to match.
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
    cancel_tx: watch::Sender<bool>,
    trigger_now: Arc<Notify>,
    resume_notify: Arc<Notify>,
}

#[derive(Debug, Clone)]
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
}

/// Daemon-wide supervisor managing active scheduled watch-and-order background tasks.
pub struct ScheduleManager {
    backend: Arc<dyn ControlPlaneBackend>,
    next_seq: AtomicU64,
    tasks: RwLock<BTreeMap<String, Arc<ManagedScheduleEntry>>>,
}

impl std::fmt::Debug for ScheduleManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleManager")
            .field("next_seq", &self.next_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl ScheduleManager {
    /// Creates a new [`ScheduleManager`] bound to the given [`ControlPlaneBackend`].
    pub fn new(backend: Arc<dyn ControlPlaneBackend>) -> Self {
        Self {
            backend,
            next_seq: AtomicU64::new(0),
            tasks: RwLock::new(BTreeMap::new()),
        }
    }

    /// Validates, registers, and spawns a new scheduled watch-and-order task.
    pub async fn create_schedule(
        &self,
        req: CreateScheduleRequest,
    ) -> SahasraResult<ScheduleTaskSummary> {
        let spec = validate_schedule_request(req)?;
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let schedule_id = format!("sch-{seq}");
        let now = Utc::now();

        let initial_state = match &spec.trigger {
            WatchTrigger::At { .. } => WatchTaskState::Scheduled,
            WatchTrigger::Poll { .. } => WatchTaskState::Watching,
        };
        let countdown_secs = compute_countdown_secs(&spec.trigger, initial_state, now);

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
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let entry = Arc::new(ManagedScheduleEntry {
            spec,
            summary: RwLock::new(initial_summary.clone()),
            next_action_index: RwLock::new(0),
            cancel_tx,
            trigger_now: Arc::new(Notify::new()),
            resume_notify: Arc::new(Notify::new()),
        });

        {
            let mut tasks = self.tasks.write().await;
            tasks.insert(schedule_id, Arc::clone(&entry));
        }

        let backend = Arc::clone(&self.backend);
        tokio::spawn(async move {
            run_schedule_lifecycle(backend, entry, cancel_rx).await;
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

fn validate_schedule_request(req: CreateScheduleRequest) -> SahasraResult<ValidatedScheduleSpec> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "schedule name must not be empty".to_owned(),
        ));
    }
    let url = req.url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(SahasraError::InvalidConfig(format!(
            "schedule url must start with http:// or https://, got `{url}`"
        )));
    }
    let enclave = req
        .enclave
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();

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
    })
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

async fn run_schedule_lifecycle(
    backend: Arc<dyn ControlPlaneBackend>,
    entry: Arc<ManagedScheduleEntry>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let outcome = match entry.spec.trigger.clone() {
        WatchTrigger::At {
            run_at,
            prewarm_secs,
        } => run_at_trigger(&backend, &entry, run_at, prewarm_secs, &mut cancel_rx).await,
        WatchTrigger::Poll {
            interval_ms,
            max_attempts,
            watch_mode,
            condition,
        } => {
            run_poll_trigger(
                &backend,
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
            mark_failed(&entry, &err.to_string()).await;
            return;
        }
    };

    if *cancel_rx.borrow() {
        return;
    }

    if let Err(err) =
        execute_pre_payment_and_handoff(&backend, &entry, &hand_id, &mut cancel_rx).await
    {
        mark_failed(&entry, &err.to_string()).await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitOutcome {
    Elapsed,
    Triggered,
    Cancelled,
}

async fn run_at_trigger(
    backend: &Arc<dyn ControlPlaneBackend>,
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
    let hand_id = ensure_watch_hand(backend, entry, EngineMode::Full).await?;

    if first_wait != WaitOutcome::Triggered
        && Utc::now() < run_at
        && wait_until_or_trigger(run_at, cancel_rx, &entry.trigger_now).await
            == WaitOutcome::Cancelled
    {
        return Ok(None);
    }

    // Refresh target URL right at trigger time.
    let _ = backend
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
    backend: &Arc<dyn ControlPlaneBackend>,
    entry: &Arc<ManagedScheduleEntry>,
    interval_ms: u64,
    max_attempts: Option<u32>,
    watch_mode: EngineMode,
    condition: &WatchCondition,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<Option<HandId>> {
    let hand_id = ensure_watch_hand(backend, entry, watch_mode).await?;
    let interval = Duration::from_millis(interval_ms.max(MIN_POLL_INTERVAL_MS));

    loop {
        if *cancel_rx.borrow() {
            return Ok(None);
        }

        let attempt = increment_attempt(entry).await;
        if attempt > 1 {
            let _ = backend
                .navigate(
                    &hand_id,
                    NavigateRequest {
                        url: Some(entry.spec.url.clone()),
                        action: NavigateAction::Goto,
                    },
                )
                .await?;
        }

        let snap = fetch_full_snapshot(backend, &hand_id).await?;
        record_snapshot_meta(entry, &snap).await;

        if let Some(keyword) = detect_captcha_keyword(&snap, &entry.spec.captcha_guard_keywords) {
            pause_for_human_verification(backend, entry, &hand_id, &keyword, cancel_rx).await?;
            if *cancel_rx.borrow() {
                return Ok(None);
            }
            continue;
        }

        if evaluate_watch_condition(&snap, condition) {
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
    backend: &Arc<dyn ControlPlaneBackend>,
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

    ensure_full_engine_for_handoff(backend, hand_id).await?;

    let total_steps = entry.spec.pre_payment_actions.len();
    loop {
        if *cancel_rx.borrow() {
            return Ok(());
        }
        let idx = *entry.next_action_index.read().await;
        if idx >= total_steps {
            break;
        }

        let snap = fetch_full_snapshot(backend, hand_id).await?;
        record_snapshot_meta(entry, &snap).await;

        if let Some(keyword) = detect_captcha_keyword(&snap, &entry.spec.captcha_guard_keywords) {
            pause_for_human_verification(backend, entry, hand_id, &keyword, cancel_rx).await?;
            continue;
        }

        let step = &entry.spec.pre_payment_actions[idx];
        execute_single_watch_step(backend, hand_id, &snap, step).await?;
        *entry.next_action_index.write().await = idx + 1;
    }

    // Final CAPTCHA guard check before payment handoff.
    let final_snap = fetch_full_snapshot(backend, hand_id).await?;
    record_snapshot_meta(entry, &final_snap).await;
    if let Some(keyword) = detect_captcha_keyword(&final_snap, &entry.spec.captcha_guard_keywords) {
        pause_for_human_verification(backend, entry, hand_id, &keyword, cancel_rx).await?;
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
    let takeover = backend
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
        if hand.state == HandState::Hibernated {
            let _ = backend
                .resume(
                    &existing_id,
                    ResumeRequest {
                        human_note: Some(format!("woken by schedule `{}`", entry.spec.name)),
                        snapshot: false,
                    },
                )
                .await?;
        }
        let _ = backend
            .navigate(
                &existing_id,
                NavigateRequest {
                    url: Some(entry.spec.url.clone()),
                    action: NavigateAction::Goto,
                },
            )
            .await?;
        entry.summary.write().await.hand_id = Some(existing_id.clone());
        return Ok(existing_id);
    }

    let created = backend
        .create_hand(CreateHandRequest {
            name: format!("watch-{}", entry.spec.name),
            enclave: entry.spec.enclave.clone(),
            url: Some(entry.spec.url.clone()),
            engine_mode,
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
                    reason: Some("upgrade Eco watcher to Full Chromium for interactive checkout & human payment handoff".to_owned()),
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
    backend: &Arc<dyn ControlPlaneBackend>,
    entry: &Arc<ManagedScheduleEntry>,
    hand_id: &HandId,
    keyword: &str,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SahasraResult<()> {
    ensure_full_engine_for_handoff(backend, hand_id).await?;
    let reason = format!(
        "Human verification / anti-bot guard triggered (`{keyword}`) on `{}` — manual completion required",
        entry.spec.name
    );
    let takeover = backend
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

async fn mark_failed(entry: &ManagedScheduleEntry, error: &str) {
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

async fn dispatch_desktop_notification(title: &str, message: &str) {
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
        };
        let err = validate_schedule_request(req).expect_err("expected <500ms poll rejection");
        assert!(err.to_string().contains("500"));
    }

    #[test]
    fn sanitizes_os_notification_quotes_and_newlines() {
        let cleaned = sanitize_notification_text("Order \"#1\"\\\nready!");
        assert!(!cleaned.contains('"'));
        assert!(!cleaned.contains('\\'));
        assert!(!cleaned.contains('\n'));
    }
}
