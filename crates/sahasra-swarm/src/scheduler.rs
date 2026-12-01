//! Bounded parallel Scatter-Gather Swarm scheduler built on [`HandSupervisor`]
//! and [`SwarmEventBus`].

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use sahasra_core::{
    ActRequest, AuditRecord, AuthContext, CallerSource, CreateHandRequest, DaemonEvent, EngineMode,
    HandId, InteractionMode, SahasraError, SahasraResult, SnapshotRequest, SnapshotResponse,
    SwarmRunRequest, SwarmRunStatus, SwarmTaskFile, SwarmTaskResult, SwarmTaskSpec, SwarmTaskState,
};
use sahasra_runtime::HandSupervisor;
use serde_json::json;
use tokio::sync::{Mutex, RwLock, Semaphore, watch};
use tokio::task::JoinSet;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bus::SwarmEventBus;

/// Default per-task execution timeout (5 minutes, matching `docs/05-mvp-specification.md` §2.2).
pub const DEFAULT_TASK_TIMEOUT: Duration = Duration::from_secs(300);

/// Default maximum number of automatic retries on retryable errors (`err.is_retryable()`).
pub const DEFAULT_MAX_RETRIES: u32 = 1;

/// Default base delay for bounded exponential retry backoff.
pub const DEFAULT_RETRY_BACKOFF_BASE: Duration = Duration::from_millis(250);

const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(30);
const TAKEOVER_REQUIRED_MARKER: &str = "POLICY_TAKEOVER_REQUIRED";

/// Runtime execution knobs governing timeouts, retry backoff, and post-task Hand cleanup
/// for [`SwarmScheduler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmExecutionConfig {
    pub default_timeout: Duration,
    pub max_retries: u32,
    pub retry_backoff_base: Duration,
    pub cleanup_hands_on_finish: bool,
}

impl Default for SwarmExecutionConfig {
    fn default() -> Self {
        Self {
            default_timeout: DEFAULT_TASK_TIMEOUT,
            max_retries: DEFAULT_MAX_RETRIES,
            retry_backoff_base: DEFAULT_RETRY_BACKOFF_BASE,
            cleanup_hands_on_finish: true,
        }
    }
}

impl SwarmExecutionConfig {
    /// Derives a [`SwarmExecutionConfig`] from a validated [`SwarmTaskFile`] manifest.
    pub const fn from_task_file(file: &SwarmTaskFile) -> Self {
        Self {
            default_timeout: Duration::from_secs(file.swarm.timeout_secs),
            max_retries: file.swarm.retry_max,
            retry_backoff_base: DEFAULT_RETRY_BACKOFF_BASE,
            cleanup_hands_on_finish: true,
        }
    }
}

/// Converts a declarative [`SwarmTaskFile`] into an executable [`SwarmRunRequest`]
/// after validating all manifest invariants.
pub fn request_from_task_file(file: &SwarmTaskFile) -> SahasraResult<SwarmRunRequest> {
    file.validate()?;
    Ok(SwarmRunRequest {
        concurrency: file.swarm.concurrency,
        enclave: file.swarm.default_enclave.clone(),
        tasks: file.tasks.clone(),
    })
}

#[derive(Debug)]
struct SwarmHandleInner {
    swarm_id: String,
    status: RwLock<SwarmRunStatus>,
    persist_lock: Mutex<()>,
    cancel_tx: watch::Sender<bool>,
    done_tx: watch::Sender<bool>,
}

/// Live handle tracking an active or completed Swarm run inside [`SwarmScheduler`].
#[derive(Debug, Clone)]
pub struct SwarmHandle {
    inner: Arc<SwarmHandleInner>,
}

impl SwarmHandle {
    fn new(initial_status: SwarmRunStatus) -> Self {
        let swarm_id = initial_status.swarm_id.clone();
        let (cancel_tx, _) = watch::channel(false);
        let (done_tx, _) = watch::channel(false);
        Self {
            inner: Arc::new(SwarmHandleInner {
                swarm_id,
                status: RwLock::new(initial_status),
                persist_lock: Mutex::new(()),
                cancel_tx,
                done_tx,
            }),
        }
    }

    /// Returns the unique identifier (`sw_<short-uuid>`) of this Swarm run.
    pub fn swarm_id(&self) -> &str {
        &self.inner.swarm_id
    }

