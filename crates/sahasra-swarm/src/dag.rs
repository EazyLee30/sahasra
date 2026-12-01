//! `petgraph`-backed declarative DAG workflow engine foundation (Phase 4 ready,
//! usable immediately in tests and future `sahasra orchestrate`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use petgraph::algo::toposort;
use petgraph::graph::{DiGraph, NodeIndex};
use sahasra_core::{
    ActKind, ActRequest, AuditRecord, AuthContext, CallerSource, CreateHandRequest, DaemonEvent,
    EngineMode, HandId, InteractionMode, SahasraError, SahasraResult, SnapshotRequest,
};
use sahasra_runtime::HandSupervisor;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task::JoinSet;
use tracing::{debug, warn};

use crate::bus::SwarmEventBus;

const TAKEOVER_REQUIRED_MARKER: &str = "POLICY_TAKEOVER_REQUIRED";

/// Executable node kind inside a [`DagWorkflowSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DagNodeKind {
    /// Launches a Browser Hand inside `enclave`, navigates to `url`, executes `actions`,
    /// and captures a compact AXTree snapshot as its node output.
    Browser {
        enclave: String,
        url: String,
        #[serde(default)]
        actions: Vec<ActKind>,
    },
    /// Human-in-the-loop approval gate pausing downstream execution with checkpointable state.
    ApprovalGate { prompt: String },
    /// Lightweight deterministic transformation or join node emitting `output`
    /// (supports `{{node_id}}` and `{{outputs.node_id}}` upstream output interpolation).
    Noop {
        #[serde(default)]
        output: String,
    },
}

/// Declarative node definition inside a [`DagWorkflowSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeSpec {
    pub id: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub kind: DagNodeKind,
}

/// Declarative DAG workflow specification validated and executed by [`DagEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagWorkflowSpec {
    pub name: String,
    pub concurrency: usize,
    pub nodes: Vec<DagNodeSpec>,
}

/// Execution lifecycle state of a single DAG node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagNodeState {
    #[default]
    Pending,
    Running,
    WaitingApproval,
    Succeeded,
    Failed,
    Skipped,
}

/// Per-node execution outcome recorded inside [`DagRunReport`] and [`DagCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeOutcome {
    pub node_id: String,
    pub state: DagNodeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<HandId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub upstream_outputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

impl DagNodeOutcome {
    fn pending(node_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            state: DagNodeState::Pending,
            hand_id: None,
            output: None,
            upstream_outputs: BTreeMap::new(),
            error: None,
            elapsed_ms: 0,
        }
    }
}

/// Serializable checkpoint capturing completed nodes and approved gates so a paused
/// or interrupted workflow can resume without re-running already-succeeded nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagCheckpoint {
    pub workflow_name: String,
    pub nodes: BTreeMap<String, DagNodeOutcome>,
    #[serde(default)]
    pub approved_gates: BTreeSet<String>,
}

impl DagCheckpoint {
    /// Captures a checkpoint from a [`DagRunReport`].
    pub fn from_report(report: &DagRunReport) -> Self {
        Self {
            workflow_name: report.workflow_name.clone(),
            nodes: report.nodes.clone(),
            approved_gates: BTreeSet::new(),
        }
    }

    /// Marks an [`DagNodeKind::ApprovalGate`] node as approved for the next resume pass.
    pub fn approve(&mut self, node_id: impl Into<String>) {
        self.approved_gates.insert(node_id.into());
    }
}

/// Aggregated execution report returned by [`DagEngine::run`] and
/// [`DagEngine::run_from_checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagRunReport {
    pub workflow_name: String,
    pub nodes: BTreeMap<String, DagNodeOutcome>,
    pub topological_order: Vec<String>,
}

impl DagRunReport {
    /// Returns `true` if every node has reached a terminal state
    /// (`Succeeded`, `Failed`, or `Skipped`).
    pub fn is_complete(&self) -> bool {
        self.nodes.values().all(|outcome| {
            matches!(
                outcome.state,
                DagNodeState::Succeeded | DagNodeState::Failed | DagNodeState::Skipped
            )
        })
    }

