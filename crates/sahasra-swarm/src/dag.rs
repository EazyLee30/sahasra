//! `petgraph`-backed workflow DAG validation, topological wave scheduling,
//! bounded parallel execution, upstream data injection, and human approval gates.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use petgraph::Direction;
use petgraph::algo::{is_cyclic_directed, toposort};
use petgraph::graph::{DiGraph, NodeIndex};
use sahasra_core::{ActKind, DaemonEvent, HandId, HandKind};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, broadcast};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::checkpoint::{DagCheckpoint, DagNodeCheckpoint, DagNodeStatus};
use crate::error::{SwarmError, SwarmResult};
use crate::executor::{HandTaskExecutor, HandTaskInput, HandTaskOutput};

/// Default per-node execution timeout in milliseconds (5 minutes).
const DEFAULT_NODE_TIMEOUT_MS: u64 = 300_000;

/// Default base retry backoff delay in milliseconds.
const DEFAULT_RETRY_BACKOFF_MS: u64 = 25;

/// Execution behavior and payload of an individual workflow DAG node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DagNodeKind {
    /// Browser automation step executed by a `BrowserHand`.
    Browser {
        enclave: String,
        url: String,
        #[serde(default)]
        actions: Vec<ActKind>,
    },
    /// Local subprocess step executed by a `CliHand`.
    Cli {
        enclave: String,
        command: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    /// Human-in-the-loop pause gate requiring explicit reviewer approval before downstream waves run.
    ApprovalGate {
        prompt: String,
        #[serde(default)]
        required_reviewers: u32,
    },
}

/// Declarative specification of a single node inside a [`WorkflowDag`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeSpec {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub kind: DagNodeKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub retry_max: u32,
}

/// Terminal or paused outcome state of a [`DagRunner`] execution pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DagRunState {
    /// Every node in the workflow DAG succeeded.
    Completed,
    /// Execution paused at one or more approval gates awaiting human review.
    PausedForApproval { pending_gates: Vec<String> },
    /// One or more nodes in a wave failed after exhausting retries; downstream waves were not started.
    Failed { failed_nodes: Vec<String> },
    /// A human reviewer rejected an approval gate; downstream waves were not started.
    Rejected { gate_id: String, reason: String },
}

/// Full structured report returned by [`DagRunner::execute`] and [`DagRunner::execute_from_checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagRunOutcome {
    pub run_id: String,
    pub workflow_name: String,
    pub state: DagRunState,
    pub executed_waves: Vec<Vec<String>>,
    pub skipped_nodes: Vec<String>,
    pub checkpoint: DagCheckpoint,
}

/// Directed acyclic workflow graph backed by [`petgraph::graph::DiGraph`].
#[derive(Debug, Clone)]
pub struct WorkflowDag {
    name: String,
    graph: DiGraph<DagNodeSpec, ()>,
    index_by_id: BTreeMap<String, NodeIndex>,
}

