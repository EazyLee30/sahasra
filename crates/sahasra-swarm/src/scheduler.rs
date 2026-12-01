//! Bounded-concurrency Swarm fan-out scheduler with entitlement gating, per-task timeouts,
//! exponential backoff retries, cooperative cancellation, and live `DaemonEvent` streaming.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use sahasra_core::{
    AuditRecord, CommercialFeature, DaemonEvent, EntitlementGate, HandId, HandState,
    InteractionMode, SahasraError, SwarmRunRequest, SwarmRunStatus, SwarmTaskFile, SwarmTaskResult,
    SwarmTaskSpec, SwarmTaskState,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::error::{SwarmError, SwarmResult};
use crate::executor::{HandTaskExecutor, HandTaskInput, HandTaskOutput};

const DEFAULT_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_RETRY_MAX: u32 = 1;
const DEFAULT_RETRY_BASE_BACKOFF_MS: u64 = 50;
const DEFAULT_RETRY_MAX_BACKOFF_MS: u64 = 5_000;
const DEFAULT_COMMUNITY_MAX_CONCURRENT_HANDS: usize = 8;
const DEFAULT_LICENSED_MAX_CONCURRENT_HANDS: usize = 64;
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;

/// Runtime tuning and tier concurrency limits for [`SwarmScheduler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwarmSchedulerConfig {
    pub default_timeout_ms: u64,
    pub retry_max: u32,
    pub retry_base_backoff_ms: u64,
    pub retry_max_backoff_ms: u64,
    pub community_max_concurrent_hands: usize,
    pub licensed_max_concurrent_hands: usize,
    pub event_channel_capacity: usize,
}

impl Default for SwarmSchedulerConfig {
    fn default() -> Self {
        Self {
            default_timeout_ms: DEFAULT_TIMEOUT_MS,
            retry_max: DEFAULT_RETRY_MAX,
            retry_base_backoff_ms: DEFAULT_RETRY_BASE_BACKOFF_MS,
            retry_max_backoff_ms: DEFAULT_RETRY_MAX_BACKOFF_MS,
            community_max_concurrent_hands: DEFAULT_COMMUNITY_MAX_CONCURRENT_HANDS,
            licensed_max_concurrent_hands: DEFAULT_LICENSED_MAX_CONCURRENT_HANDS,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }
}

/// Handle to an asynchronously spawned Swarm run returned by [`SwarmScheduler::spawn_run`].
#[derive(Debug)]
pub struct SwarmRunHandle {
    swarm_id: String,
    join_handle: JoinHandle<SwarmResult<SwarmRunStatus>>,
}

impl SwarmRunHandle {
    /// Returns the unique identifier of this Swarm run.
    pub fn swarm_id(&self) -> &str {
        &self.swarm_id
    }

    /// Awaits completion of all tasks in this Swarm run and returns the final [`SwarmRunStatus`].
    pub async fn wait(self) -> SwarmResult<SwarmRunStatus> {
        match self.join_handle.await {
            Ok(result) => result,
            Err(err) if err.is_cancelled() => Err(SwarmError::Cancelled(self.swarm_id)),
            Err(err) => Err(SwarmError::Core(SahasraError::Internal(format!(
                "swarm run `{}` coordinator join error: {err}",
                self.swarm_id
            )))),
        }
    }
}

#[derive(Debug)]
struct SwarmRunRecord {
    swarm_id: String,
    enclave: String,
    created_at: DateTime<Utc>,
    task_order: Vec<String>,
    results: DashMap<String, SwarmTaskResult>,
    cancel_tx: watch::Sender<bool>,
    cancelled: AtomicBool,
    finished: AtomicBool,
}

impl SwarmRunRecord {
    fn new(
        swarm_id: String,
        enclave: String,
        tasks: &[SwarmTaskSpec],
        cancel_tx: watch::Sender<bool>,
    ) -> Self {
        let mut task_order = Vec::with_capacity(tasks.len());
        let results = DashMap::with_capacity(tasks.len());
        for task in tasks {
            task_order.push(task.id.clone());
            results.insert(
                task.id.clone(),
                SwarmTaskResult {
                    task_id: task.id.clone(),
                    hand_id: None,
                    state: SwarmTaskState::Queued,
                    url: non_empty_url(&task.url),
                    elapsed_ms: 0,
                    snapshot_rev: None,
                    output: None,
                    error: None,
                },
            );
        }

        Self {
            swarm_id,
            enclave,
            created_at: Utc::now(),
            task_order,
            results,
            cancel_tx,
            cancelled: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        }
    }