    /// Returns `true` if at least one node ended in [`DagNodeState::Failed`].
    pub fn has_failures(&self) -> bool {
        self.nodes
            .values()
            .any(|outcome| outcome.state == DagNodeState::Failed)
    }

    /// Returns the IDs of nodes currently paused in [`DagNodeState::WaitingApproval`].
    pub fn waiting_approval_nodes(&self) -> Vec<&str> {
        self.nodes
            .values()
            .filter(|outcome| outcome.state == DagNodeState::WaitingApproval)
            .map(|outcome| outcome.node_id.as_str())
            .collect()
    }

    /// Converts this report into a serializable [`DagCheckpoint`] for resuming later.
    pub fn to_checkpoint(&self) -> DagCheckpoint {
        DagCheckpoint::from_report(self)
    }
}

/// `petgraph`-backed parallel DAG workflow engine running Browser, ApprovalGate, and Noop nodes
/// through [`HandSupervisor`].
#[derive(Debug, Clone)]
pub struct DagEngine {
    supervisor: Arc<HandSupervisor>,
    event_bus: Option<Arc<SwarmEventBus>>,
    cleanup_hands_on_finish: bool,
}

impl DagEngine {
    /// Creates a new [`DagEngine`] backed by `supervisor` with automatic Hand cleanup enabled.
    pub const fn new(supervisor: Arc<HandSupervisor>) -> Self {
        Self {
            supervisor,
            event_bus: None,
            cleanup_hands_on_finish: true,
        }
    }