impl WorkflowDag {
    /// Creates an empty [`WorkflowDag`] with the given workflow name.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            graph: DiGraph::new(),
            index_by_id: BTreeMap::new(),
        }
    }

    /// Returns the name of this workflow DAG.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Builds and validates a [`WorkflowDag`] from a complete list of node specifications.
    pub fn from_nodes(name: impl Into<String>, nodes: Vec<DagNodeSpec>) -> SwarmResult<Self> {
        let workflow_name = name.into();
        if workflow_name.trim().is_empty() {
            return Err(SwarmError::DagValidation(
                "workflow name must not be empty".to_owned(),
            ));
        }
        if nodes.is_empty() {
            return Err(SwarmError::DagValidation(
                "workflow DAG must contain at least one node".to_owned(),
            ));
        }

        let mut dag = Self::new(workflow_name);
        let mut pending_edges: Vec<(String, String)> = Vec::new();

        for node in nodes {
            validate_node_spec(&node)?;
            if dag.index_by_id.contains_key(&node.id) {
                return Err(SwarmError::DagValidation(format!(
                    "duplicate node id `{}` in workflow `{}`",
                    node.id, dag.name
                )));
            }
            for dep in &node.depends_on {
                if dep == &node.id {
                    return Err(SwarmError::DagCycleDetected(format!(
                        "self-dependency detected on node `{}`",
                        node.id
                    )));
                }
                pending_edges.push((dep.clone(), node.id.clone()));
            }
            let node_id = node.id.clone();
            let idx = dag.graph.add_node(node);
            dag.index_by_id.insert(node_id, idx);
        }

        for (dep_id, target_id) in pending_edges {
            let Some(&dep_idx) = dag.index_by_id.get(&dep_id) else {
                return Err(SwarmError::DagNodeNotFound(dep_id));
            };
            let Some(&target_idx) = dag.index_by_id.get(&target_id) else {
                return Err(SwarmError::DagNodeNotFound(target_id));
            };
            if !dag.graph.contains_edge(dep_idx, target_idx) {
                dag.graph.add_edge(dep_idx, target_idx, ());
            }
        }

        if is_cyclic_directed(&dag.graph) {
            return Err(SwarmError::DagCycleDetected(format!(
                "workflow `{}` contains a dependency cycle",
                dag.name
            )));
        }

        Ok(dag)
    }

    /// Adds a single node to the workflow DAG, wiring edges for any `depends_on` references.
    pub fn add_node(&mut self, node: DagNodeSpec) -> SwarmResult<()> {
        validate_node_spec(&node)?;
        if self.index_by_id.contains_key(&node.id) {
            return Err(SwarmError::DagValidation(format!(
                "duplicate node id `{}` in workflow `{}`",
                node.id, self.name
            )));
        }

        let mut dep_indices = Vec::with_capacity(node.depends_on.len());
        for dep in &node.depends_on {
            if dep == &node.id {
                return Err(SwarmError::DagCycleDetected(format!(
                    "self-dependency detected on node `{}`",
                    node.id
                )));
            }
            let Some(&dep_idx) = self.index_by_id.get(dep) else {
                return Err(SwarmError::DagNodeNotFound(dep.clone()));
            };
            dep_indices.push(dep_idx);
        }

        let node_id = node.id.clone();
        let idx = self.graph.add_node(node);
        self.index_by_id.insert(node_id, idx);

        for dep_idx in dep_indices {
            if !self.graph.contains_edge(dep_idx, idx) {
                self.graph.add_edge(dep_idx, idx, ());
            }
        }

        Ok(())
    }

    /// Adds a directed dependency edge `from_id -> to_id` and records `from_id` in
    /// `to_id`'s `depends_on` list. Rolls back the edge if it introduces a cycle.
    pub fn add_edge(&mut self, from_id: &str, to_id: &str) -> SwarmResult<()> {
        let Some(&from_idx) = self.index_by_id.get(from_id) else {
            return Err(SwarmError::DagNodeNotFound(from_id.to_owned()));
        };
        let Some(&to_idx) = self.index_by_id.get(to_id) else {
            return Err(SwarmError::DagNodeNotFound(to_id.to_owned()));
        };
        if from_id == to_id {
            return Err(SwarmError::DagCycleDetected(format!(
                "self-dependency edge `{from_id}` -> `{to_id}` is not allowed"
            )));
        }

        if self.graph.contains_edge(from_idx, to_idx) {
            if let Some(target) = self.graph.node_weight_mut(to_idx)
                && !target.depends_on.iter().any(|dep| dep == from_id)
            {
                target.depends_on.push(from_id.to_owned());
            }
            return Ok(());
        }

        let edge_idx = self.graph.add_edge(from_idx, to_idx, ());
        if is_cyclic_directed(&self.graph) {
            self.graph.remove_edge(edge_idx);
            return Err(SwarmError::DagCycleDetected(format!(
                "edge `{from_id}` -> `{to_id}` introduces a cycle in workflow `{}`",
                self.name
            )));
        }

        if let Some(target) = self.graph.node_weight_mut(to_idx)
            && !target.depends_on.iter().any(|dep| dep == from_id)
        {
            target.depends_on.push(from_id.to_owned());
        }

        Ok(())
    }

    /// Validates structural integrity of the workflow DAG and confirms acyclicity.
    pub fn validate(&self) -> SwarmResult<()> {
        if self.name.trim().is_empty() {
            return Err(SwarmError::DagValidation(
                "workflow name must not be empty".to_owned(),
            ));
        }
        if self.graph.node_count() == 0 {
            return Err(SwarmError::DagValidation(
                "workflow DAG must contain at least one node".to_owned(),
            ));
        }
        if is_cyclic_directed(&self.graph) {
            return Err(SwarmError::DagCycleDetected(format!(
                "workflow `{}` contains a dependency cycle",
                self.name
            )));
        }
        for node in self.graph.node_weights() {
            validate_node_spec(node)?;
            for dep in &node.depends_on {
                if !self.index_by_id.contains_key(dep) {
                    return Err(SwarmError::DagNodeNotFound(dep.clone()));
                }
            }
        }
        Ok(())
    }

    /// Computes a valid topological ordering of node IDs using [`petgraph::algo::toposort`].
    pub fn topological_order(&self) -> SwarmResult<Vec<String>> {
        let sorted_indices = toposort(&self.graph, None).map_err(|cycle| {
            let cycle_id = self
                .graph
                .node_weight(cycle.node_id())
                .map_or_else(|| "unknown".to_owned(), |node| node.id.clone());
            SwarmError::DagCycleDetected(format!(
                "cycle detected involving node `{cycle_id}` in workflow `{}`",
                self.name
            ))
        })?;

        let mut order = Vec::with_capacity(sorted_indices.len());
        for idx in sorted_indices {
            if let Some(node) = self.graph.node_weight(idx) {
                order.push(node.id.clone());
            }
        }
        Ok(order)
    }

    /// Partitions the workflow into deterministic, maximally parallel execution waves where
    /// every node in wave `k` depends only on nodes in waves `< k`. Node IDs within each
    /// wave are sorted lexicographically.
    pub fn topological_waves(&self) -> SwarmResult<Vec<Vec<String>>> {
        if is_cyclic_directed(&self.graph) {
            return Err(SwarmError::DagCycleDetected(format!(
                "workflow `{}` contains a dependency cycle",
                self.name
            )));
        }

        let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
        for (id, &idx) in &self.index_by_id {
            let unique_incoming: BTreeSet<NodeIndex> = self
                .graph
                .neighbors_directed(idx, Direction::Incoming)
                .collect();
            in_degree.insert(id.clone(), unique_incoming.len());
        }

        let mut current_wave: Vec<String> = in_degree
            .iter()
            .filter(|&(_, &deg)| deg == 0)
            .map(|(id, _)| id.clone())
            .collect();
        current_wave.sort();

        let mut waves = Vec::new();
        let mut visited = 0usize;

        while !current_wave.is_empty() {
            let mut next_wave = Vec::new();
            for node_id in &current_wave {
                visited += 1;
                if let Some(&idx) = self.index_by_id.get(node_id) {
                    let unique_outgoing: BTreeSet<NodeIndex> = self
                        .graph
                        .neighbors_directed(idx, Direction::Outgoing)
                        .collect();
                    for neighbor_idx in unique_outgoing {
                        if let Some(neighbor) = self.graph.node_weight(neighbor_idx)
                            && let Some(deg) = in_degree.get_mut(&neighbor.id)
                        {
                            *deg = deg.saturating_sub(1);
                            if *deg == 0 {
                                next_wave.push(neighbor.id.clone());
                            }
                        }
                    }
                }
            }

            waves.push(current_wave);
            next_wave.sort();
            current_wave = next_wave;
        }

        if visited != self.graph.node_count() {
            return Err(SwarmError::DagCycleDetected(format!(
                "workflow `{}` contains a dependency cycle",
                self.name
            )));
        }

        Ok(waves)
    }

    /// Returns the total number of nodes in this DAG.
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Returns the node specification for `id`, if present.
    pub fn node(&self, id: &str) -> Option<&DagNodeSpec> {
        self.index_by_id
            .get(id)
            .and_then(|&idx| self.graph.node_weight(idx))
    }

    /// Returns the sorted list of direct upstream dependency node IDs for `id`.
    pub fn upstream_ids(&self, id: &str) -> Vec<String> {
        let Some(&idx) = self.index_by_id.get(id) else {
            return Vec::new();
        };

        let mut upstream: Vec<String> = self
            .graph
            .neighbors_directed(idx, Direction::Incoming)
            .filter_map(|dep_idx| self.graph.node_weight(dep_idx).map(|node| node.id.clone()))
            .collect();
        upstream.sort();
        upstream.dedup();
        upstream
    }

    /// Returns all node IDs in sorted order.
    fn node_ids(&self) -> Vec<String> {
        self.index_by_id.keys().cloned().collect()
    }
}