    fn snapshot(&self) -> SwarmRunStatus {
        let mut results = Vec::with_capacity(self.task_order.len());
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut running = 0usize;

        for task_id in &self.task_order {
            if let Some(entry) = self.results.get(task_id) {
                let item = entry.value().clone();
                match item.state {
                    SwarmTaskState::Succeeded => completed += 1,
                    SwarmTaskState::Failed => failed += 1,
                    SwarmTaskState::Running => running += 1,
                    SwarmTaskState::Queued | SwarmTaskState::Paused | SwarmTaskState::Cancelled => {
                    }
                }
                results.push(item);
            }
        }

        SwarmRunStatus {
            swarm_id: self.swarm_id.clone(),
            total: self.task_order.len(),
            completed,
            failed,
            running,
            results,
        }
    }

    fn update_task<F>(&self, task_id: &str, update: F)
    where
        F: FnOnce(&mut SwarmTaskResult),
    {
        if let Some(mut entry) = self.results.get_mut(task_id) {
            update(entry.value_mut());
        }
    }

    fn finalize_incomplete_after_panic(&self) {
        for task_id in &self.task_order {
            if let Some(mut entry) = self.results.get_mut(task_id) {
                let item = entry.value_mut();
                if matches!(item.state, SwarmTaskState::Queued | SwarmTaskState::Running) {
                    item.state = SwarmTaskState::Failed;
                    item.error = Some("swarm worker task terminated unexpectedly".to_owned());
                }
            }
        }
    }
}

/// Bounded-concurrency Swarm fan-out scheduler coordinating parallel Hand execution.
#[derive(Debug, Clone)]
pub struct SwarmScheduler {
    executor: Arc<dyn HandTaskExecutor>,
    entitlement_gate: EntitlementGate,
    config: SwarmSchedulerConfig,
    runs: Arc<DashMap<String, Arc<SwarmRunRecord>>>,
    event_tx: broadcast::Sender<DaemonEvent>,
}

impl SwarmScheduler {
    /// Creates a new [`SwarmScheduler`] with an internal [`DaemonEvent`] broadcast channel.
    pub fn new(
        executor: Arc<dyn HandTaskExecutor>,
        entitlement_gate: EntitlementGate,
        config: SwarmSchedulerConfig,
    ) -> Self {
        let capacity = config.event_channel_capacity.max(1);
        let (event_tx, _) = broadcast::channel(capacity);
        Self::with_event_sender(executor, entitlement_gate, config, event_tx)
    }

    /// Creates a new [`SwarmScheduler`] connected to a caller-supplied [`DaemonEvent`] bus.
    pub fn with_event_sender(
        executor: Arc<dyn HandTaskExecutor>,
        entitlement_gate: EntitlementGate,
        config: SwarmSchedulerConfig,
        event_tx: broadcast::Sender<DaemonEvent>,
    ) -> Self {
        Self {
            executor,
            entitlement_gate,
            config,
            runs: Arc::new(DashMap::new()),
            event_tx,
        }
    }

    /// Subscribes to live [`DaemonEvent`] notifications emitted by this scheduler.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_tx.subscribe()
    }

    /// Returns a cloned handle to the underlying [`DaemonEvent`] broadcast sender.
    pub fn event_sender(&self) -> broadcast::Sender<DaemonEvent> {
        self.event_tx.clone()
    }

    /// Returns the maximum permitted concurrent Hand count for the active license tier.
    pub fn max_allowed_concurrency(&self) -> usize {
        if self
            .entitlement_gate
            .check(CommercialFeature::DeskAdvancedSwarmGrid)
            .allowed
        {
            self.config.licensed_max_concurrent_hands
        } else {
            self.config.community_max_concurrent_hands
        }
    }