    /// Attaches an optional [`SwarmEventBus`] to receive structured DAG audit events.
    pub fn with_event_bus(mut self, bus: Arc<SwarmEventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Configures whether completed Browser Hands are closed automatically after node completion.
    pub const fn with_cleanup_hands_on_finish(mut self, cleanup: bool) -> Self {
        self.cleanup_hands_on_finish = cleanup;
        self
    }

    /// Validates `spec` using `petgraph::graph::DiGraph` and `petgraph::algo::toposort`,
    /// rejecting empty workflows, duplicate IDs, missing dependency references, and cycles
    /// with [`SahasraError::InvalidConfig`].
    ///
    /// Returns the validated topological execution order of node IDs.
    pub fn validate_spec(spec: &DagWorkflowSpec) -> SahasraResult<Vec<String>> {
        let (_, topo_order) = build_and_validate_graph(spec)?;
        Ok(topo_order)
    }

    /// Validates and executes `spec` from scratch, running independent ready nodes in parallel
    /// up to `spec.concurrency`.
    pub async fn run(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        spec: &DagWorkflowSpec,
    ) -> SahasraResult<DagRunReport> {
        let empty_checkpoint = DagCheckpoint {
            workflow_name: spec.name.clone(),
            nodes: BTreeMap::new(),
            approved_gates: BTreeSet::new(),
        };
        self.run_from_checkpoint(auth, source, spec, &empty_checkpoint)
            .await
    }

    /// Resumes or executes `spec` starting from a previously saved [`DagCheckpoint`].
    ///
    /// Nodes already marked [`DagNodeState::Succeeded`] in `checkpoint` are reused without
    /// re-execution, and any [`DagNodeKind::ApprovalGate`] listed in `checkpoint.approved_gates`
    /// is released so downstream nodes proceed.
    #[allow(clippy::too_many_lines)]
    pub async fn run_from_checkpoint(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        spec: &DagWorkflowSpec,
        checkpoint: &DagCheckpoint,
    ) -> SahasraResult<DagRunReport> {
        if checkpoint.workflow_name != spec.name {
            return Err(SahasraError::InvalidConfig(format!(
                "checkpoint workflow `{}` does not match spec `{}`",
                checkpoint.workflow_name, spec.name
            )));
        }

        let (spec_map, topological_order) = build_and_validate_graph(spec)?;

        let mut outcomes: BTreeMap<String, DagNodeOutcome> = BTreeMap::new();
        for node in &spec.nodes {
            if let Some(saved) = checkpoint.nodes.get(&node.id)
                && saved.state == DagNodeState::Succeeded
            {
                outcomes.insert(node.id.clone(), saved.clone());
            } else {
                outcomes.insert(node.id.clone(), DagNodeOutcome::pending(node.id.clone()));
            }
        }

        let mut in_flight: JoinSet<(String, DagNodeOutcome)> = JoinSet::new();

        loop {
            // 1. Propagate upstream failures/skips and resolve ready ApprovalGate nodes in
            //    topological order so multi-hop skips and approved gates settle deterministically.
            for node_id in &topological_order {
                let current_state = outcomes
                    .get(node_id)
                    .map_or(DagNodeState::Pending, |outcome| outcome.state);
                if current_state != DagNodeState::Pending {
                    continue;
                }

                let Some(node_spec) = spec_map.get(node_id.as_str()) else {
                    continue;
                };

                if let Some(failed_dep) =
                    first_failed_or_skipped_dep(&node_spec.depends_on, &outcomes)
                {
                    if let Some(slot) = outcomes.get_mut(node_id) {
                        slot.state = DagNodeState::Skipped;
                        slot.error = Some(format!(
                            "skipped due to upstream failure/skip in `{failed_dep}`"
                        ));
                    }
                    continue;
                }

                if all_deps_succeeded(&node_spec.depends_on, &outcomes)
                    && let DagNodeKind::ApprovalGate { prompt } = &node_spec.kind
                {
                    let upstream_outputs =
                        collect_direct_upstream_outputs(&node_spec.depends_on, &outcomes);
                    let approved = checkpoint.approved_gates.contains(node_id);
                    if let Some(slot) = outcomes.get_mut(node_id) {
                        slot.upstream_outputs = upstream_outputs;
                        if approved {
                            slot.state = DagNodeState::Succeeded;
                            slot.output = Some(format!("approved: {prompt}"));
                            slot.error = None;
                        } else {
                            slot.state = DagNodeState::WaitingApproval;
                            slot.output = Some(prompt.clone());
                            slot.error = None;
                        }
                    }
                    self.emit_dag_audit(
                        &spec.name,
                        node_id,
                        None,
                        &auth.principal,
                        if approved {
                            "approved"
                        } else {
                            "waiting_approval"
                        },
                    );
                }
            }

            // 2. Spawn all ready executable nodes up to `spec.concurrency`.
            while in_flight.len() < spec.concurrency {
                let next_ready = topological_order.iter().find(|node_id| {
                    let is_pending = outcomes
                        .get(node_id.as_str())
                        .is_some_and(|outcome| outcome.state == DagNodeState::Pending);
                    if !is_pending {
                        return false;
                    }
                    let Some(node_spec) = spec_map.get(node_id.as_str()) else {
                        return false;
                    };
                    !matches!(node_spec.kind, DagNodeKind::ApprovalGate { .. })
                        && all_deps_succeeded(&node_spec.depends_on, &outcomes)
                });

                let Some(ready_id) = next_ready.cloned() else {
                    break;
                };

                let Some(node_spec) = spec_map.get(ready_id.as_str()).cloned() else {
                    break;
                };

                let direct_upstream =
                    collect_direct_upstream_outputs(&node_spec.depends_on, &outcomes);
                let all_succeeded_outputs = collect_all_succeeded_outputs(&outcomes);

                if let Some(slot) = outcomes.get_mut(&ready_id) {
                    slot.state = DagNodeState::Running;
                    slot.upstream_outputs.clone_from(&direct_upstream);
                }

                let supervisor = Arc::clone(&self.supervisor);
                let auth_cloned = auth.clone();
                let workflow_name = spec.name.clone();
                let cleanup = self.cleanup_hands_on_finish;

                in_flight.spawn(async move {
                    let outcome = execute_dag_node(
                        &supervisor,
                        &auth_cloned,
                        source,
                        &workflow_name,
                        &node_spec,
                        direct_upstream,
                        &all_succeeded_outputs,
                        cleanup,
                    )
                    .await;
                    (ready_id, outcome)
                });
            }

            // 3. Exit once nothing is running and nothing else can become ready.
            if in_flight.is_empty() {
                break;
            }

            if let Some(joined) = in_flight.join_next().await {
                match joined {
                    Ok((node_id, outcome)) => {
                        let status_label = dag_state_label(outcome.state);
                        self.emit_dag_audit(
                            &spec.name,
                            &node_id,
                            outcome.hand_id.clone(),
                            &auth.principal,
                            status_label,
                        );
                        outcomes.insert(node_id, outcome);
                    }
                    Err(err) => {
                        warn!(workflow = %spec.name, error = %err, "DAG worker task panicked");
                        return Err(SahasraError::Internal(format!(
                            "DAG worker task panicked in workflow `{}`: {err}",
                            spec.name
                        )));
                    }
                }
            }
        }

        Ok(DagRunReport {
            workflow_name: spec.name.clone(),
            nodes: outcomes,
            topological_order,
        })
    }

    fn emit_dag_audit(
        &self,
        workflow_name: &str,
        node_id: &str,
        hand_id: Option<HandId>,
        actor: &str,
        outcome: &str,
    ) {
        if let Some(bus) = &self.event_bus {
            bus.publish(DaemonEvent::AuditLogged {
                record: AuditRecord::new(
                    self.supervisor.config().default_enclave.as_str(),
                    hand_id,
                    actor,
                    "dag.node",
                    outcome,
                    json!({
                        "workflow": workflow_name,
                        "node_id": node_id,
                    }),
                ),
            });
        }
    }
}

fn build_and_validate_graph(
    spec: &DagWorkflowSpec,
) -> SahasraResult<(HashMap<String, DagNodeSpec>, Vec<String>)> {
    if spec.name.trim().is_empty() {
        return Err(SahasraError::InvalidConfig(
            "DAG workflow name must not be empty".to_owned(),
        ));
    }
    if spec.concurrency == 0 {
        return Err(SahasraError::InvalidConfig(
            "DAG workflow concurrency must be at least 1".to_owned(),
        ));
    }
    if spec.nodes.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "DAG workflow must contain at least one node".to_owned(),
        ));
    }

    let mut graph: DiGraph<String, ()> = DiGraph::with_capacity(spec.nodes.len(), spec.nodes.len());
    let mut index_by_id: HashMap<String, NodeIndex> = HashMap::with_capacity(spec.nodes.len());
    let mut spec_by_id: HashMap<String, DagNodeSpec> = HashMap::with_capacity(spec.nodes.len());

    for node in &spec.nodes {
        if node.id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "DAG node id must not be empty".to_owned(),
            ));
        }
        if index_by_id.contains_key(&node.id) {
            return Err(SahasraError::InvalidConfig(format!(
                "duplicate DAG node id `{}` in workflow `{}`",
                node.id, spec.name
            )));
        }

        if let DagNodeKind::Browser { enclave, url, .. } = &node.kind {
            if enclave.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(format!(
                    "browser node `{}` must specify a non-empty enclave",
                    node.id
                )));
            }
            if url.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(format!(
                    "browser node `{}` must specify a non-empty url",
                    node.id
                )));
            }
        }

        let idx = graph.add_node(node.id.clone());
        index_by_id.insert(node.id.clone(), idx);
        spec_by_id.insert(node.id.clone(), node.clone());
    }

    for node in &spec.nodes {
        let target_idx = index_by_id[&node.id];
        for dep in &node.depends_on {
            if dep == &node.id {
                return Err(SahasraError::InvalidConfig(format!(
                    "cycle detected in DAG workflow `{}`: node `{}` depends on itself",
                    spec.name, node.id
                )));
            }
            let Some(&dep_idx) = index_by_id.get(dep) else {
                return Err(SahasraError::InvalidConfig(format!(
                    "DAG node `{}` depends on missing node `{dep}` in workflow `{}`",
                    node.id, spec.name
                )));
            };
            graph.add_edge(dep_idx, target_idx, ());
        }
    }

    let ordered_indices = toposort(&graph, None).map_err(|cycle| {
        let offending = &graph[cycle.node_id()];
        SahasraError::InvalidConfig(format!(
            "cycle detected in DAG workflow `{}` involving node `{offending}`",
            spec.name
        ))
    })?;

    let topological_order = ordered_indices
        .into_iter()
        .map(|idx| graph[idx].clone())
        .collect();

    Ok((spec_by_id, topological_order))
}