/// Async wave-by-wave DAG execution engine with bounded concurrency, retries,
/// timeouts, upstream output/artifact injection, approval gates, and checkpoint resume.
#[derive(Debug)]
pub struct DagRunner {
    executor: Arc<dyn HandTaskExecutor>,
    concurrency: usize,
    default_timeout_ms: u64,
    retry_backoff_ms: u64,
    event_tx: Option<broadcast::Sender<DaemonEvent>>,
}

impl DagRunner {
    /// Creates a new [`DagRunner`] with the given task executor and concurrency cap.
    pub fn new(executor: Arc<dyn HandTaskExecutor>, concurrency: usize) -> SwarmResult<Self> {
        if concurrency == 0 {
            return Err(SwarmError::InvalidConfig(
                "DAG runner concurrency must be at least 1".to_owned(),
            ));
        }

        Ok(Self {
            executor,
            concurrency,
            default_timeout_ms: DEFAULT_NODE_TIMEOUT_MS,
            retry_backoff_ms: DEFAULT_RETRY_BACKOFF_MS,
            event_tx: None,
        })
    }

    /// Attaches a broadcast [`DaemonEvent`] sender for approval-gate takeover notifications.
    pub fn with_event_sender(mut self, event_tx: broadcast::Sender<DaemonEvent>) -> Self {
        self.event_tx = Some(event_tx);
        self
    }