    /// Validates that `requested` concurrency is non-zero and permitted by the active entitlement.
    pub fn validate_concurrency(&self, requested: usize) -> SwarmResult<usize> {
        self.entitlement_gate
            .require(CommercialFeature::LocalEnclaveAndSwarm)?;

        if requested == 0 {
            return Err(SwarmError::InvalidConfig(
                "swarm concurrency must be at least 1".to_owned(),
            ));
        }

        let allowed = self.max_allowed_concurrency();
        if requested > allowed {
            let decision = self
                .entitlement_gate
                .check(CommercialFeature::DeskAdvancedSwarmGrid);
            let hint = if decision.upgrade_hint.is_empty() {
                format!(
                    "requested concurrency {requested} exceeds configured limit of {allowed} concurrent hands"
                )
            } else {
                format!(
                    "{} (current edition concurrency limit: {allowed})",
                    decision.upgrade_hint
                )
            };

            return Err(SwarmError::EntitlementLimitExceeded {
                feature: CommercialFeature::DeskAdvancedSwarmGrid,
                current_edition: self.entitlement_gate.edition(),
                limit: allowed,
                requested,
                hint,
            });
        }

        Ok(requested)
    }

    /// Validates and spawns a Swarm fan-out run asynchronously, returning a [`SwarmRunHandle`].
    pub fn spawn_run(&self, request: SwarmRunRequest) -> SwarmResult<SwarmRunHandle> {
        self.spawn_run_with_options(
            request,
            self.config.default_timeout_ms,
            self.config.retry_max,
            None,
        )
    }

    /// Executes a [`SwarmRunRequest`] to completion and returns its final [`SwarmRunStatus`].
    pub async fn run(&self, request: SwarmRunRequest) -> SwarmResult<SwarmRunStatus> {
        let handle = self.spawn_run(request)?;
        handle.wait().await
    }

    /// Validates and executes a declarative [`SwarmTaskFile`] manifest to completion.
    pub async fn run_manifest(&self, manifest: &SwarmTaskFile) -> SwarmResult<SwarmRunStatus> {
        manifest.validate()?;

        let request = SwarmRunRequest {
            concurrency: manifest.swarm.concurrency,
            enclave: manifest.swarm.default_enclave.clone(),
            tasks: manifest.tasks.clone(),
        };
        let timeout_ms = if manifest.swarm.timeout_secs == 0 {
            self.config.default_timeout_ms
        } else {
            manifest.swarm.timeout_secs.saturating_mul(1_000)
        };

        let handle = self.spawn_run_with_options(
            request,
            timeout_ms,
            manifest.swarm.retry_max,
            Some(manifest.swarm.name.as_str()),
        )?;
        handle.wait().await
    }

    /// Returns a live point-in-time [`SwarmRunStatus`] snapshot for `swarm_id`.
    pub fn status(&self, swarm_id: &str) -> SwarmResult<SwarmRunStatus> {
        let record = self
            .runs
            .get(swarm_id)
            .map(|entry| Arc::clone(entry.value()))
            .ok_or_else(|| SwarmError::SwarmNotFound(swarm_id.to_owned()))?;
        Ok(record.snapshot())
    }