    /// Returns `true` if cancellation has been signaled for this Swarm run.
    pub fn is_cancelled(&self) -> bool {
        *self.inner.cancel_tx.borrow()
    }

    /// Returns `true` if all worker tasks for this Swarm run have finished.
    pub fn is_done(&self) -> bool {
        *self.inner.done_tx.borrow()
    }

    /// Returns a point-in-time snapshot of the Swarm's [`SwarmRunStatus`].
    pub async fn status(&self) -> SwarmRunStatus {
        self.inner.status.read().await.clone()
    }

    /// Waits until all worker tasks for this Swarm run finish, then returns the final status.
    pub async fn wait(&self) -> SwarmRunStatus {
        let mut done_rx = self.inner.done_tx.subscribe();
        while !*done_rx.borrow() {
            if done_rx.changed().await.is_err() {
                break;
            }
        }
        self.status().await
    }
}

/// Bounded parallel Scatter-Gather Swarm scheduler coordinating concurrent Browser Hands
/// through [`HandSupervisor`] with SQLite Vault persistence and [`SwarmEventBus`] telemetry.
#[derive(Debug)]
pub struct SwarmScheduler {
    supervisor: Arc<HandSupervisor>,
    event_bus: Arc<SwarmEventBus>,
    config: SwarmExecutionConfig,
    runs: DashMap<String, SwarmHandle>,
}

impl SwarmScheduler {
    /// Creates a new [`SwarmScheduler`] with explicit execution settings.
    pub fn new(
        supervisor: Arc<HandSupervisor>,
        event_bus: Arc<SwarmEventBus>,
        config: SwarmExecutionConfig,
    ) -> Self {
        Self {
            supervisor,
            event_bus,
            config,
            runs: DashMap::new(),
        }
    }

    /// Creates a new [`SwarmScheduler`] using [`SwarmExecutionConfig::default`].
    pub fn with_default_config(
        supervisor: Arc<HandSupervisor>,
        event_bus: Arc<SwarmEventBus>,
    ) -> Self {
        Self::new(supervisor, event_bus, SwarmExecutionConfig::default())
    }

    /// Returns a reference to the backing [`HandSupervisor`].
    pub const fn supervisor(&self) -> &Arc<HandSupervisor> {
        &self.supervisor
    }

    /// Returns a reference to the [`SwarmEventBus`].
    pub const fn event_bus(&self) -> &Arc<SwarmEventBus> {
        &self.event_bus
    }

    /// Returns the active [`SwarmExecutionConfig`].
    pub const fn config(&self) -> &SwarmExecutionConfig {
        &self.config
    }

    /// Validates `req`, persists an initial [`SwarmRunStatus`] to `VaultStore`,
    /// spawns bounded parallel worker tasks limited by `req.concurrency`, and returns
    /// the initial status immediately.
    pub async fn submit(
        &self,
        auth: AuthContext,
        source: CallerSource,
        req: SwarmRunRequest,
    ) -> SahasraResult<SwarmRunStatus> {
        validate_swarm_request(&req)?;

        let swarm_id = generate_swarm_id();
        let initial_results: Vec<SwarmTaskResult> = req
            .tasks
            .iter()
            .map(|task| SwarmTaskResult {
                task_id: task.id.clone(),
                hand_id: None,
                state: SwarmTaskState::Queued,
                url: Some(task.url.clone()),
                elapsed_ms: 0,
                snapshot_rev: None,
                output: None,
                error: None,
            })
            .collect();

        let initial_status = SwarmRunStatus {
            swarm_id: swarm_id.clone(),
            total: initial_results.len(),
            completed: 0,
            failed: 0,
            running: 0,
            results: initial_results,
        };

        self.supervisor
            .vault()
            .upsert_swarm_status(&initial_status)
            .await?;

        let handle = SwarmHandle::new(initial_status.clone());
        self.runs.insert(swarm_id.clone(), handle.clone());

        publish_swarm_audit(
            &self.event_bus,
            &req.enclave,
            None,
            &auth.principal,
            "swarm.submit",
            "queued",
            json!({
                "swarm_id": swarm_id,
                "total": initial_status.total,
                "concurrency": req.concurrency,
            }),
        );

        let supervisor = Arc::clone(&self.supervisor);
        let event_bus = Arc::clone(&self.event_bus);
        let config = self.config.clone();

        tokio::spawn(async move {
            drive_swarm_run(supervisor, event_bus, config, handle, auth, source, req).await;
        });

        Ok(initial_status)
    }