    /// Overrides the default per-node execution timeout in milliseconds.
    pub fn with_default_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.default_timeout_ms = timeout_ms;
        self
    }

    /// Overrides the base retry backoff duration in milliseconds.
    pub fn with_retry_backoff_ms(mut self, backoff_ms: u64) -> Self {
        self.retry_backoff_ms = backoff_ms;
        self
    }

    /// Records a human approval decision on `checkpoint` for gate `node_id`.
    pub fn approve_gate(
        checkpoint: &mut DagCheckpoint,
        node_id: &str,
        reviewer: impl Into<String>,
        note: Option<String>,
    ) -> SwarmResult<()> {
        checkpoint.record_approval(node_id, true, reviewer, note)
    }

    /// Records a human rejection decision on `checkpoint` for gate `node_id`.
    pub fn reject_gate(
        checkpoint: &mut DagCheckpoint,
        node_id: &str,
        reviewer: impl Into<String>,
        reason: impl Into<String>,
    ) -> SwarmResult<()> {
        checkpoint.record_approval(node_id, false, reviewer, Some(reason.into()))
    }

    /// Executes `dag` from scratch with a freshly generated run ID and checkpoint.
    pub async fn execute(&self, dag: &WorkflowDag) -> SwarmResult<DagRunOutcome> {
        dag.validate()?;
        let run_id = format!("dag-{}", Uuid::new_v4().simple());
        let checkpoint = DagCheckpoint::new(run_id, dag.name(), dag.node_ids());
        self.execute_from_checkpoint(dag, checkpoint).await
    }

    /// Executes or resumes `dag` starting from an existing [`DagCheckpoint`].
    pub async fn execute_from_checkpoint(
        &self,
        dag: &WorkflowDag,
        mut checkpoint: DagCheckpoint,
    ) -> SwarmResult<DagRunOutcome> {
        dag.validate()?;
        let waves = dag.topological_waves()?;

        checkpoint.reset_incomplete_for_resume();
        for node_id in dag.node_ids() {
            checkpoint
                .nodes
                .entry(node_id.clone())
                .or_insert_with(|| DagNodeCheckpoint::pending(node_id));
        }

        let run_id = checkpoint.run_id.clone();
        let workflow_name = if checkpoint.workflow_name.trim().is_empty() {
            checkpoint.workflow_name = dag.name().to_owned();
            dag.name().to_owned()
        } else {
            checkpoint.workflow_name.clone()
        };

        let mut executed_waves: Vec<Vec<String>> = Vec::new();
        let mut skipped_nodes: Vec<String> = Vec::new();

        for wave in waves {
            let step = self
                .execute_wave(
                    dag,
                    &wave,
                    &mut checkpoint,
                    &mut executed_waves,
                    &mut skipped_nodes,
                )
                .await?;

            if let Some(early_state) = step {
                checkpoint.updated_at = Utc::now();
                return Ok(DagRunOutcome {
                    run_id,
                    workflow_name,
                    state: early_state,
                    executed_waves,
                    skipped_nodes,
                    checkpoint,
                });
            }
        }

        checkpoint.updated_at = Utc::now();
        Ok(DagRunOutcome {
            run_id,
            workflow_name,
            state: DagRunState::Completed,
            executed_waves,
            skipped_nodes,
            checkpoint,
        })
    }

    /// Processes a single topological wave and returns `Some(DagRunState)` when execution
    /// must halt before downstream waves (rejection, node failure, or pending approval).
    async fn execute_wave(
        &self,
        dag: &WorkflowDag,
        wave: &[String],
        checkpoint: &mut DagCheckpoint,
        executed_waves: &mut Vec<Vec<String>>,
        skipped_nodes: &mut Vec<String>,
    ) -> SwarmResult<Option<DagRunState>> {
        let mut wave_executed = Vec::new();
        let mut pending_gates = Vec::new();
        let mut prepared_tasks: Vec<PreparedNodeTask> = Vec::new();

        for node_id in wave {
            if checkpoint.is_succeeded(node_id) {
                skipped_nodes.push(node_id.clone());
                continue;
            }

            let Some(spec) = dag.node(node_id) else {
                return Err(SwarmError::DagNodeNotFound(node_id.clone()));
            };

            match &spec.kind {
                DagNodeKind::ApprovalGate { prompt, .. } => {
                    match self.evaluate_approval_gate(spec, prompt, checkpoint) {
                        GateOutcome::Approved => {
                            wave_executed.push(spec.id.clone());
                        }
                        GateOutcome::Waiting => {
                            pending_gates.push(spec.id.clone());
                        }
                        GateOutcome::Rejected { gate_id, reason } => {
                            if !wave_executed.is_empty() {
                                wave_executed.sort();
                                executed_waves.push(wave_executed);
                            }
                            return Ok(Some(DagRunState::Rejected { gate_id, reason }));
                        }
                    }
                }
                DagNodeKind::Browser { .. } | DagNodeKind::Cli { .. } => {
                    let input = build_task_input(dag, spec, checkpoint);
                    prepared_tasks.push(PreparedNodeTask {
                        node_id: spec.id.clone(),
                        input,
                        timeout_ms: spec.timeout_ms.unwrap_or(self.default_timeout_ms),
                        retry_max: spec.retry_max,
                    });
                    wave_executed.push(spec.id.clone());
                }
            }
        }

        let mut failed_nodes = if prepared_tasks.is_empty() {
            Vec::new()
        } else {
            self.run_wave_tasks(prepared_tasks, checkpoint).await
        };

        if !wave_executed.is_empty() {
            wave_executed.sort();
            executed_waves.push(wave_executed);
        }

        checkpoint.updated_at = Utc::now();

        if !failed_nodes.is_empty() {
            failed_nodes.sort();
            return Ok(Some(DagRunState::Failed { failed_nodes }));
        }

        if !pending_gates.is_empty() {
            pending_gates.sort();
            return Ok(Some(DagRunState::PausedForApproval { pending_gates }));
        }

        Ok(None)
    }

    /// Evaluates an [`DagNodeKind::ApprovalGate`] against existing reviewer decisions in `checkpoint`.
    fn evaluate_approval_gate(
        &self,
        spec: &DagNodeSpec,
        prompt: &str,
        checkpoint: &mut DagCheckpoint,
    ) -> GateOutcome {
        if let Some(decision) = checkpoint.approvals.get(&spec.id).cloned() {
            let now = Utc::now();
            if decision.approved {
                if let Some(node_cp) = checkpoint.nodes.get_mut(&spec.id) {
                    node_cp.status = DagNodeStatus::Succeeded;
                    node_cp.error = None;
                    node_cp.started_at.get_or_insert(decision.decided_at);
                    node_cp.finished_at = Some(now);
                    node_cp.output = Some(
                        decision
                            .note
                            .clone()
                            .unwrap_or_else(|| format!("approved by {}", decision.reviewer)),
                    );
                    node_cp
                        .artifacts
                        .insert("approved".to_owned(), serde_json::Value::Bool(true));
                    node_cp.artifacts.insert(
                        "reviewer".to_owned(),
                        serde_json::Value::String(decision.reviewer),
                    );
                    if let Some(note) = decision.note {
                        node_cp
                            .artifacts
                            .insert("note".to_owned(), serde_json::Value::String(note));
                    }
                    node_cp.artifacts.insert(
                        "decided_at".to_owned(),
                        serde_json::Value::String(decision.decided_at.to_rfc3339()),
                    );
                }
                return GateOutcome::Approved;
            }

            let reason = decision
                .note
                .clone()
                .unwrap_or_else(|| format!("rejected by {}", decision.reviewer));
            if let Some(node_cp) = checkpoint.nodes.get_mut(&spec.id) {
                node_cp.status = DagNodeStatus::Rejected;
                node_cp.error = Some(reason.clone());
                node_cp.finished_at = Some(now);
                node_cp
                    .artifacts
                    .insert("approved".to_owned(), serde_json::Value::Bool(false));
                node_cp.artifacts.insert(
                    "reviewer".to_owned(),
                    serde_json::Value::String(decision.reviewer),
                );
                if let Some(note) = decision.note {
                    node_cp
                        .artifacts
                        .insert("note".to_owned(), serde_json::Value::String(note));
                }
            }
            return GateOutcome::Rejected {
                gate_id: spec.id.clone(),
                reason,
            };
        }

        let now = Utc::now();
        if let Some(node_cp) = checkpoint.nodes.get_mut(&spec.id) {
            node_cp.status = DagNodeStatus::WaitingApproval;
            node_cp.started_at.get_or_insert(now);
            node_cp.error = None;
        }

        if let Some(tx) = &self.event_tx {
            let _ = tx.send(DaemonEvent::TakeoverRequested {
                hand_id: HandId::new(format!("dag-gate:{}", spec.id)),
                requested_by: "dag-runner".to_owned(),
                reason: prompt.to_owned(),
                url: None,
                timestamp: now,
            });
        }

        tracing::debug!(node_id = %spec.id, "DAG approval gate waiting for human decision");
        GateOutcome::Waiting
    }

    /// Runs all executable tasks in a single wave concurrently under the configured semaphore cap.
    async fn run_wave_tasks(
        &self,
        tasks: Vec<PreparedNodeTask>,
        checkpoint: &mut DagCheckpoint,
    ) -> Vec<String> {
        let now = Utc::now();
        let mut active_ids = BTreeSet::new();
        for task in &tasks {
            active_ids.insert(task.node_id.clone());
            if let Some(node_cp) = checkpoint.nodes.get_mut(&task.node_id) {
                node_cp.status = DagNodeStatus::Running;
                node_cp.started_at = Some(now);
                node_cp.finished_at = None;
                node_cp.error = None;
            }
        }

        let semaphore = Arc::new(Semaphore::new(self.concurrency));
        let mut join_set = JoinSet::new();

        for task in tasks {
            let executor = Arc::clone(&self.executor);
            let sem = Arc::clone(&semaphore);
            let retry_backoff_ms = self.retry_backoff_ms;
            join_set.spawn(async move {
                execute_node_with_retry(executor, sem, task, retry_backoff_ms).await
            });
        }

        let mut failed_nodes = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(outcome) => {
                    active_ids.remove(&outcome.node_id);
                    if let Some(node_cp) = checkpoint.nodes.get_mut(&outcome.node_id) {
                        node_cp.attempts = node_cp.attempts.saturating_add(outcome.attempts_used);
                        node_cp.finished_at = Some(outcome.finished_at);
                        match outcome.result {
                            Ok(output) => {
                                node_cp.status = DagNodeStatus::Succeeded;
                                node_cp.hand_id = Some(output.hand_id);
                                node_cp.output = output.output;
                                node_cp.artifacts = output.artifacts;
                                node_cp.error = None;
                            }
                            Err(err) => {
                                tracing::warn!(
                                    node_id = %outcome.node_id,
                                    attempts = outcome.attempts_used,
                                    error = %err,
                                    "DAG node execution failed"
                                );
                                node_cp.status = DagNodeStatus::Failed;
                                node_cp.error = Some(err.to_string());
                                failed_nodes.push(outcome.node_id);
                            }
                        }
                    }
                }
                Err(join_err) => {
                    tracing::warn!(error = %join_err, "DAG worker task failed to join");
                }
            }
        }

        // Any node whose worker panicked or aborted is marked failed deterministically.
        for orphan_id in active_ids {
            if let Some(node_cp) = checkpoint.nodes.get_mut(&orphan_id) {
                node_cp.status = DagNodeStatus::Failed;
                node_cp.finished_at = Some(Utc::now());
                node_cp.error = Some("worker task terminated unexpectedly".to_owned());
            }
            failed_nodes.push(orphan_id);
        }

        failed_nodes
    }
}