    /// Returns deterministic point-in-time snapshots of all known Swarm runs ordered by creation time.
    pub fn list_runs(&self) -> Vec<SwarmRunStatus> {
        let mut records: Vec<Arc<SwarmRunRecord>> = self
            .runs
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        records.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.swarm_id.cmp(&right.swarm_id))
        });
        records
            .into_iter()
            .map(|record| record.snapshot())
            .collect()
    }

    /// Cooperatively cancels an active Swarm run.
    ///
    /// Returns `Ok(true)` if cancellation was triggered, `Ok(false)` if the run had already
    /// finished or been cancelled, or [`SwarmError::SwarmNotFound`] if `swarm_id` is unknown.
    pub fn cancel(&self, swarm_id: &str) -> SwarmResult<bool> {
        let record = self
            .runs
            .get(swarm_id)
            .map(|entry| Arc::clone(entry.value()))
            .ok_or_else(|| SwarmError::SwarmNotFound(swarm_id.to_owned()))?;

        if record.finished.load(Ordering::Acquire) {
            return Ok(false);
        }

        if record
            .cancelled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }

        let _ = record.cancel_tx.send(true);
        emit_audit(
            &self.event_tx,
            &record.enclave,
            None,
            "swarm.cancel",
            "cancelling",
            serde_json::json!({
                "swarm_id": record.swarm_id,
            }),
        );
        info!(swarm_id = %record.swarm_id, "cooperative swarm cancellation requested");
        Ok(true)
    }

    fn spawn_run_with_options(
        &self,
        request: SwarmRunRequest,
        default_timeout_ms: u64,
        retry_max: u32,
        manifest_name: Option<&str>,
    ) -> SwarmResult<SwarmRunHandle> {
        let concurrency = self.validate_concurrency(request.concurrency)?;
        validate_run_request(&request)?;

        let swarm_id = format!("sw-{}", Uuid::new_v4().simple());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let record = Arc::new(SwarmRunRecord::new(
            swarm_id.clone(),
            request.enclave.clone(),
            &request.tasks,
            cancel_tx,
        ));
        self.runs.insert(swarm_id.clone(), Arc::clone(&record));

        emit_audit(
            &self.event_tx,
            &request.enclave,
            None,
            "swarm.start",
            "started",
            serde_json::json!({
                "swarm_id": swarm_id,
                "manifest_name": manifest_name,
                "concurrency": concurrency,
                "total_tasks": request.tasks.len(),
                "timeout_ms": default_timeout_ms,
                "retry_max": retry_max,
            }),
        );

        let coordinator_ctx = CoordinatorContext {
            record,
            executor: Arc::clone(&self.executor),
            event_tx: self.event_tx.clone(),
            default_enclave: request.enclave,
            concurrency,
            default_timeout_ms,
            retry_max,
            retry_base_backoff_ms: self.config.retry_base_backoff_ms,
            retry_max_backoff_ms: self.config.retry_max_backoff_ms,
            cancel_rx,
        };

        let join_handle = tokio::spawn(run_swarm_coordinator(coordinator_ctx, request.tasks));

        Ok(SwarmRunHandle {
            swarm_id,
            join_handle,
        })
    }
}

struct CoordinatorContext {
    record: Arc<SwarmRunRecord>,
    executor: Arc<dyn HandTaskExecutor>,
    event_tx: broadcast::Sender<DaemonEvent>,
    default_enclave: String,
    concurrency: usize,
    default_timeout_ms: u64,
    retry_max: u32,
    retry_base_backoff_ms: u64,
    retry_max_backoff_ms: u64,
    cancel_rx: watch::Receiver<bool>,
}

struct TaskWorkerContext {
    record: Arc<SwarmRunRecord>,
    executor: Arc<dyn HandTaskExecutor>,
    event_tx: broadcast::Sender<DaemonEvent>,
    semaphore: Arc<Semaphore>,
    default_enclave: String,
    default_timeout_ms: u64,
    retry_max: u32,
    retry_base_backoff_ms: u64,
    retry_max_backoff_ms: u64,
    cancel_rx: watch::Receiver<bool>,
}

enum AttemptOutcome {
    Succeeded(HandTaskOutput),
    Failed(SwarmError),
    Cancelled,
}

async fn run_swarm_coordinator(
    ctx: CoordinatorContext,
    tasks: Vec<SwarmTaskSpec>,
) -> SwarmResult<SwarmRunStatus> {
    let semaphore = Arc::new(Semaphore::new(ctx.concurrency));
    let mut join_set = JoinSet::new();

    for task in tasks {
        let worker_ctx = TaskWorkerContext {
            record: Arc::clone(&ctx.record),
            executor: Arc::clone(&ctx.executor),
            event_tx: ctx.event_tx.clone(),
            semaphore: Arc::clone(&semaphore),
            default_enclave: ctx.default_enclave.clone(),
            default_timeout_ms: ctx.default_timeout_ms,
            retry_max: ctx.retry_max,
            retry_base_backoff_ms: ctx.retry_base_backoff_ms,
            retry_max_backoff_ms: ctx.retry_max_backoff_ms,
            cancel_rx: ctx.cancel_rx.clone(),
        };
        join_set.spawn(execute_swarm_task(worker_ctx, task));
    }

    while let Some(join_result) = join_set.join_next().await {
        if let Err(err) = join_result {
            warn!(
                swarm_id = %ctx.record.swarm_id,
                error = %err,
                "swarm worker task failed to join cleanly"
            );
        }
    }

    ctx.record.finalize_incomplete_after_panic();
    ctx.record.finished.store(true, Ordering::Release);

    let status = ctx.record.snapshot();
    let cancelled = ctx.record.cancelled.load(Ordering::Acquire);
    let outcome = if cancelled {
        "cancelled"
    } else if status.failed > 0 {
        "completed_with_failures"
    } else {
        "succeeded"
    };

    emit_audit(
        &ctx.event_tx,
        &ctx.default_enclave,
        None,
        "swarm.complete",
        outcome,
        serde_json::json!({
            "swarm_id": status.swarm_id,
            "total": status.total,
            "completed": status.completed,
            "failed": status.failed,
            "running": status.running,
        }),
    );

    Ok(status)
}