    /// Submits a Swarm run and awaits completion of all worker tasks before returning
    /// the aggregated [`SwarmRunStatus`].
    pub async fn run_and_wait(
        &self,
        auth: AuthContext,
        source: CallerSource,
        req: SwarmRunRequest,
    ) -> SahasraResult<SwarmRunStatus> {
        let initial = self.submit(auth, source, req).await?;
        self.wait(&initial.swarm_id).await
    }

    /// Waits for an active Swarm run to complete, or fetches a previously persisted
    /// [`SwarmRunStatus`] from `VaultStore` if not tracked in memory.
    pub async fn wait(&self, swarm_id: &str) -> SahasraResult<SwarmRunStatus> {
        if let Some(handle) = self.runs.get(swarm_id).map(|entry| entry.value().clone()) {
            return Ok(handle.wait().await);
        }
        self.status(swarm_id).await
    }

    /// Returns the latest [`SwarmRunStatus`] for `swarm_id`, checking the in-memory run table
    /// first and falling back to `VaultStore::get_swarm_status`.
    pub async fn status(&self, swarm_id: &str) -> SahasraResult<SwarmRunStatus> {
        if let Some(handle) = self.runs.get(swarm_id).map(|entry| entry.value().clone()) {
            return Ok(handle.status().await);
        }

        self.supervisor
            .vault()
            .get_swarm_status(swarm_id)
            .await?
            .ok_or_else(|| SahasraError::HandNotFound(format!("swarm `{swarm_id}` not found")))
    }

    /// Lists up to `limit` most recently updated [`SwarmRunStatus`] records, overlaying
    /// live in-memory progress onto persisted `VaultStore` rows.
    pub async fn list(&self, limit: usize) -> SahasraResult<Vec<SwarmRunStatus>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let persisted = self.supervisor.vault().list_swarm_statuses(limit).await?;
        let mut results = Vec::with_capacity(persisted.len());
        let mut seen = HashSet::with_capacity(persisted.len());

        for stored in persisted {
            seen.insert(stored.swarm_id.clone());
            if let Some(handle) = self
                .runs
                .get(&stored.swarm_id)
                .map(|entry| entry.value().clone())
            {
                results.push(handle.status().await);
            } else {
                results.push(stored);
            }
        }

        if results.len() < limit {
            let active_handles: Vec<SwarmHandle> = self
                .runs
                .iter()
                .filter(|entry| !seen.contains(entry.key()))
                .map(|entry| entry.value().clone())
                .collect();
            for handle in active_handles {
                if results.len() >= limit {
                    break;
                }
                results.push(handle.status().await);
            }
        }

        Ok(results)
    }

    /// Signals cancellation for `swarm_id`, transitions any remaining `Queued` tasks to
    /// [`SwarmTaskState::Cancelled`], persists the updated status to `VaultStore`, and
    /// returns the updated [`SwarmRunStatus`].
    pub async fn cancel(&self, swarm_id: &str) -> SahasraResult<SwarmRunStatus> {
        let Some(handle) = self.runs.get(swarm_id).map(|entry| entry.value().clone()) else {
            return self
                .supervisor
                .vault()
                .get_swarm_status(swarm_id)
                .await?
                .ok_or_else(|| {
                    SahasraError::HandNotFound(format!("swarm `{swarm_id}` not found"))
                });
        };

        let _ = handle.inner.cancel_tx.send(true);

        {
            let mut guard = handle.inner.status.write().await;
            for item in &mut guard.results {
                if item.state == SwarmTaskState::Queued {
                    item.state = SwarmTaskState::Cancelled;
                }
            }
            recompute_counts(&mut guard);
        }

        let updated = persist_latest_status_checked(&handle, &self.supervisor).await?;

        publish_swarm_audit(
            &self.event_bus,
            &self.supervisor.config().default_enclave,
            None,
            "swarm-scheduler",
            "swarm.cancel",
            "cancelled",
            json!({
                "swarm_id": swarm_id,
                "completed": updated.completed,
                "failed": updated.failed,
                "running": updated.running,
            }),
        );

        Ok(updated)
    }
}