/// Internal classification for an approval gate evaluation.
enum GateOutcome {
    Approved,
    Waiting,
    Rejected { gate_id: String, reason: String },
}

/// Pre-rendered node task payload ready to spawn on a [`JoinSet`].
struct PreparedNodeTask {
    node_id: String,
    input: HandTaskInput,
    timeout_ms: u64,
    retry_max: u32,
}

/// Result returned by a spawned node execution worker.
struct NodeExecutionOutcome {
    node_id: String,
    attempts_used: u32,
    finished_at: DateTime<Utc>,
    result: SwarmResult<HandTaskOutput>,
}

/// Executes a single node task with semaphore throttling, per-attempt timeout, and
/// exponential backoff retries on retryable errors.
async fn execute_node_with_retry(
    executor: Arc<dyn HandTaskExecutor>,
    semaphore: Arc<Semaphore>,
    task: PreparedNodeTask,
    retry_backoff_ms: u64,
) -> NodeExecutionOutcome {
    let max_attempts = task.retry_max.saturating_add(1);
    let mut attempts_used = 0u32;

    for attempt in 1..=max_attempts {
        attempts_used = attempt;
        let Ok(permit) = Arc::clone(&semaphore).acquire_owned().await else {
            return NodeExecutionOutcome {
                node_id: task.node_id,
                attempts_used,
                finished_at: Utc::now(),
                result: Err(SwarmError::InvalidConfig(
                    "DAG concurrency semaphore closed unexpectedly".to_owned(),
                )),
            };
        };

        let mut attempt_input = task.input.clone();
        attempt_input.attempt = attempt;

        let exec_result = tokio::time::timeout(
            Duration::from_millis(task.timeout_ms),
            executor.execute(attempt_input),
        )
        .await;
        drop(permit);

        let err = match exec_result {
            Ok(Ok(output)) => {
                return NodeExecutionOutcome {
                    node_id: task.node_id,
                    attempts_used,
                    finished_at: Utc::now(),
                    result: Ok(output),
                };
            }
            Ok(Err(err)) => err,
            Err(_elapsed) => SwarmError::TaskTimeout {
                task_id: task.node_id.clone(),
                timeout_ms: task.timeout_ms,
            },
        };

        if attempt < max_attempts && err.is_retryable() {
            let shift = attempt.saturating_sub(1).min(10);
            let delay_ms = retry_backoff_ms.saturating_mul(1u64 << shift);
            tracing::debug!(
                node_id = %task.node_id,
                attempt,
                max_attempts,
                delay_ms,
                error = %err,
                "retrying DAG node after retryable failure"
            );
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            continue;
        }

        return NodeExecutionOutcome {
            node_id: task.node_id,
            attempts_used,
            finished_at: Utc::now(),
            result: Err(err),
        };
    }

    NodeExecutionOutcome {
        node_id: task.node_id,
        attempts_used,
        finished_at: Utc::now(),
        result: Err(SwarmError::InvalidConfig(
            "node execution loop exited without a result".to_owned(),
        )),
    }
}

/// Validates node ID and kind-specific required fields.
fn validate_node_spec(node: &DagNodeSpec) -> SwarmResult<()> {
    if node.id.trim().is_empty() {
        return Err(SwarmError::DagValidation(
            "node id must not be empty".to_owned(),
        ));
    }

    match &node.kind {
        DagNodeKind::Browser { enclave, url, .. } => {
            if enclave.trim().is_empty() {
                return Err(SwarmError::DagValidation(format!(
                    "browser node `{}` must specify a non-empty enclave",
                    node.id
                )));
            }
            if url.trim().is_empty() {
                return Err(SwarmError::DagValidation(format!(
                    "browser node `{}` must specify a non-empty url",
                    node.id
                )));
            }
        }
        DagNodeKind::Cli {
            enclave, command, ..
        } => {
            if enclave.trim().is_empty() {
                return Err(SwarmError::DagValidation(format!(
                    "cli node `{}` must specify a non-empty enclave",
                    node.id
                )));
            }
            if command.is_empty() || command[0].trim().is_empty() {
                return Err(SwarmError::DagValidation(format!(
                    "cli node `{}` must specify a non-empty command",
                    node.id
                )));
            }
        }
        DagNodeKind::ApprovalGate { prompt, .. } => {
            if prompt.trim().is_empty() {
                return Err(SwarmError::DagValidation(format!(
                    "approval gate `{}` must specify a non-empty prompt",
                    node.id
                )));
            }
        }
    }

    Ok(())
}