struct TaskRunMeta<'a> {
    task_id: &'a str,
    enclave: &'a str,
    hand_id: &'a HandId,
    url: Option<String>,
}

async fn execute_swarm_task(mut ctx: TaskWorkerContext, task: SwarmTaskSpec) {
    let task_enclave = task
        .enclave
        .clone()
        .unwrap_or_else(|| ctx.default_enclave.clone());

    let Some(permit) = acquire_task_permit(&mut ctx, &task.id, &task_enclave).await else {
        return;
    };

    let started = Instant::now();
    let task_hand_id = HandId::new(format!("h-{}-{}", ctx.record.swarm_id, task.id));
    let meta = TaskRunMeta {
        task_id: &task.id,
        enclave: &task_enclave,
        hand_id: &task_hand_id,
        url: non_empty_url(&task.url),
    };
    let timeout_ms = task
        .timeout_secs
        .map_or(ctx.default_timeout_ms, |secs| secs.saturating_mul(1_000));
    let max_attempts = ctx.retry_max.saturating_add(1);

    ctx.record.update_task(meta.task_id, |item| {
        item.hand_id = Some(task_hand_id.clone());
        item.state = SwarmTaskState::Running;
    });

    for attempt in 1..=max_attempts {
        if *ctx.cancel_rx.borrow() {
            mark_task_cancelled(
                &ctx,
                meta.task_id,
                meta.enclave,
                Some(task_hand_id.clone()),
                elapsed_ms(started),
            );
            break;
        }

        emit_attempt_start(&ctx, &meta, attempt, max_attempts);

        let input = HandTaskInput::from_swarm_spec(&task, &ctx.default_enclave, attempt);
        let outcome = run_single_attempt(
            ctx.executor.as_ref(),
            input,
            meta.task_id,
            timeout_ms,
            &mut ctx.cancel_rx,
        )
        .await;

        let should_retry =
            handle_attempt_outcome(&mut ctx, &meta, outcome, attempt, max_attempts, started).await;
        if !should_retry {
            break;
        }
    }

    drop(permit);
}

async fn handle_attempt_outcome(
    ctx: &mut TaskWorkerContext,
    meta: &TaskRunMeta<'_>,
    outcome: AttemptOutcome,
    attempt: u32,
    max_attempts: u32,
    started: Instant,
) -> bool {
    match outcome {
        AttemptOutcome::Succeeded(output) => {
            record_task_succeeded(ctx, meta, output, attempt, elapsed_ms(started));
            false
        }
        AttemptOutcome::Cancelled => {
            let elapsed = elapsed_ms(started);
            emit_hand_state(
                &ctx.event_tx,
                meta.hand_id,
                HandState::Running,
                HandState::Failed,
                meta.url.clone(),
                Some(format!("swarm run `{}` was cancelled", ctx.record.swarm_id)),
            );
            mark_task_cancelled(
                ctx,
                meta.task_id,
                meta.enclave,
                Some(meta.hand_id.clone()),
                elapsed,
            );
            false
        }
        AttemptOutcome::Failed(err) => {
            emit_hand_state(
                &ctx.event_tx,
                meta.hand_id,
                HandState::Running,
                HandState::Failed,
                meta.url.clone(),
                Some(err.to_string()),
            );

            if attempt < max_attempts && err.is_retryable() {
                let backoff_ms = compute_backoff_ms(
                    attempt,
                    ctx.retry_base_backoff_ms,
                    ctx.retry_max_backoff_ms,
                );
                debug!(
                    swarm_id = %ctx.record.swarm_id,
                    task_id = %meta.task_id,
                    attempt,
                    backoff_ms,
                    error = %err,
                    "retrying swarm task after retryable failure"
                );
                if sleep_retry_backoff(&mut ctx.cancel_rx, backoff_ms).await {
                    mark_task_cancelled(
                        ctx,
                        meta.task_id,
                        meta.enclave,
                        Some(meta.hand_id.clone()),
                        elapsed_ms(started),
                    );
                    return false;
                }
                return true;
            }

            record_task_failed(ctx, meta, &err, attempt, elapsed_ms(started));
            false
        }
    }
}