async fn drive_swarm_run(
    supervisor: Arc<HandSupervisor>,
    event_bus: Arc<SwarmEventBus>,
    config: SwarmExecutionConfig,
    handle: SwarmHandle,
    auth: AuthContext,
    source: CallerSource,
    req: SwarmRunRequest,
) {
    let semaphore = Arc::new(Semaphore::new(req.concurrency));
    let mut workers = JoinSet::new();

    for (task_idx, task) in req.tasks.into_iter().enumerate() {
        let supervisor = Arc::clone(&supervisor);
        let event_bus = Arc::clone(&event_bus);
        let config = config.clone();
        let handle = handle.clone();
        let semaphore = Arc::clone(&semaphore);
        let auth = auth.clone();
        let default_enclave = req.enclave.clone();

        workers.spawn(async move {
            run_task_worker(
                supervisor,
                event_bus,
                config,
                handle,
                semaphore,
                auth,
                source,
                default_enclave,
                task_idx,
                task,
            )
            .await;
        });
    }

    while let Some(joined) = workers.join_next().await {
        if let Err(err) = joined {
            warn!(swarm_id = %handle.swarm_id(), error = %err, "swarm worker task panicked");
        }
    }

    let final_status = persist_latest_status(&handle, &supervisor).await;
    let _ = handle.inner.done_tx.send(true);

    let outcome = if final_status.failed > 0 {
        "completed_with_failures"
    } else if handle.is_cancelled() {
        "cancelled"
    } else {
        "ok"
    };

    publish_swarm_audit(
        &event_bus,
        &req.enclave,
        None,
        &auth.principal,
        "swarm.finish",
        outcome,
        json!({
            "swarm_id": final_status.swarm_id,
            "total": final_status.total,
            "completed": final_status.completed,
            "failed": final_status.failed,
            "running": final_status.running,
        }),
    );

    info!(
        swarm_id = %final_status.swarm_id,
        total = final_status.total,
        completed = final_status.completed,
        failed = final_status.failed,
        "swarm run settled"
    );
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_task_worker(
    supervisor: Arc<HandSupervisor>,
    event_bus: Arc<SwarmEventBus>,
    config: SwarmExecutionConfig,
    handle: SwarmHandle,
    semaphore: Arc<Semaphore>,
    auth: AuthContext,
    source: CallerSource,
    default_enclave: String,
    task_idx: usize,
    task: SwarmTaskSpec,
) {
    let mut cancel_rx = handle.inner.cancel_tx.subscribe();

    if *cancel_rx.borrow() {
        mark_task_cancelled(&handle, task_idx, &supervisor).await;
        return;
    }

    let permit = tokio::select! {
        biased;
        cancelled = wait_for_cancel(&mut cancel_rx) => {
            if cancelled {
                mark_task_cancelled(&handle, task_idx, &supervisor).await;
                return;
            }
            return;
        }
        acquired = Arc::clone(&semaphore).acquire_owned() => {
            if let Ok(permit) = acquired {
                permit
            } else {
                mark_task_cancelled(&handle, task_idx, &supervisor).await;
                return;
            }
        }
    };

    if *cancel_rx.borrow() {
        drop(permit);
        mark_task_cancelled(&handle, task_idx, &supervisor).await;
        return;
    }

    let enclave = task
        .enclave
        .clone()
        .unwrap_or_else(|| default_enclave.clone());
    let timeout_budget = task
        .timeout_secs
        .map_or(config.default_timeout, Duration::from_secs);
    let started = Instant::now();

    update_task_result(&handle, task_idx, &supervisor, |slot| {
        slot.state = SwarmTaskState::Running;
        slot.error = None;
    })
    .await;

    let active_hand: Arc<Mutex<Option<HandId>>> = Arc::new(Mutex::new(None));
    let outcome = tokio::time::timeout(
        timeout_budget,
        execute_task_with_retries(
            &supervisor,
            &config,
            &handle,
            task_idx,
            &auth,
            source,
            &enclave,
            &task,
            &active_hand,
            &mut cancel_rx,
        ),
    )
    .await;

    let elapsed_ms = duration_to_ms(started.elapsed());

    match outcome {
        Ok(TaskOutcome::Succeeded { hand_id, snapshot }) => {
            if config.cleanup_hands_on_finish {
                cleanup_hand_best_effort(&supervisor, &auth, &hand_id).await;
            }

            update_task_result(&handle, task_idx, &supervisor, |slot| {
                slot.hand_id = Some(hand_id.clone());
                slot.state = SwarmTaskState::Succeeded;
                slot.url = Some(snapshot.url.clone());
                slot.elapsed_ms = elapsed_ms;
                slot.snapshot_rev = Some(snapshot.rev);
                slot.output = Some(snapshot.text.clone());
                slot.error = None;
            })
            .await;

            publish_swarm_audit(
                &event_bus,
                &enclave,
                Some(hand_id),
                &auth.principal,
                "swarm.task",
                "succeeded",
                json!({
                    "swarm_id": handle.swarm_id(),
                    "task_id": task.id,
                    "elapsed_ms": elapsed_ms,
                    "snapshot_rev": snapshot.rev,
                }),
            );
        }
        Ok(TaskOutcome::Paused { hand_id, reason }) => {
            // Preserve the Hand in `HandState::Paused` + `InteractionMode::Takeover`
            // so a human operator can complete takeover and resume cleanly.
            update_task_result(&handle, task_idx, &supervisor, |slot| {
                slot.hand_id.clone_from(&hand_id);
                slot.state = SwarmTaskState::Paused;
                slot.url = Some(task.url.clone());
                slot.elapsed_ms = elapsed_ms;
                slot.error = Some(reason.clone());
            })
            .await;

            publish_swarm_audit(
                &event_bus,
                &enclave,
                hand_id,
                &auth.principal,
                "swarm.task",
                "paused",
                json!({
                    "swarm_id": handle.swarm_id(),
                    "task_id": task.id,
                    "elapsed_ms": elapsed_ms,
                    "reason": reason,
                }),
            );
        }
        Ok(TaskOutcome::Cancelled { hand_id }) => {
            if let Some(hid) = &hand_id
                && config.cleanup_hands_on_finish
            {
                cleanup_hand_best_effort(&supervisor, &auth, hid).await;
            }

            update_task_result(&handle, task_idx, &supervisor, |slot| {
                slot.hand_id.clone_from(&hand_id);
                slot.state = SwarmTaskState::Cancelled;
                slot.elapsed_ms = elapsed_ms;
            })
            .await;
        }
        Ok(TaskOutcome::Failed { hand_id, error }) => {
            if let Some(hid) = &hand_id
                && config.cleanup_hands_on_finish
            {
                cleanup_hand_best_effort(&supervisor, &auth, hid).await;
            }

            update_task_result(&handle, task_idx, &supervisor, |slot| {
                slot.hand_id.clone_from(&hand_id);
                slot.state = SwarmTaskState::Failed;
                slot.url = Some(task.url.clone());
                slot.elapsed_ms = elapsed_ms;
                slot.error = Some(error.clone());
            })
            .await;

            publish_swarm_audit(
                &event_bus,
                &enclave,
                hand_id,
                &auth.principal,
                "swarm.task",
                "failed",
                json!({
                    "swarm_id": handle.swarm_id(),
                    "task_id": task.id,
                    "elapsed_ms": elapsed_ms,
                    "error": error,
                }),
            );
        }
        Err(_) => {
            let timed_out_hand = active_hand.lock().await.take();
            if let Some(hid) = &timed_out_hand
                && config.cleanup_hands_on_finish
            {
                cleanup_hand_best_effort(&supervisor, &auth, hid).await;
            }

            let timeout_msg = format!(
                "task `{}` timed out after {}ms",
                task.id,
                duration_to_ms(timeout_budget)
            );
            update_task_result(&handle, task_idx, &supervisor, |slot| {
                slot.hand_id.clone_from(&timed_out_hand);
                slot.state = SwarmTaskState::Failed;
                slot.url = Some(task.url.clone());
                slot.elapsed_ms = elapsed_ms;
                slot.error = Some(timeout_msg.clone());
            })
            .await;

            publish_swarm_audit(
                &event_bus,
                &enclave,
                timed_out_hand,
                &auth.principal,
                "swarm.task",
                "timeout",
                json!({
                    "swarm_id": handle.swarm_id(),
                    "task_id": task.id,
                    "elapsed_ms": elapsed_ms,
                    "error": timeout_msg,
                }),
            );
        }
    }

    drop(permit);
}

enum TaskOutcome {
    Succeeded {
        hand_id: HandId,
        snapshot: SnapshotResponse,
    },
    Paused {
        hand_id: Option<HandId>,
        reason: String,
    },
    Cancelled {
        hand_id: Option<HandId>,
    },
    Failed {
        hand_id: Option<HandId>,
        error: String,
    },
}

#[allow(clippy::too_many_arguments)]
async fn execute_task_with_retries(
    supervisor: &HandSupervisor,
    config: &SwarmExecutionConfig,
    handle: &SwarmHandle,
    task_idx: usize,
    auth: &AuthContext,
    source: CallerSource,
    enclave: &str,
    task: &SwarmTaskSpec,
    active_hand: &Arc<Mutex<Option<HandId>>>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> TaskOutcome {
    let base_hand_name = task
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("{}-{}", handle.swarm_id(), task.id),
            ToOwned::to_owned,
        );

    for attempt in 0..=config.max_retries {
        if *cancel_rx.borrow() {
            let hid = active_hand.lock().await.take();
            return TaskOutcome::Cancelled { hand_id: hid };
        }

        let hand_name = if attempt == 0 {
            base_hand_name.clone()
        } else {
            format!("{base_hand_name}-retry{attempt}")
        };

        let attempt_res = run_single_attempt(
            supervisor,
            handle,
            task_idx,
            auth,
            source,
            enclave,
            &hand_name,
            task,
            active_hand,
        )
        .await;

        match attempt_res {
            Ok((hand_id, snapshot)) => {
                let _ = active_hand.lock().await.take();
                return TaskOutcome::Succeeded { hand_id, snapshot };
            }
            Err(err) if is_takeover_required(&err) => {
                let hand_id = active_hand.lock().await.take();
                return TaskOutcome::Paused {
                    hand_id,
                    reason: err.to_string(),
                };
            }
            Err(err) if err.is_retryable() && attempt < config.max_retries => {
                if let Some(hid) = active_hand.lock().await.take() {
                    cleanup_hand_best_effort(supervisor, auth, &hid).await;
                }

                let backoff = bounded_retry_backoff(config.retry_backoff_base, attempt);
                debug!(
                    swarm_id = %handle.swarm_id(),
                    task_id = %task.id,
                    attempt = attempt + 1,
                    max_retries = config.max_retries,
                    backoff_ms = duration_to_ms(backoff),
                    error = %err,
                    "retrying swarm task after retryable error"
                );

                tokio::select! {
                    biased;
                    cancelled = wait_for_cancel(cancel_rx) => {
                        if cancelled {
                            return TaskOutcome::Cancelled { hand_id: None };
                        }
                    }
                    () = tokio::time::sleep(backoff) => {}
                }
            }
            Err(err) => {
                let hand_id = active_hand.lock().await.take();
                return TaskOutcome::Failed {
                    hand_id,
                    error: err.to_string(),
                };
            }
        }
    }

    let hand_id = active_hand.lock().await.take();
    TaskOutcome::Failed {
        hand_id,
        error: format!("task `{}` exhausted retries", task.id),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_single_attempt(
    supervisor: &HandSupervisor,
    handle: &SwarmHandle,
    task_idx: usize,
    auth: &AuthContext,
    source: CallerSource,
    enclave: &str,
    hand_name: &str,
    task: &SwarmTaskSpec,
    active_hand: &Arc<Mutex<Option<HandId>>>,
) -> SahasraResult<(HandId, SnapshotResponse)> {
    // Launch without initial URL so `navigate` enforces supervised `pause_on_urls`
    // while preserving the allocated `HandId` for human takeover.
    let created = supervisor
        .create_hand(
            auth,
            source,
            CreateHandRequest {
                name: hand_name.to_owned(),
                enclave: enclave.to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await?;

    let hand_id = created.hand_id;
    *active_hand.lock().await = Some(hand_id.clone());

    {
        let mut guard = handle.inner.status.write().await;
        if let Some(slot) = guard.results.get_mut(task_idx) {
            slot.hand_id = Some(hand_id.clone());
        }
    }

    supervisor
        .navigate(auth, source, &hand_id, &task.url)
        .await?;

    if !task.actions.is_empty() {
        let act_req = ActRequest {
            actions: task.actions.clone(),
        };
        supervisor.act(auth, source, &hand_id, &act_req).await?;
    }

    let snapshot = supervisor
        .snapshot(auth, source, &hand_id, &SnapshotRequest::default())
        .await?;

    Ok((hand_id, snapshot))
}

fn validate_swarm_request(req: &SwarmRunRequest) -> SahasraResult<()> {
    if req.concurrency == 0 {
        return Err(SahasraError::InvalidConfig(
            "swarm concurrency must be at least 1".to_owned(),
        ));
    }
    if req.tasks.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "swarm run request must include at least one task".to_owned(),
        ));
    }
    if req.enclave.trim().is_empty() {
        return Err(SahasraError::InvalidConfig(
            "swarm enclave must not be empty".to_owned(),
        ));
    }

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
    }
    Ok(())
}

fn generate_swarm_id() -> String {
    let raw = Uuid::new_v4().simple().to_string();
    let short = &raw[..12];
    format!("sw_{short}")
}

fn is_takeover_required(err: &SahasraError) -> bool {
    matches!(err, SahasraError::PolicyDenied(msg) if msg.contains(TAKEOVER_REQUIRED_MARKER))
}

fn bounded_retry_backoff(base: Duration, attempt: u32) -> Duration {
    let multiplier = 1u32.checked_shl(attempt.min(10)).unwrap_or(1024);
    base.saturating_mul(multiplier).min(MAX_RETRY_BACKOFF)
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn recompute_counts(status: &mut SwarmRunStatus) {
    status.total = status.results.len();
    status.completed = status
        .results
        .iter()
        .filter(|item| item.state == SwarmTaskState::Succeeded)
        .count();
    status.failed = status
        .results
        .iter()
        .filter(|item| item.state == SwarmTaskState::Failed)
        .count();
    status.running = status
        .results
        .iter()
        .filter(|item| item.state == SwarmTaskState::Running)
        .count();
}

async fn update_task_result<F>(
    handle: &SwarmHandle,
    task_idx: usize,
    supervisor: &HandSupervisor,
    mutate: F,
) where
    F: FnOnce(&mut SwarmTaskResult),
{
    {
        let mut guard = handle.inner.status.write().await;
        if let Some(slot) = guard.results.get_mut(task_idx) {
            mutate(slot);
        }
        recompute_counts(&mut guard);
    }
    let _ = persist_latest_status(handle, supervisor).await;
}

async fn mark_task_cancelled(handle: &SwarmHandle, task_idx: usize, supervisor: &HandSupervisor) {
    {
        let mut guard = handle.inner.status.write().await;
        if let Some(slot) = guard.results.get_mut(task_idx)
            && matches!(slot.state, SwarmTaskState::Queued | SwarmTaskState::Running)
        {
            slot.state = SwarmTaskState::Cancelled;
        }
        recompute_counts(&mut guard);
    }
    let _ = persist_latest_status(handle, supervisor).await;
}

async fn persist_latest_status(
    handle: &SwarmHandle,
    supervisor: &HandSupervisor,
) -> SwarmRunStatus {
    let _persist_guard = handle.inner.persist_lock.lock().await;
    let latest = handle.inner.status.read().await.clone();
    if let Err(err) = supervisor.vault().upsert_swarm_status(&latest).await {
        warn!(
            swarm_id = %handle.swarm_id(),
            error = %err,
            "failed to persist SwarmRunStatus to VaultStore"
        );
    }
    latest
}

async fn persist_latest_status_checked(
    handle: &SwarmHandle,
    supervisor: &HandSupervisor,
) -> SahasraResult<SwarmRunStatus> {
    let _persist_guard = handle.inner.persist_lock.lock().await;
    let latest = handle.inner.status.read().await.clone();
    supervisor.vault().upsert_swarm_status(&latest).await?;
    Ok(latest)
}

async fn cleanup_hand_best_effort(
    supervisor: &HandSupervisor,
    auth: &AuthContext,
    hand_id: &HandId,
) {
    if let Err(err) = supervisor.close_hand(auth, hand_id).await {
        debug!(
            hand_id = %hand_id,
            error = %err,
            "best-effort close_hand after swarm task returned non-fatal error"
        );
    }
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) -> bool {
    if *cancel_rx.borrow() {
        return true;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return true;
        }
    }
    *cancel_rx.borrow()
}

fn publish_swarm_audit(
    event_bus: &SwarmEventBus,
    enclave: &str,
    hand_id: Option<HandId>,
    actor: &str,
    action: &str,
    outcome: &str,
    metadata: serde_json::Value,
) {
    event_bus.publish(DaemonEvent::AuditLogged {
        record: AuditRecord::new(enclave, hand_id, actor, action, outcome, metadata),
    });
}