/// Collects direct upstream checkpoints and builds the `SAHASRA_UPSTREAM_*` environment map.
fn collect_upstream_context<'a>(
    dag: &WorkflowDag,
    node_id: &str,
    checkpoint: &'a DagCheckpoint,
) -> (
    BTreeMap<String, &'a DagNodeCheckpoint>,
    BTreeMap<String, String>,
) {
    let mut upstream_nodes: BTreeMap<String, &'a DagNodeCheckpoint> = BTreeMap::new();
    let mut upstream_json_map = serde_json::Map::new();
    let mut env = BTreeMap::new();

    for dep_id in dag.upstream_ids(node_id) {
        if let Some(dep_cp) = checkpoint.nodes.get(&dep_id) {
            let upper_id = to_upper_snake(&dep_id);

            if let Some(output) = &dep_cp.output {
                env.insert(
                    format!("SAHASRA_UPSTREAM_{upper_id}_OUTPUT"),
                    output.clone(),
                );
            }

            let artifacts_json =
                serde_json::to_string(&dep_cp.artifacts).unwrap_or_else(|_| "{}".to_owned());
            env.insert(
                format!("SAHASRA_UPSTREAM_{upper_id}_ARTIFACTS_JSON"),
                artifacts_json,
            );

            upstream_json_map.insert(
                dep_id.clone(),
                serde_json::json!({
                    "output": dep_cp.output,
                    "artifacts": dep_cp.artifacts,
                }),
            );
            upstream_nodes.insert(dep_id, dep_cp);
        }
    }

    if !upstream_json_map.is_empty() {
        let combined_json = serde_json::to_string(&serde_json::Value::Object(upstream_json_map))
            .unwrap_or_else(|_| "{}".to_owned());
        env.insert("SAHASRA_UPSTREAM_JSON".to_owned(), combined_json);
    }

    (upstream_nodes, env)
}

/// Builds a [`HandTaskInput`] for a `Browser` or `Cli` node, injecting all direct upstream
/// outputs and artifacts into `env` and expanding `{{upstream.<dep_id>.*}}` tokens.
fn build_task_input(
    dag: &WorkflowDag,
    spec: &DagNodeSpec,
    checkpoint: &DagCheckpoint,
) -> HandTaskInput {
    let (upstream_nodes, mut env) = collect_upstream_context(dag, &spec.id, checkpoint);

    match &spec.kind {
        DagNodeKind::Browser {
            enclave,
            url,
            actions,
        } => {
            let expanded_url = expand_upstream_tokens(url, &upstream_nodes);
            let expanded_actions = actions
                .iter()
                .map(|action| expand_action_tokens(action, &upstream_nodes))
                .collect();

            HandTaskInput {
                task_id: spec.id.clone(),
                name: spec.name.clone(),
                enclave: enclave.clone(),
                kind: HandKind::Browser,
                url: Some(expanded_url),
                actions: expanded_actions,
                command: None,
                env,
                attempt: 1,
            }
        }
        DagNodeKind::Cli {
            enclave,
            command,
            env: node_env,
        } => {
            let expanded_cmd = command
                .iter()
                .map(|arg| expand_upstream_tokens(arg, &upstream_nodes))
                .collect();
            for (key, value) in node_env {
                env.insert(key.clone(), expand_upstream_tokens(value, &upstream_nodes));
            }

            HandTaskInput {
                task_id: spec.id.clone(),
                name: spec.name.clone(),
                enclave: enclave.clone(),
                kind: HandKind::Cli,
                url: None,
                actions: Vec::new(),
                command: Some(expanded_cmd),
                env,
                attempt: 1,
            }
        }
        DagNodeKind::ApprovalGate { .. } => HandTaskInput {
            task_id: spec.id.clone(),
            name: spec.name.clone(),
            enclave: "default".to_owned(),
            kind: HandKind::Cli,
            url: None,
            actions: Vec::new(),
            command: None,
            env,
            attempt: 1,
        },
    }
}

/// Expands `{{upstream.*}}` placeholders inside string payloads of [`ActKind`] steps.
fn expand_action_tokens(
    action: &ActKind,
    upstream: &BTreeMap<String, &DagNodeCheckpoint>,
) -> ActKind {
    match action {
        ActKind::Navigate { url } => ActKind::Navigate {
            url: expand_upstream_tokens(url, upstream),
        },
        ActKind::Type {
            handle,
            text,
            submit,
        } => ActKind::Type {
            handle: handle.clone(),
            text: expand_upstream_tokens(text, upstream),
            submit: *submit,
        },
        ActKind::Eval { expression } => ActKind::Eval {
            expression: expand_upstream_tokens(expression, upstream),
        },
        ActKind::FillDigits { handle, text } => ActKind::FillDigits {
            handle: handle.clone(),
            text: expand_upstream_tokens(text, upstream),
        },
        ActKind::WaitForValue {
            handle,
            text,
            stable_ms,
            timeout_ms,
        } => ActKind::WaitForValue {
            handle: handle.clone(),
            text: expand_upstream_tokens(text, upstream),
            stable_ms: *stable_ms,
            timeout_ms: *timeout_ms,
        },
        ActKind::Fill { handle, text } => ActKind::Fill {
            handle: handle.clone(),
            text: expand_upstream_tokens(text, upstream),
        },
        ActKind::Select { handle, value } => ActKind::Select {
            handle: handle.clone(),
            value: expand_upstream_tokens(value, upstream),
        },
        ActKind::WaitForText {
            text,
            absent,
            timeout_ms,
        } => ActKind::WaitForText {
            text: expand_upstream_tokens(text, upstream),
            absent: *absent,
            timeout_ms: *timeout_ms,
        },
        ActKind::WaitForUrl {
            pattern,
            timeout_ms,
        } => ActKind::WaitForUrl {
            pattern: expand_upstream_tokens(pattern, upstream),
            timeout_ms: *timeout_ms,
        },
        ActKind::WaitForSelector {
            selector,
            state,
            timeout_ms,
        } => ActKind::WaitForSelector {
            state: *state,
            selector: expand_upstream_tokens(selector, upstream),
            timeout_ms: *timeout_ms,
        },
        ActKind::Upload { handle, files } => ActKind::Upload {
            handle: handle.clone(),
            files: files
                .iter()
                .map(|file| expand_upstream_tokens(file, upstream))
                .collect(),
        },
        ActKind::Click { .. }
        | ActKind::PointerClick { .. }
        | ActKind::Drag { .. }
        | ActKind::Clear { .. }
        | ActKind::Check { .. }
        | ActKind::Uncheck { .. }
        | ActKind::Focus { .. }
        | ActKind::DoubleClick { .. }
        | ActKind::Hover { .. }
        | ActKind::Scroll { .. }
        | ActKind::Key { .. }
        | ActKind::WaitMs { .. } => action.clone(),
    }
}