async fn acquire_task_permit(
    ctx: &mut TaskWorkerContext,
    task_id: &str,
    enclave: &str,
) -> Option<OwnedSemaphorePermit> {
    let permit = tokio::select! {
        biased;
        () = wait_for_cancel(&mut ctx.cancel_rx) => {
            mark_task_cancelled(ctx, task_id, enclave, None, 0);
            return None;
        }
        acquired = ctx.semaphore.clone().acquire_owned() => {
            let Ok(permit) = acquired else {
                mark_task_cancelled(ctx, task_id, enclave, None, 0);
                return None;
            };
            permit
        }
    };

    if *ctx.cancel_rx.borrow() {
        drop(permit);
        mark_task_cancelled(ctx, task_id, enclave, None, 0);
        return None;
    }

    Some(permit)
}

fn emit_attempt_start(
    ctx: &TaskWorkerContext,
    meta: &TaskRunMeta<'_>,
    attempt: u32,
    max_attempts: u32,
) {
    let start_from = if attempt == 1 {
        HandState::Created
    } else {
        HandState::Failed
    };
    emit_hand_state(
        &ctx.event_tx,
        meta.hand_id,
        start_from,
        HandState::Starting,
        meta.url.clone(),
        Some(format!(
            "swarm {} task {} attempt {attempt}/{max_attempts}",
            ctx.record.swarm_id, meta.task_id
        )),
    );
    emit_hand_state(
        &ctx.event_tx,
        meta.hand_id,
        HandState::Starting,
        HandState::Running,
        meta.url.clone(),
        None,
    );
}

fn record_task_succeeded(
    ctx: &TaskWorkerContext,
    meta: &TaskRunMeta<'_>,
    output: HandTaskOutput,
    attempt: u32,
    elapsed: u64,
) {
    let final_url = output.url.clone().or_else(|| meta.url.clone());
    emit_hand_state(
        &ctx.event_tx,
        meta.hand_id,
        HandState::Running,
        HandState::Closed,
        final_url.clone(),
        Some(format!(
            "swarm {} task {} succeeded on attempt {attempt}",
            ctx.record.swarm_id, meta.task_id
        )),
    );
    emit_audit(
        &ctx.event_tx,
        meta.enclave,
        Some(output.hand_id.clone()),
        "swarm.task.complete",
        "succeeded",
        serde_json::json!({
            "swarm_id": ctx.record.swarm_id,
            "task_id": meta.task_id,
            "attempt": attempt,
            "elapsed_ms": elapsed,
        }),
    );
    ctx.record.update_task(meta.task_id, |item| {
        item.hand_id = Some(output.hand_id);
        item.state = SwarmTaskState::Succeeded;
        item.url = final_url;
        item.elapsed_ms = elapsed;
        item.snapshot_rev = output.snapshot_rev;
        item.output = output.output;
        item.error = None;
    });
}

fn record_task_failed(
    ctx: &TaskWorkerContext,
    meta: &TaskRunMeta<'_>,
    err: &SwarmError,
    attempt: u32,
    elapsed: u64,
) {
    let error_text = err.to_string();
    emit_audit(
        &ctx.event_tx,
        meta.enclave,
        Some(meta.hand_id.clone()),
        "swarm.task.complete",
        "failed",
        serde_json::json!({
            "swarm_id": ctx.record.swarm_id,
            "task_id": meta.task_id,
            "attempt": attempt,
            "elapsed_ms": elapsed,
            "retryable": err.is_retryable(),
            "error": error_text,
        }),
    );
    ctx.record.update_task(meta.task_id, |item| {
        item.hand_id = Some(meta.hand_id.clone());
        item.state = SwarmTaskState::Failed;
        item.elapsed_ms = elapsed;
        item.error = Some(error_text);
    });
}

