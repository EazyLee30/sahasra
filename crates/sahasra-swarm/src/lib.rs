//! Swarm fan-out scheduler, `petgraph` workflow DAG runner, crash-recovery checkpoints,
//! secret-redacting template rendering, and Multi-Cursor broadcast bus.

pub mod checkpoint;
pub mod dag;
pub mod error;
pub mod executor;
pub mod multicursor;
pub mod scheduler;
pub mod template;

use std::sync::Arc;

use sahasra_core::{DaemonEvent, EntitlementGate, SwarmRunRequest, SwarmRunStatus, SwarmTaskFile};
use tokio::sync::broadcast;

pub use checkpoint::{
    ApprovalDecisionRecord, CHECKPOINT_SCHEMA_VERSION, DagCheckpoint, DagNodeCheckpoint,
    DagNodeStatus,
};
pub use dag::{DagNodeKind, DagNodeSpec, DagRunOutcome, DagRunState, DagRunner, WorkflowDag};
pub use error::{SwarmError, SwarmResult};
pub use executor::{
    BoxFuture, HandTaskExecutor, HandTaskInput, HandTaskOutput, MockHandExecutor, MockTaskBehavior,
};
pub use multicursor::{
    BroadcastReceipt, DEFAULT_SYNC_CHANNEL_CAPACITY, FollowerDeliveryStatus, FollowerReceipt,
    FollowerState, MultiCursorBus, MultiCursorDispatch, ResolvedFollowerAction, SemanticAction,
    SemanticTarget, SyncGroupConfig, validate_enclave_multi_cursor_policy,
};
pub use scheduler::{SwarmRunHandle, SwarmScheduler, SwarmSchedulerConfig};
pub use template::{
    REDACTED_PLACEHOLDER, RenderedTemplate, TemplateRenderer, TemplateVariable, VariableContext,
};

/// Unified orchestration facade composing [`SwarmScheduler`], [`DagRunner`], and
/// [`MultiCursorBus`] over a shared [`DaemonEvent`] broadcast channel.
#[derive(Debug)]
pub struct SwarmOrchestrator {
    scheduler: SwarmScheduler,
    dag_runner: DagRunner,
    multicursor: MultiCursorBus,
    event_tx: broadcast::Sender<DaemonEvent>,
}

impl SwarmOrchestrator {
    /// Creates a new [`SwarmOrchestrator`] with an internal shared [`DaemonEvent`] bus.
    pub fn new(
        executor: Arc<dyn HandTaskExecutor>,
        entitlement_gate: EntitlementGate,
        config: SwarmSchedulerConfig,
    ) -> SwarmResult<Self> {
        let capacity = config.event_channel_capacity.max(1);
        let (event_tx, _) = broadcast::channel(capacity);
        Self::with_event_sender(executor, entitlement_gate, config, event_tx)
    }

    /// Creates a new [`SwarmOrchestrator`] connected to a caller-supplied [`DaemonEvent`] bus.
    pub fn with_event_sender(
        executor: Arc<dyn HandTaskExecutor>,
        entitlement_gate: EntitlementGate,
        config: SwarmSchedulerConfig,
        event_tx: broadcast::Sender<DaemonEvent>,
    ) -> SwarmResult<Self> {
        let default_timeout_ms = config.default_timeout_ms;
        let retry_base_backoff_ms = config.retry_base_backoff_ms;

        let scheduler = SwarmScheduler::with_event_sender(
            Arc::clone(&executor),
            entitlement_gate,
            config,
            event_tx.clone(),
        );
        let dag_concurrency = scheduler.max_allowed_concurrency();
        let dag_runner = DagRunner::new(executor, dag_concurrency)?
            .with_default_timeout_ms(default_timeout_ms)
            .with_retry_backoff_ms(retry_base_backoff_ms)
            .with_event_sender(event_tx.clone());
        let multicursor = MultiCursorBus::with_daemon_events(event_tx.clone());

        Ok(Self {
            scheduler,
            dag_runner,
            multicursor,
            event_tx,
        })
    }

    /// Returns a reference to the underlying bounded [`SwarmScheduler`].
    pub const fn scheduler(&self) -> &SwarmScheduler {
        &self.scheduler
    }

    /// Returns a reference to the underlying workflow [`DagRunner`].
    pub const fn dag_runner(&self) -> &DagRunner {
        &self.dag_runner
    }

    /// Returns a reference to the underlying [`MultiCursorBus`].
    pub const fn multicursor(&self) -> &MultiCursorBus {
        &self.multicursor
    }

    /// Subscribes to the shared [`DaemonEvent`] stream emitted across Swarm, DAG, and Multi-Cursor runs.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_tx.subscribe()
    }

    /// Returns a cloned handle to the shared [`DaemonEvent`] broadcast sender.
    pub fn event_sender(&self) -> broadcast::Sender<DaemonEvent> {
        self.event_tx.clone()
    }

    /// Executes a [`SwarmRunRequest`] to completion and returns its final [`SwarmRunStatus`].
    pub async fn run_swarm(&self, request: SwarmRunRequest) -> SwarmResult<SwarmRunStatus> {
        self.scheduler.run(request).await
    }

    /// Validates and executes a declarative [`SwarmTaskFile`] manifest to completion.
    pub async fn run_manifest(&self, manifest: &SwarmTaskFile) -> SwarmResult<SwarmRunStatus> {
        self.scheduler.run_manifest(manifest).await
    }

    /// Validates and spawns a Swarm fan-out run asynchronously, returning a [`SwarmRunHandle`].
    pub fn spawn_swarm(&self, request: SwarmRunRequest) -> SwarmResult<SwarmRunHandle> {
        self.scheduler.spawn_run(request)
    }

    /// Returns a live point-in-time [`SwarmRunStatus`] snapshot for `swarm_id`.
    pub fn swarm_status(&self, swarm_id: &str) -> SwarmResult<SwarmRunStatus> {
        self.scheduler.status(swarm_id)
    }

    /// Cooperatively cancels an active Swarm run by `swarm_id`.
    pub fn cancel_swarm(&self, swarm_id: &str) -> SwarmResult<bool> {
        self.scheduler.cancel(swarm_id)
    }

    /// Executes a [`WorkflowDag`] from scratch with a freshly initialized checkpoint.
    pub async fn run_dag(&self, dag: &WorkflowDag) -> SwarmResult<DagRunOutcome> {
        self.dag_runner.execute(dag).await
    }

    /// Resumes a [`WorkflowDag`] from an existing [`DagCheckpoint`].
    pub async fn resume_dag(
        &self,
        dag: &WorkflowDag,
        checkpoint: DagCheckpoint,
    ) -> SwarmResult<DagRunOutcome> {
        self.dag_runner
            .execute_from_checkpoint(dag, checkpoint)
            .await
    }
}