/// Converts a node identifier into an `UPPER_SNAKE_CASE` environment variable segment.
fn to_upper_snake(node_id: &str) -> String {
    let mut out = String::with_capacity(node_id.len());
    for ch in node_id.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    out
}

/// Replaces `{{upstream.<dep_id>.output}}` and `{{upstream.<dep_id>.<artifact_key>}}`
/// tokens inside `input` using direct upstream checkpoints, leaving unrecognized tokens intact.
fn expand_upstream_tokens(input: &str, upstream: &BTreeMap<String, &DagNodeCheckpoint>) -> String {
    if upstream.is_empty() || !input.contains("{{") {
        return input.to_owned();
    }

    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel_start) = input[cursor..].find("{{") {
        let start = cursor + rel_start;
        result.push_str(&input[cursor..start]);

        let after_open = start + 2;
        let Some(rel_end) = input[after_open..].find("}}") else {
            result.push_str(&input[start..]);
            return result;
        };

        let end = after_open + rel_end;
        let token = &input[after_open..end];

        if let Some(nested_open) = token.find("{{") {
            let next_start = after_open + nested_open;
            result.push_str(&input[start..next_start]);
            cursor = next_start;
            continue;
        }

        if let Some(replacement) = resolve_upstream_token(token.trim(), upstream) {
            result.push_str(&replacement);
        } else {
            result.push_str(&input[start..end + 2]);
        }

        cursor = end + 2;
    }

    result.push_str(&input[cursor..]);
    result
}

/// Resolves a trimmed token body such as `upstream.fetch.output` or `upstream.fetch.price`.
fn resolve_upstream_token(
    token: &str,
    upstream: &BTreeMap<String, &DagNodeCheckpoint>,
) -> Option<String> {
    let rest = token.strip_prefix("upstream.")?;

    // Choose the longest matching upstream node ID followed by `.` so IDs containing dots work.
    let mut matched: Option<(&DagNodeCheckpoint, &str)> = None;
    let mut matched_len = 0usize;

    for (dep_id, dep_cp) in upstream {
        if dep_id.len() >= matched_len
            && let Some(after_id) = rest.strip_prefix(dep_id.as_str())
            && let Some(field) = after_id.strip_prefix('.')
            && !field.is_empty()
        {
            matched = Some((*dep_cp, field));
            matched_len = dep_id.len();
        }
    }

    let (dep_cp, field) = matched?;

    if field == "output" {
        if let Some(output) = &dep_cp.output {
            return Some(output.clone());
        }
        return dep_cp.artifacts.get("output").map(json_value_to_string);
    }

    if let Some(value) = dep_cp.artifacts.get(field) {
        return Some(json_value_to_string(value));
    }

    if let Some(art_key) = field.strip_prefix("artifacts.")
        && let Some(value) = dep_cp.artifacts.get(art_key)
    {
        return Some(json_value_to_string(value));
    }

    None
}