async fn sleep_retry_backoff(cancel_rx: &mut watch::Receiver<bool>, backoff_ms: u64) -> bool {
    if backoff_ms == 0 {
        return *cancel_rx.borrow();
    }
    tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => true,
        () = tokio::time::sleep(Duration::from_millis(backoff_ms)) => false,
    }
}

async fn run_single_attempt(
    executor: &dyn HandTaskExecutor,
    input: HandTaskInput,
    task_id: &str,
    timeout_ms: u64,
    cancel_rx: &mut watch::Receiver<bool>,
) -> AttemptOutcome {
    tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => AttemptOutcome::Cancelled,
        timed = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            executor.execute(input),
        ) => match timed {
            Ok(Ok(output)) => AttemptOutcome::Succeeded(output),
            Ok(Err(err)) => AttemptOutcome::Failed(err),
            Err(_) => AttemptOutcome::Failed(SwarmError::TaskTimeout {
                task_id: task_id.to_owned(),
                timeout_ms,
            }),
        },
    }
}

fn mark_task_cancelled(
    ctx: &TaskWorkerContext,
    task_id: &str,
    enclave: &str,
    hand_id: Option<HandId>,
    elapsed: u64,
) {
    let reason = SwarmError::Cancelled(ctx.record.swarm_id.clone()).to_string();
    emit_audit(
        &ctx.event_tx,
        enclave,
        hand_id.clone(),
        "swarm.task.cancelled",
        "cancelled",
        serde_json::json!({
            "swarm_id": ctx.record.swarm_id,
            "task_id": task_id,
            "elapsed_ms": elapsed,
        }),
    );
    ctx.record.update_task(task_id, |item| {
        if hand_id.is_some() {
            item.hand_id = hand_id;
        }
        item.state = SwarmTaskState::Cancelled;
        item.elapsed_ms = elapsed;
        item.error = Some(reason);
    });
}

fn validate_run_request(request: &SwarmRunRequest) -> SwarmResult<()> {
    if request.enclave.trim().is_empty() {
        return Err(SwarmError::InvalidConfig(
            "swarm enclave must not be empty".to_owned(),
        ));
    }
    if request.tasks.is_empty() {
        return Err(SwarmError::InvalidConfig(
            "swarm run must contain at least one task".to_owned(),
        ));
    }

    let mut seen_ids = HashSet::with_capacity(request.tasks.len());
    for task in &request.tasks {
        if task.id.trim().is_empty() {
            return Err(SwarmError::InvalidConfig(
                "swarm task id must not be empty".to_owned(),
            ));
        }
        if !seen_ids.insert(task.id.as_str()) {
            return Err(SwarmError::InvalidConfig(format!(
                "duplicate swarm task id `{}`",
                task.id
            )));
        }
    }

    Ok(())
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

const fn compute_backoff_ms(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {
    let shift = attempt.saturating_sub(1);
    let capped_shift = if shift > 62 { 62 } else { shift };
    let raw = base_ms.saturating_mul(1u64 << capped_shift);
    if raw < max_ms { raw } else { max_ms }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn non_empty_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(url.to_owned())
    }
}

fn emit_hand_state(
    event_tx: &broadcast::Sender<DaemonEvent>,
    hand_id: &HandId,
    from: HandState,
    to: HandState,
    url: Option<String>,
    reason: Option<String>,
) {
    let _ = event_tx.send(DaemonEvent::HandStateChanged {
        hand_id: hand_id.clone(),
        from,
        to,
        interaction_mode: InteractionMode::Headless,
        url,
        rss_mb: 0,
        reason,
        timestamp: Utc::now(),
    });
}

fn emit_audit(
    event_tx: &broadcast::Sender<DaemonEvent>,
    enclave: &str,
    hand_id: Option<HandId>,
    action: &str,
    outcome: &str,
    metadata: serde_json::Value,
) {
    let _ = event_tx.send(DaemonEvent::AuditLogged {
        record: AuditRecord::new(
            enclave,
            hand_id,
            "swarm-scheduler",
            action,
            outcome,
            metadata,
        ),
    });
}