#[allow(clippy::too_many_arguments)]
async fn execute_dag_node(
    supervisor: &HandSupervisor,
    auth: &AuthContext,
    source: CallerSource,
    workflow_name: &str,
    node: &DagNodeSpec,
    upstream_outputs: BTreeMap<String, String>,
    template_vars: &BTreeMap<String, String>,
    cleanup_hands_on_finish: bool,
) -> DagNodeOutcome {
    let started = Instant::now();

    match &node.kind {
        DagNodeKind::Noop { output } => {
            let rendered = render_template(output, template_vars);
            DagNodeOutcome {
                node_id: node.id.clone(),
                state: DagNodeState::Succeeded,
                hand_id: None,
                output: Some(rendered),
                upstream_outputs,
                error: None,
                elapsed_ms: duration_to_ms(started.elapsed()),
            }
        }
        DagNodeKind::ApprovalGate { prompt } => DagNodeOutcome {
            node_id: node.id.clone(),
            state: DagNodeState::WaitingApproval,
            hand_id: None,
            output: Some(render_template(prompt, template_vars)),
            upstream_outputs,
            error: None,
            elapsed_ms: duration_to_ms(started.elapsed()),
        },
        DagNodeKind::Browser {
            enclave,
            url,
            actions,
        } => {
            execute_browser_dag_node(
                supervisor,
                auth,
                source,
                workflow_name,
                &node.id,
                enclave,
                url,
                actions,
                upstream_outputs,
                template_vars,
                cleanup_hands_on_finish,
                started,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_browser_dag_node(
    supervisor: &HandSupervisor,
    auth: &AuthContext,
    source: CallerSource,
    workflow_name: &str,
    node_id: &str,
    enclave: &str,
    url: &str,
    actions: &[ActKind],
    upstream_outputs: BTreeMap<String, String>,
    template_vars: &BTreeMap<String, String>,
    cleanup_hands_on_finish: bool,
    started: Instant,
) -> DagNodeOutcome {
    let rendered_url = render_template(url, template_vars);
    let rendered_actions: Vec<ActKind> = actions
        .iter()
        .map(|action| render_action_template(action, template_vars))
        .collect();

    let mut hand_id_opt: Option<HandId> = None;
    let result = async {
        let created = supervisor
            .create_hand(
                auth,
                source,
                CreateHandRequest {
                    name: format!("dag-{workflow_name}-{node_id}"),
                    enclave: enclave.to_owned(),
                    url: None,
                    engine_mode: EngineMode::Full,
                    interaction_mode: InteractionMode::Headless,
                },
            )
            .await?;
        let hand_id = created.hand_id;
        hand_id_opt = Some(hand_id.clone());

        supervisor
            .navigate(auth, source, &hand_id, &rendered_url)
            .await?;

        if !rendered_actions.is_empty() {
            supervisor
                .act(
                    auth,
                    source,
                    &hand_id,
                    &ActRequest {
                        actions: rendered_actions,
                    },
                )
                .await?;
        }

        let snap = supervisor
            .snapshot(auth, source, &hand_id, &SnapshotRequest::default())
            .await?;
        Ok::<_, SahasraError>((hand_id, snap.text))
    }
    .await;

    let elapsed_ms = duration_to_ms(started.elapsed());

    match result {
        Ok((hand_id, output)) => {
            if cleanup_hands_on_finish && let Err(err) = supervisor.close_hand(auth, &hand_id).await
            {
                debug!(
                    hand_id = %hand_id,
                    error = %err,
                    "best-effort close_hand after DAG browser node failed"
                );
            }
            DagNodeOutcome {
                node_id: node_id.to_owned(),
                state: DagNodeState::Succeeded,
                hand_id: Some(hand_id),
                output: Some(output),
                upstream_outputs,
                error: None,
                elapsed_ms,
            }
        }
        Err(err) if is_takeover_required(&err) => {
            // Preserve paused Hand for human takeover rather than closing it.
            DagNodeOutcome {
                node_id: node_id.to_owned(),
                state: DagNodeState::WaitingApproval,
                hand_id: hand_id_opt,
                output: None,
                upstream_outputs,
                error: Some(err.to_string()),
                elapsed_ms,
            }
        }
        Err(err) => {
            if cleanup_hands_on_finish
                && let Some(hid) = &hand_id_opt
                && let Err(close_err) = supervisor.close_hand(auth, hid).await
            {
                debug!(
                    hand_id = %hid,
                    error = %close_err,
                    "best-effort close_hand after failed DAG browser node failed"
                );
            }
            DagNodeOutcome {
                node_id: node_id.to_owned(),
                state: DagNodeState::Failed,
                hand_id: hand_id_opt,
                output: None,
                upstream_outputs,
                error: Some(err.to_string()),
                elapsed_ms,
            }
        }
    }
}

fn first_failed_or_skipped_dep<'a>(
    deps: &'a [String],
    outcomes: &BTreeMap<String, DagNodeOutcome>,
) -> Option<&'a str> {
    deps.iter().find_map(|dep| {
        outcomes
            .get(dep)
            .filter(|outcome| matches!(outcome.state, DagNodeState::Failed | DagNodeState::Skipped))
            .map(|_| dep.as_str())
    })
}

fn all_deps_succeeded(deps: &[String], outcomes: &BTreeMap<String, DagNodeOutcome>) -> bool {
    deps.iter().all(|dep| {
        outcomes
            .get(dep)
            .is_some_and(|outcome| outcome.state == DagNodeState::Succeeded)
    })
}

fn collect_direct_upstream_outputs(
    deps: &[String],
    outcomes: &BTreeMap<String, DagNodeOutcome>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for dep in deps {
        if let Some(outcome) = outcomes.get(dep)
            && let Some(output) = &outcome.output
        {
            map.insert(dep.clone(), output.clone());
        }
    }
    map
}

fn collect_all_succeeded_outputs(
    outcomes: &BTreeMap<String, DagNodeOutcome>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (id, outcome) in outcomes {
        if outcome.state == DagNodeState::Succeeded
            && let Some(output) = &outcome.output
        {
            map.insert(id.clone(), output.clone());
        }
    }
    map
}

fn render_template(input: &str, vars: &BTreeMap<String, String>) -> String {
    if !input.contains("{{") {
        return input.to_owned();
    }
    let mut rendered = input.to_owned();
    for (key, value) in vars {
        let short_placeholder = format!("{{{{{key}}}}}");
        if rendered.contains(&short_placeholder) {
            rendered = rendered.replace(&short_placeholder, value);
        }
        let scoped_placeholder = format!("{{{{outputs.{key}}}}}");
        if rendered.contains(&scoped_placeholder) {
            rendered = rendered.replace(&scoped_placeholder, value);
        }
    }
    rendered
}

fn render_action_template(action: &ActKind, vars: &BTreeMap<String, String>) -> ActKind {
    match action {
        ActKind::Navigate { url } => ActKind::Navigate {
            url: render_template(url, vars),
        },
        ActKind::Type {
            handle,
            text,
            submit,
        } => ActKind::Type {
            handle: handle.clone(),
            text: render_template(text, vars),
            submit: *submit,
        },
        ActKind::Eval { expression } => ActKind::Eval {
            expression: render_template(expression, vars),
        },
        ActKind::Click { .. } | ActKind::Key { .. } | ActKind::WaitMs { .. } => action.clone(),
    }
}

fn is_takeover_required(err: &SahasraError) -> bool {
    matches!(err, SahasraError::PolicyDenied(msg) if msg.contains(TAKEOVER_REQUIRED_MARKER))
}

fn duration_to_ms(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

const fn dag_state_label(state: DagNodeState) -> &'static str {
    match state {
        DagNodeState::Pending => "pending",
        DagNodeState::Running => "running",
        DagNodeState::WaitingApproval => "waiting_approval",
        DagNodeState::Succeeded => "succeeded",
        DagNodeState::Failed => "failed",
        DagNodeState::Skipped => "skipped",
    }
}