/// Renders a [`serde_json::Value`] into a clean interpolation string without extra quotes around strings.
fn json_value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    struct RecordingExecutor {
        inputs: Mutex<Vec<HandTaskInput>>,
        fail_once: Mutex<BTreeSet<String>>,
    }

    impl RecordingExecutor {
        fn with_retry_once(node_id: &str) -> Self {
            let mut set = BTreeSet::new();
            set.insert(node_id.to_owned());
            Self {
                inputs: Mutex::new(Vec::new()),
                fail_once: Mutex::new(set),
            }
        }

        fn recorded(&self) -> Vec<HandTaskInput> {
            self.inputs
                .lock()
                .map_or_else(|_| Vec::new(), |guard| guard.clone())
        }
    }

    impl HandTaskExecutor for RecordingExecutor {
        fn execute(
            &self,
            input: HandTaskInput,
        ) -> Pin<Box<dyn Future<Output = SwarmResult<HandTaskOutput>> + Send + '_>> {
            Box::pin(async move {
                if let Ok(mut guard) = self.inputs.lock() {
                    guard.push(input.clone());
                }

                let should_fail = self
                    .fail_once
                    .lock()
                    .is_ok_and(|mut guard| guard.remove(&input.task_id));
                if should_fail {
                    return Err(SwarmError::TaskExecutionFailed {
                        task_id: input.task_id,
                        attempts: input.attempt,
                        message: "transient failure".to_owned(),
                    });
                }

                let mut artifacts = BTreeMap::new();
                artifacts.insert(
                    "slug".to_owned(),
                    serde_json::Value::String(format!("{}-slug", input.task_id)),
                );
                artifacts.insert("score".to_owned(), serde_json::json!(99));

                Ok(HandTaskOutput {
                    hand_id: HandId::new(format!("h-{}", input.task_id)),
                    url: input.url,
                    snapshot_rev: Some(1),
                    output: Some(format!("out:{}", input.task_id)),
                    artifacts,
                })
            })
        }
    }

    fn browser_node(id: &str, url: &str, deps: &[&str]) -> DagNodeSpec {
        DagNodeSpec {
            id: id.to_owned(),
            name: None,
            kind: DagNodeKind::Browser {
                enclave: "default".to_owned(),
                url: url.to_owned(),
                actions: Vec::new(),
            },
            depends_on: deps.iter().copied().map(ToOwned::to_owned).collect(),
            timeout_ms: None,
            retry_max: 0,
        }
    }

    fn cli_node(id: &str, cmd: &[&str], deps: &[&str]) -> DagNodeSpec {
        DagNodeSpec {
            id: id.to_owned(),
            name: None,
            kind: DagNodeKind::Cli {
                enclave: "default".to_owned(),
                command: cmd.iter().copied().map(ToOwned::to_owned).collect(),
                env: BTreeMap::new(),
            },
            depends_on: deps.iter().copied().map(ToOwned::to_owned).collect(),
            timeout_ms: None,
            retry_max: 0,
        }
    }

    #[test]
    fn rejects_self_loop_and_multi_node_cycle_and_rolls_back_add_edge() -> SwarmResult<()> {
        let self_loop = WorkflowDag::from_nodes(
            "self-loop",
            vec![browser_node("a", "https://example.com", &["a"])],
        );
        assert!(matches!(self_loop, Err(SwarmError::DagCycleDetected(_))));

        let cycle = WorkflowDag::from_nodes(
            "cycle",
            vec![
                browser_node("a", "https://example.com/a", &["b"]),
                browser_node("b", "https://example.com/b", &["a"]),
            ],
        );
        assert!(matches!(cycle, Err(SwarmError::DagCycleDetected(_))));

        let mut dag = WorkflowDag::new("incremental");
        dag.add_node(browser_node("a", "https://example.com/a", &[]))?;
        dag.add_node(browser_node("b", "https://example.com/b", &[]))?;
        dag.add_edge("a", "b")?;
        let bad_edge = dag.add_edge("b", "a");
        assert!(matches!(bad_edge, Err(SwarmError::DagCycleDetected(_))));
        dag.validate()?;
        assert_eq!(
            dag.topological_waves()?,
            vec![vec!["a".to_owned()], vec!["b".to_owned()]]
        );

        Ok(())
    }

    #[tokio::test]
    async fn mixed_dag_injects_upstream_env_and_expands_tokens() -> SwarmResult<()> {
        let mut combine = cli_node(
            "combine",
            &[
                "echo",
                "{{upstream.fetch-a.output}}",
                "{{upstream.fetch-b.slug}}",
                "{{upstream.fetch-b.score}}",
            ],
            &["fetch-a", "fetch-b"],
        );
        if let DagNodeKind::Cli { ref mut env, .. } = combine.kind {
            env.insert(
                "REPORT_REF".to_owned(),
                "ref={{upstream.fetch-a.slug}}".to_owned(),
            );
        }

        let dag = WorkflowDag::from_nodes(
            "fan-out-fan-in",
            vec![
                browser_node("fetch-a", "https://example.com/a", &[]),
                browser_node("fetch-b", "https://example.com/b", &[]),
                combine,
            ],
        )?;

        let executor = Arc::new(RecordingExecutor::with_retry_once("fetch-a"));
        let mut nodes_with_retry = dag;
        if let Some(&idx) = nodes_with_retry.index_by_id.get("fetch-a")
            && let Some(spec) = nodes_with_retry.graph.node_weight_mut(idx)
        {
            spec.retry_max = 1;
        }

        let runner = DagRunner::new(Arc::clone(&executor) as Arc<dyn HandTaskExecutor>, 4)?
            .with_retry_backoff_ms(1);
        let outcome = runner.execute(&nodes_with_retry).await?;

        assert_eq!(outcome.state, DagRunState::Completed);
        assert_eq!(
            outcome.executed_waves,
            vec![
                vec!["fetch-a".to_owned(), "fetch-b".to_owned()],
                vec!["combine".to_owned()],
            ]
        );

        let recorded = executor.recorded();
        let Some(combine_input) = recorded.iter().find(|item| item.task_id == "combine") else {
            return Err(SwarmError::DagNodeNotFound("combine".to_owned()));
        };
        assert_eq!(
            combine_input.command.as_deref(),
            Some(
                &[
                    "echo".to_owned(),
                    "out:fetch-a".to_owned(),
                    "fetch-b-slug".to_owned(),
                    "99".to_owned(),
                ][..]
            )
        );
        assert_eq!(
            combine_input
                .env
                .get("SAHASRA_UPSTREAM_FETCH_A_OUTPUT")
                .map(String::as_str),
            Some("out:fetch-a")
        );
        assert_eq!(
            combine_input.env.get("REPORT_REF").map(String::as_str),
            Some("ref=fetch-a-slug")
        );
        assert!(combine_input.env.contains_key("SAHASRA_UPSTREAM_JSON"));
        assert!(
            combine_input
                .env
                .contains_key("SAHASRA_UPSTREAM_FETCH_B_ARTIFACTS_JSON")
        );

        Ok(())
    }

    #[tokio::test]
    async fn approval_gate_pauses_emits_event_and_resumes_after_approval() -> SwarmResult<()> {
        let dag = WorkflowDag::from_nodes(
            "gated-deploy",
            vec![
                browser_node("build", "https://ci.example.com", &[]),
                DagNodeSpec {
                    id: "approve".to_owned(),
                    name: Some("Prod approval".to_owned()),
                    kind: DagNodeKind::ApprovalGate {
                        prompt: "Approve production deployment?".to_owned(),
                        required_reviewers: 1,
                    },
                    depends_on: vec!["build".to_owned()],
                    timeout_ms: None,
                    retry_max: 0,
                },
                cli_node("deploy", &["deploy", "--prod"], &["approve"]),
            ],
        )?;

        let executor = Arc::new(RecordingExecutor::default());
        let (event_tx, mut event_rx) = broadcast::channel(16);
        let runner = DagRunner::new(Arc::clone(&executor) as Arc<dyn HandTaskExecutor>, 2)?
            .with_event_sender(event_tx);

        let paused = runner.execute(&dag).await?;
        assert_eq!(
            paused.state,
            DagRunState::PausedForApproval {
                pending_gates: vec!["approve".to_owned()],
            }
        );

        let received = event_rx.try_recv().map_err(|err| {
            SwarmError::CheckpointError(format!("expected takeover event: {err}"))
        })?;
        assert!(matches!(
            received,
            DaemonEvent::TakeoverRequested {
                ref hand_id,
                ref requested_by,
                ref reason,
                ..
            } if hand_id.as_str() == "dag-gate:approve"
                && requested_by == "dag-runner"
                && reason == "Approve production deployment?"
        ));

        let mut ckpt = paused.checkpoint;
        DagRunner::approve_gate(&mut ckpt, "approve", "alice", Some("LGTM".to_owned()))?;

        let resumed = runner.execute_from_checkpoint(&dag, ckpt).await?;
        assert_eq!(resumed.state, DagRunState::Completed);
        assert_eq!(resumed.skipped_nodes, vec!["build".to_owned()]);
        assert_eq!(
            resumed.executed_waves,
            vec![vec!["approve".to_owned()], vec!["deploy".to_owned()]]
        );

        let recorded = executor.recorded();
        let build_runs = recorded
            .iter()
            .filter(|item| item.task_id == "build")
            .count();
        assert_eq!(build_runs, 1);

        Ok(())
    }
}
