//! Control-plane backend trait, DTOs, and in-memory local daemon implementation.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::{self, Write as _};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, AuditRecord, AuditSink, AuthContext, AuthProvider,
    BrowserEngine, CallerSource, CommercialFeature, CreateHandRequest, DaemonEvent,
    DefaultPolicyHook, EnclaveConfig, EngineMode, EntitlementGate, GlobalConfig, HandId, HandKind,
    HandState, HandSummary, HealthResponse, InteractionMode, LicenseStatusResponse,
    LocalOnlyOverflowScheduler, LocalUidAuthProvider, NoopAuditSink, OverflowMode,
    OverflowScheduler, OverflowTarget, PlacementRequest, PolicyAction, PolicyEnforcementHook,
    SahasraError, SahasraResult, SnapshotMode, SnapshotNode, SnapshotRequest, SnapshotResponse,
    SwarmRunRequest, SwarmRunStatus, SwarmTaskResult, SwarmTaskSpec, SwarmTaskState,
    TakeoverRequest,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, Semaphore, broadcast};
use tokio::task::JoinSet;

/// Boxed `Send` future type used for dyn-compatible async methods on [`ControlPlaneBackend`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_AUDIT_CAPACITY: usize = 1024;
const MAX_SNAPSHOT_HISTORY: usize = 64;
const MAX_WAIT_ACTION_MS: u64 = 2_000;
const FULL_ENGINE_ESTIMATED_RAM_MB: u64 = 160;
const ECO_ENGINE_ESTIMATED_RAM_MB: u64 = 48;
const RAM_PRESSURE_SOFT_PCT: u64 = 70;
const RAM_PRESSURE_HARD_PCT: u64 = 90;
const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 800;

const fn default_resume_snapshot() -> bool {
    true
}

/// Navigation action executed by `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigateAction {
    #[default]
    Goto,
    Back,
    Forward,
    Reload,
}

impl NavigateAction {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Goto => "goto",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Reload => "reload",
        }
    }
}

/// Request DTO for `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NavigateRequest {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub action: NavigateAction,
}

/// Response DTO for `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigateResponse {
    pub hand_id: HandId,
    pub url: String,
    pub title: String,
    pub snapshot_rev: u64,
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
    #[serde(default)]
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
    pub previous_state: HandState,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
    pub url: Option<String>,
    pub snapshot_rev: u64,
    pub human_note: Option<String>,
    pub agent_queue_frozen: bool,
}

/// Optional query filter for `GET /v1/hands`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HandListFilter {
    #[serde(default)]
    pub state: Option<HandState>,
    #[serde(default)]
    pub enclave: Option<String>,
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
}

/// Dyn-compatible control-plane backend contract used by HTTP routes and WebSocket streams.
pub trait ControlPlaneBackend: Send + Sync + fmt::Debug {
    fn health(&self) -> BoxFuture<'_, SahasraResult<HealthResponse>>;

    fn license_status(&self) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>>;

    fn list_hands(&self, filter: HandListFilter) -> BoxFuture<'_, SahasraResult<Vec<HandSummary>>>;

    fn create_hand(&self, req: CreateHandRequest) -> BoxFuture<'_, SahasraResult<HandSummary>>;

    fn get_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>>;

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

    fn act(&self, hand_id: &HandId, req: ActRequest) -> BoxFuture<'_, SahasraResult<ActResponse>>;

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

    fn start_swarm_run(&self, req: SwarmRunRequest)
    -> BoxFuture<'_, SahasraResult<SwarmRunStatus>>;

    fn list_swarm_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatus>>>;

    fn get_swarm_run(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>>;

    fn list_audit_records(
        &self,
        query: AuditQuery,
    ) -> BoxFuture<'_, SahasraResult<Vec<AuditRecord>>>;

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
}

impl HandRecord {
    fn new(params: NewHandParams) -> Self {
        let now = Utc::now();
        let engine = default_browser_engine(params.engine_mode);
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
            url: params.url,
            title: summary_title,
            rss_mb,
            pid: Some(params.pid),
            snapshot_rev: 1,
            created_at: now,
            updated_at: now,
        };

        Self {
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
        }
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
        (target_url, title)
    }

    fn apply_single_action(
        &mut self,
        action: &ActKind,
        actor: &str,
    ) -> SahasraResult<Option<DaemonEvent>> {
        let now = Utc::now();
        match action {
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
                let idx = self.find_node_index(handle)?;
                let label = self.nodes[idx].name.clone();
                self.upsert_status_node(format!("click:{handle}"));
                Ok(Some(cursor_event(
                    &self.summary.hand_id,
                    actor,
                    idx,
                    Some(handle.clone()),
                    Some(label),
                    now,
                )))
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let idx = self.find_node_index(handle)?;
                let label = self.nodes[idx].name.clone();
                self.nodes[idx].value = Some(text.clone());
                if *submit {
                    self.upsert_status_node(format!("type+submit:{handle}"));
                }
                Ok(Some(cursor_event(
                    &self.summary.hand_id,
                    actor,
                    idx,
                    Some(handle.clone()),
                    Some(label),
                    now,
                )))
            }
            ActKind::Key { key } => {
                let trimmed = key.trim();
                if trimmed.is_empty() {
                    return Err(SahasraError::InvalidConfig(
                        "key action requires a non-empty key name".to_owned(),
                    ));
                }
                self.upsert_status_node(format!("key:{trimmed}"));
                Ok(Some(cursor_event(
                    &self.summary.hand_id,
                    actor,
                    0,
                    None,
                    Some(format!("key:{trimmed}")),
                    now,
                )))
            }
            ActKind::WaitMs { ms } => {
                self.upsert_status_node(format!("wait:{ms}ms"));
                Ok(None)
            }
            ActKind::Eval { expression } => {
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
                self.upsert_status_node(result);
                Ok(None)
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
    next_swarm_seq: u64,
    hands: BTreeMap<HandId, HandRecord>,
    swarms: BTreeMap<String, SwarmRunStatus>,
    audit_log: VecDeque<AuditRecord>,
}

impl DaemonStore {
    fn total_rss_mb(&self) -> u64 {
        self.hands
            .values()
            .map(|hand| hand.summary.rss_mb)
            .fold(0_u64, u64::saturating_add)
    }

    fn active_hands_count(&self) -> usize {
        self.hands
            .values()
            .filter(|hand| !hand.summary.state.is_terminal())
            .count()
    }
}

struct ValidatedCreateHand {
    name: String,
    enclave: String,
    enclave_cfg: EnclaveConfig,
    url: Option<String>,
    engine_mode: EngineMode,
    interaction_mode: InteractionMode,
}

/// Local in-memory [`ControlPlaneBackend`] implementing Hand lifecycle, snapshots,
/// zero-restart takeover/resume, bounded Swarm execution, audit ring buffer, and event bus.
pub struct LocalDaemonBackend {
    config: GlobalConfig,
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
}

impl fmt::Debug for LocalDaemonBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalDaemonBackend")
            .field("config", &self.config)
            .field("socket_path", &self.socket_path)
            .field("edition", &self.entitlement_gate.edition())
            .field("license_path", &self.license_path)
            .field("audit_capacity", &self.audit_capacity)
            .finish_non_exhaustive()
    }
}

impl LocalDaemonBackend {
    /// Creates a new [`LocalDaemonBackend`] configured with Community Edition defaults.
    pub fn new(config: GlobalConfig, socket_path: impl Into<String>) -> Self {
        let (events, _) = broadcast::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        Self {
            config,
            socket_path: socket_path.into(),
            started_at: Instant::now(),
            entitlement_gate: EntitlementGate::community(),
            license_path: None,
            auth_provider: Arc::new(LocalUidAuthProvider::community_default()),
            audit_sink: Arc::new(NoopAuditSink),
            policy_hook: Arc::new(DefaultPolicyHook),
            overflow_scheduler: Arc::new(LocalOnlyOverflowScheduler),
            events,
            audit_capacity: DEFAULT_AUDIT_CAPACITY,
            store: Arc::new(RwLock::new(DaemonStore::default())),
        }
    }

    /// Overrides the active [`EntitlementGate`].
    pub fn with_entitlement_gate(mut self, gate: EntitlementGate) -> Self {
        self.entitlement_gate = gate;
        self
    }

    /// Sets the reported license file path returned by `GET /v1/license`.
    pub fn with_license_path(mut self, license_path: Option<String>) -> Self {
        self.license_path = license_path;
        self
    }

    /// Overrides the [`AuthProvider`] extension hook.
    pub fn with_auth_provider(mut self, auth_provider: Arc<dyn AuthProvider>) -> Self {
        self.auth_provider = auth_provider;
        self
    }

    /// Overrides the [`AuditSink`] extension hook.
    pub fn with_audit_sink(mut self, audit_sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = audit_sink;
        self
    }

    /// Overrides the [`PolicyEnforcementHook`] extension hook.
    pub fn with_policy_hook(mut self, policy_hook: Arc<dyn PolicyEnforcementHook>) -> Self {
        self.policy_hook = policy_hook;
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

    /// Returns a clone of the broadcast sender for daemon events.
    pub fn event_sender(&self) -> broadcast::Sender<DaemonEvent> {
        self.events.clone()
    }

    async fn record_audit(&self, record: AuditRecord) -> SahasraResult<()> {
        if self.audit_capacity > 0 {
            let mut store = self.store.write().await;
            while store.audit_log.len() >= self.audit_capacity {
                store.audit_log.pop_front();
            }
            store.audit_log.push_back(record.clone());
        }

        self.audit_sink.record(&record).await?;
        let _ = self.events.send(DaemonEvent::AuditLogged { record });
        Ok(())
    }

    fn emit_event(&self, event: DaemonEvent) {
        let _ = self.events.send(event);
    }

    fn check_capacity_limits(
        &self,
        active_hands: usize,
        used_mb: u64,
        requested_mb: u64,
        enforce_ram: bool,
    ) -> SahasraResult<()> {
        if active_hands >= self.config.max_concurrent_hands {
            if matches!(
                self.config.overflow_mode,
                OverflowMode::CloudOnPressure | OverflowMode::CloudOnly
            ) {
                self.entitlement_gate
                    .require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: self.config.max_ram_mb,
            });
        }
        if enforce_ram && used_mb.saturating_add(requested_mb) > self.config.max_ram_mb {
            if self.config.overflow_mode == OverflowMode::CloudOnPressure {
                self.entitlement_gate
                    .require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: self.config.max_ram_mb,
            });
        }
        Ok(())
    }

    fn check_ram_pressure_warning(
        &self,
        store: &DaemonStore,
        timestamp: DateTime<Utc>,
    ) -> Option<DaemonEvent> {
        let limit_mb = self.config.max_ram_mb;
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
            affected_hands: store.hands.keys().cloned().collect(),
            timestamp,
        })
    }

    async fn enforce_action_policies(
        &self,
        auth: &AuthContext,
        enclave_cfg: &EnclaveConfig,
        current_url: Option<String>,
        actions: &[ActKind],
    ) -> SahasraResult<()> {
        for action in actions {
            let policy_action = match action {
                ActKind::Navigate { url } => PolicyAction::Navigate { url: url.clone() },
                ActKind::Click { .. } => PolicyAction::ExecuteAction {
                    action_name: "click".to_owned(),
                    url: current_url.clone(),
                },
                ActKind::Type { .. } => PolicyAction::ExecuteAction {
                    action_name: "type".to_owned(),
                    url: current_url.clone(),
                },
                ActKind::Key { .. } => PolicyAction::ExecuteAction {
                    action_name: "key".to_owned(),
                    url: current_url.clone(),
                },
                ActKind::WaitMs { .. } => PolicyAction::ExecuteAction {
                    action_name: "wait_ms".to_owned(),
                    url: current_url.clone(),
                },
                ActKind::Eval { .. } => PolicyAction::ExecuteAction {
                    action_name: "eval".to_owned(),
                    url: current_url.clone(),
                },
            };
            let _ = self
                .policy_hook
                .enforce(auth, CallerSource::HumanLocal, enclave_cfg, &policy_action)
                .await?;
        }
        Ok(())
    }

    async fn create_hand_inner(&self, req: CreateHandRequest) -> SahasraResult<HandSummary> {
        let validated = validate_create_hand_request(req)?;
        self.entitlement_gate
            .require(CommercialFeature::CoreRuntime)?;
        let auth = self.auth_provider.authenticate(None).await?;
        let _ = self
            .policy_hook
            .enforce(
                &auth,
                CallerSource::HumanLocal,
                &validated.enclave_cfg,
                &PolicyAction::CreateHand,
            )
            .await?;

        let estimated_ram_mb = estimated_ram_mb_for(validated.engine_mode);
        let (active_hands, current_ram_mb) = {
            let store = self.store.read().await;
            (store.active_hands_count(), store.total_rss_mb())
        };
        self.check_capacity_limits(active_hands, current_ram_mb, estimated_ram_mb, false)?;

        let target = self
            .overflow_scheduler
            .schedule(
                &self.entitlement_gate,
                &PlacementRequest {
                    enclave: validated.enclave.clone(),
                    estimated_ram_mb,
                    current_ram_mb,
                    max_ram_mb: self.config.max_ram_mb,
                    mode: self.config.overflow_mode,
                },
            )
            .await?;

        let (summary, ram_warning) = self
            .insert_new_hand(validated, estimated_ram_mb, target)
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
        validated: ValidatedCreateHand,
        estimated_ram_mb: u64,
        target: OverflowTarget,
    ) -> SahasraResult<(HandSummary, Option<DaemonEvent>)> {
        let mut store = self.store.write().await;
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
            interaction_mode: validated.interaction_mode,
            takeover_token,
            pid,
        });
        let summary = record.summary.clone();
        store.hands.insert(hand_id, record);
        let warning = self.check_ram_pressure_warning(&store, summary.created_at);
        Ok((summary, warning))
    }

    async fn navigate_inner(
        &self,
        hand_id: HandId,
        req: NavigateRequest,
    ) -> SahasraResult<NavigateResponse> {
        let auth = self.auth_provider.authenticate(None).await?;
        let goto_url = resolve_goto_url(&req)?;
        let enclave_name = self.require_running_hand_enclave(&hand_id).await?;

        if let Some(ref url) = goto_url {
            let enclave_cfg = EnclaveConfig::default_for(&enclave_name);
            let _ = self
                .policy_hook
                .enforce(
                    &auth,
                    CallerSource::HumanLocal,
                    &enclave_cfg,
                    &PolicyAction::Navigate { url: url.clone() },
                )
                .await?;
        }

        let (url, title, snapshot_rev, interaction_mode, rss_mb, updated_at) = {
            let mut store = self.store.write().await;
            let hand = require_running_hand_mut(&mut store, &hand_id)?;
            let (url, title) = hand.apply_navigation(req.action, goto_url);
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            hand.summary.updated_at = Utc::now();
            hand.push_snapshot_revision(url.clone(), title.clone());
            (
                url,
                title,
                hand.summary.snapshot_rev,
                hand.summary.interaction_mode,
                hand.summary.rss_mb,
                hand.summary.updated_at,
            )
        };

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: HandState::Running,
            to: HandState::Running,
            interaction_mode,
            url: Some(url.clone()),
            rss_mb,
            reason: Some(format!("navigate:{}", req.action.as_str())),
            timestamp: updated_at,
        });

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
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
            hand_id,
            url,
            title,
            snapshot_rev,
        })
    }

    async fn act_inner(&self, hand_id: HandId, req: ActRequest) -> SahasraResult<ActResponse> {
        let auth = self.auth_provider.authenticate(None).await?;
        let (enclave_name, current_url) = {
            let store = self.store.read().await;
            let hand = require_running_hand(&store, &hand_id)?;
            (hand.summary.enclave.clone(), hand.summary.url.clone())
        };

        if req.actions.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "act request must contain at least one action".to_owned(),
            ));
        }

        let enclave_cfg = EnclaveConfig::default_for(&enclave_name);
        self.enforce_action_policies(&auth, &enclave_cfg, current_url, &req.actions)
            .await?;

        let mut applied = 0usize;
        for action in &req.actions {
            if let ActKind::WaitMs { ms } = action
                && *ms > 0
            {
                tokio::time::sleep(Duration::from_millis((*ms).min(MAX_WAIT_ACTION_MS))).await;
            }
            let maybe_cursor = {
                let mut store = self.store.write().await;
                let hand = require_running_hand_mut(&mut store, &hand_id)?;
                hand.apply_single_action(action, &auth.principal)?
            };
            if let Some(event) = maybe_cursor {
                self.emit_event(event);
            }
            applied += 1;
        }

        let (url, snapshot_rev) = {
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            hand.summary.snapshot_rev = hand.summary.snapshot_rev.saturating_add(1);
            hand.summary.updated_at = Utc::now();
            let url = hand.effective_url();
            let title = hand.effective_title();
            hand.push_snapshot_revision(url.clone(), title);
            (url, hand.summary.snapshot_rev)
        };

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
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
            hand_id,
            applied,
            url,
            snapshot_rev,
        })
    }

    async fn takeover_inner(
        &self,
        hand_id: HandId,
        req: TakeoverRequest,
    ) -> SahasraResult<TakeoverResponse> {
        let auth = self.auth_provider.authenticate(None).await?;
        let enclave_name = {
            let store = self.store.read().await;
            let hand = store
                .hands
                .get(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            hand.summary.enclave.clone()
        };

        let enclave_cfg = EnclaveConfig::default_for(&enclave_name);
        let _ = self
            .policy_hook
            .enforce(
                &auth,
                CallerSource::HumanLocal,
                &enclave_cfg,
                &PolicyAction::Takeover,
            )
            .await?;

        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("human takeover requested")
            .to_owned();

        let (previous_state, takeover_token, url, rss_mb, updated_at) = {
            let mut store = self.store.write().await;
            let next_seq = store.next_takeover_seq.saturating_add(1);
            let token = format!("tk_{next_seq}");
            let result = {
                let hand = store
                    .hands
                    .get_mut(&hand_id)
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
                    hand.summary.url.clone(),
                    hand.summary.rss_mb,
                    hand.summary.updated_at,
                )
            };
            store.next_takeover_seq = next_seq;
            result
        };

        self.emit_event(DaemonEvent::TakeoverRequested {
            hand_id: hand_id.clone(),
            requested_by: auth.principal.clone(),
            reason: reason.clone(),
            url: url.clone(),
            timestamp: updated_at,
        });
        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Paused,
            interaction_mode: InteractionMode::Takeover,
            url: url.clone(),
            rss_mb,
            reason: Some(reason.clone()),
            timestamp: updated_at,
        });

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

    async fn resume_inner(
        &self,
        hand_id: HandId,
        req: ResumeRequest,
    ) -> SahasraResult<ResumeResponse> {
        let auth = self.auth_provider.authenticate(None).await?;
        let (enclave_name, previous_state, interaction_mode, url, snapshot_rev, rss_mb, updated_at) = {
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&hand_id)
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

            (
                hand.summary.enclave.clone(),
                previous_state,
                restored_mode,
                hand.summary.url.clone(),
                hand.summary.snapshot_rev,
                hand.summary.rss_mb,
                hand.summary.updated_at,
            )
        };

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Running,
            interaction_mode,
            url: url.clone(),
            rss_mb,
            reason: req.human_note.clone(),
            timestamp: updated_at,
        });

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
            previous_state,
            state: HandState::Running,
            interaction_mode,
            url,
            snapshot_rev,
            human_note: req.human_note,
            agent_queue_frozen: false,
        })
    }

    async fn start_swarm_run_inner(&self, req: SwarmRunRequest) -> SahasraResult<SwarmRunStatus> {
        validate_swarm_request(&req)?;
        self.entitlement_gate
            .require(CommercialFeature::LocalEnclaveAndSwarm)?;
        let auth = self.auth_provider.authenticate(None).await?;

        let swarm_id = {
            let mut store = self.store.write().await;
            store.next_swarm_seq = store.next_swarm_seq.saturating_add(1);
            format!("sw_{}", store.next_swarm_seq)
        };

        let semaphore = Arc::new(Semaphore::new(req.concurrency));
        let mut join_set: JoinSet<(usize, SwarmTaskResult)> = JoinSet::new();
        let total = req.tasks.len();

        for (idx, task) in req.tasks.into_iter().enumerate() {
            let ctx = SwarmTaskContext {
                semaphore: Arc::clone(&semaphore),
                policy_hook: Arc::clone(&self.policy_hook),
                auth: auth.clone(),
                swarm_id: swarm_id.clone(),
                default_enclave: req.enclave.clone(),
            };
            join_set.spawn(async move {
                let result = execute_swarm_task(ctx, idx, task).await;
                (idx, result)
            });
        }

        let results = collect_swarm_results(join_set, total).await;
        let completed = results
            .iter()
            .filter(|r| r.state == SwarmTaskState::Succeeded)
            .count();
        let failed = results
            .iter()
            .filter(|r| r.state != SwarmTaskState::Succeeded)
            .count();

        let status = SwarmRunStatus {
            swarm_id: swarm_id.clone(),
            total,
            completed,
            failed,
            running: 0,
            results,
        };

        {
            let mut store = self.store.write().await;
            store.swarms.insert(swarm_id.clone(), status.clone());
        }

        self.record_audit(AuditRecord::new(
            &req.enclave,
            None,
            &auth.principal,
            "swarm.run",
            "ok",
            serde_json::json!({
                "swarm_id": swarm_id,
                "total": status.total,
                "completed": status.completed,
                "failed": status.failed,
                "concurrency": req.concurrency,
            }),
        ))
        .await?;

        Ok(status)
    }

    async fn require_running_hand_enclave(&self, hand_id: &HandId) -> SahasraResult<String> {
        let store = self.store.read().await;
        let hand = require_running_hand(&store, hand_id)?;
        Ok(hand.summary.enclave.clone())
    }
}

impl ControlPlaneBackend for LocalDaemonBackend {
    fn health(&self) -> BoxFuture<'_, SahasraResult<HealthResponse>> {
        Box::pin(async move {
            let (active_hands, total_rss_mb) = {
                let store = self.store.read().await;
                (store.active_hands_count(), store.total_rss_mb())
            };

            Ok(HealthResponse {
                status: "ok".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: std::process::id(),
                uptime_secs: self.started_at.elapsed().as_secs(),
                edition: self.entitlement_gate.edition(),
                active_hands,
                total_rss_mb,
                max_ram_mb: self.config.max_ram_mb,
                socket_path: self.socket_path.clone(),
            })
        })
    }

    fn license_status(&self) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>> {
        Box::pin(async move { Ok(self.entitlement_gate.status(self.license_path.clone())) })
    }

    fn list_hands(&self, filter: HandListFilter) -> BoxFuture<'_, SahasraResult<Vec<HandSummary>>> {
        Box::pin(async move {
            let store = self.store.read().await;
            let hands = store
                .hands
                .values()
                .filter(|hand| {
                    filter
                        .state
                        .is_none_or(|expected| hand.summary.state == expected)
                })
                .filter(|hand| {
                    filter
                        .enclave
                        .as_deref()
                        .is_none_or(|expected| hand.summary.enclave == expected)
                })
                .map(|hand| hand.summary.clone())
                .collect();
            Ok(hands)
        })
    }

    fn create_hand(&self, req: CreateHandRequest) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        Box::pin(self.create_hand_inner(req))
    }

    fn get_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let store = self.store.read().await;
            store
                .hands
                .get(&hand_id)
                .map(|hand| hand.summary.clone())
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))
        })
    }

    fn delete_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let auth = self.auth_provider.authenticate(None).await?;

            let (previous_state, closed_summary) = {
                let mut store = self.store.write().await;
                let previous_state = {
                    let hand = store
                        .hands
                        .get(&hand_id)
                        .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
                    let from = hand.summary.state;
                    let _ = from.transition_to(HandState::Closed)?;
                    from
                };

                let Some(mut removed) = store.hands.remove(&hand_id) else {
                    return Err(SahasraError::HandNotFound(hand_id.to_string()));
                };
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
            let mut store = self.store.write().await;
            let hand = store
                .hands
                .get_mut(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;

            Ok(build_snapshot_response(hand, &req))
        })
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

    fn start_swarm_run(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        Box::pin(self.start_swarm_run_inner(req))
    }

    fn list_swarm_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatus>>> {
        Box::pin(async move {
            let store = self.store.read().await;
            Ok(store.swarms.values().cloned().collect())
        })
    }

    fn get_swarm_run(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            let store = self.store.read().await;
            store
                .swarms
                .get(&swarm_id)
                .cloned()
                .ok_or_else(|| SahasraError::HandNotFound(format!("swarm run `{swarm_id}`")))
        })
    }

    fn list_audit_records(
        &self,
        query: AuditQuery,
    ) -> BoxFuture<'_, SahasraResult<Vec<AuditRecord>>> {
        Box::pin(async move {
            let store = self.store.read().await;
            let mut records: Vec<AuditRecord> = store
                .audit_log
                .iter()
                .filter(|rec| {
                    query
                        .enclave
                        .as_deref()
                        .is_none_or(|expected| rec.enclave == expected)
                })
                .filter(|rec| {
                    query.hand_id.as_deref().is_none_or(|expected| {
                        rec.hand_id
                            .as_ref()
                            .is_some_and(|id| id.as_str() == expected)
                    })
                })
                .cloned()
                .collect();

            if let Some(limit) = query.limit
                && records.len() > limit
            {
                let drop_count = records.len() - limit;
                records.drain(..drop_count);
            }

            Ok(records)
        })
    }

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }
}

fn validate_create_hand_request(req: CreateHandRequest) -> SahasraResult<ValidatedCreateHand> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "hand name must not be empty".to_owned(),
        ));
    }
    let enclave_cfg = EnclaveConfig::default_for(&req.enclave);
    enclave_cfg.validate()?;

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

    Ok(ValidatedCreateHand {
        name: name.to_owned(),
        enclave: req.enclave,
        enclave_cfg,
        url,
        engine_mode: req.engine_mode,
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
        },
        SnapshotNode {
            handle: format!("@{hand_id}:e2"),
            role: "textbox".to_owned(),
            name: "Search".to_owned(),
            value: Some(String::new()),
            focusable: true,
        },
        SnapshotNode {
            handle: format!("@{hand_id}:e3"),
            role: "button".to_owned(),
            name: "Submit".to_owned(),
            value: None,
            focusable: true,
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

fn build_snapshot_response(hand: &mut HandRecord, req: &SnapshotRequest) -> SnapshotResponse {
    match req.mode {
        SnapshotMode::Full => build_full_snapshot(hand, req.max_nodes),
        SnapshotMode::Diff => build_diff_snapshot(hand, req.since_rev, req.max_nodes),
    }
}

fn build_full_snapshot(hand: &mut HandRecord, max_nodes: Option<usize>) -> SnapshotResponse {
    let hand_id = hand.summary.hand_id.clone();
    let rev = hand.summary.snapshot_rev;
    let url = hand.effective_url();
    let title = hand.effective_title();

    let mut nodes = hand.nodes.clone();
    if let Some(limit) = max_nodes {
        nodes.truncate(limit);
    }
    let mut text = format!("[hand={hand_id} rev={rev} url={url:?} title={title:?}]");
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

fn build_diff_snapshot(
    hand: &mut HandRecord,
    since_rev: Option<u64>,
    max_nodes: Option<usize>,
) -> SnapshotResponse {
    let hand_id = hand.summary.hand_id.clone();
    let rev = hand.summary.snapshot_rev;
    let url = hand.effective_url();
    let title = hand.effective_title();

    let base_rev = since_rev.or(hand.last_observed_rev);
    if base_rev == Some(rev) {
        hand.last_observed_rev = Some(rev);
        let text = format!("[hand={hand_id} rev={rev} url={url:?} title={title:?} unchanged]");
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

    if let Some(prev) = maybe_prev {
        diff_against_revision(&hand_id, rev, url, title, &hand.nodes, &prev, max_nodes)
    } else {
        let mut nodes = hand.nodes.clone();
        if let Some(limit) = max_nodes {
            nodes.truncate(limit);
        }
        let mut text = format!("[hand={hand_id} rev={rev} url={url:?} title={title:?}]");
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
    max_nodes: Option<usize>,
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
    if let Some(limit) = max_nodes {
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

    let mut text = if changed {
        format!(
            "[hand={hand_id} rev={rev} since={} url={url:?} title={title:?}]",
            prev.rev
        )
    } else {
        format!(
            "[hand={hand_id} rev={rev} since={} url={url:?} title={title:?} unchanged]",
            prev.rev
        )
    };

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

struct SwarmTaskContext {
    semaphore: Arc<Semaphore>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    auth: AuthContext,
    swarm_id: String,
    default_enclave: String,
}

async fn collect_swarm_results(
    mut join_set: JoinSet<(usize, SwarmTaskResult)>,
    total: usize,
) -> Vec<SwarmTaskResult> {
    let mut indexed_results: Vec<(usize, SwarmTaskResult)> = Vec::with_capacity(total);
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(item) => indexed_results.push(item),
            Err(err) => {
                indexed_results.push((
                    usize::MAX,
                    SwarmTaskResult {
                        task_id: "unknown".to_owned(),
                        hand_id: None,
                        state: SwarmTaskState::Failed,
                        url: None,
                        elapsed_ms: 0,
                        snapshot_rev: None,
                        output: None,
                        error: Some(format!("swarm task join error: {err}")),
                    },
                ));
            }
        }
    }
    indexed_results.sort_by_key(|(idx, _)| *idx);
    indexed_results
        .into_iter()
        .map(|(_, result)| result)
        .collect()
}

async fn execute_swarm_task(
    ctx: SwarmTaskContext,
    idx: usize,
    task: SwarmTaskSpec,
) -> SwarmTaskResult {
    let task_id = task.id.clone();
    let hand_id = HandId::new(format!("{}-h{}", ctx.swarm_id, idx + 1));
    let start = Instant::now();

    let Ok(_permit) = ctx.semaphore.acquire_owned().await else {
        return SwarmTaskResult {
            task_id,
            hand_id: Some(hand_id),
            state: SwarmTaskState::Cancelled,
            url: Some(task.url),
            elapsed_ms: elapsed_millis(start),
            snapshot_rev: None,
            output: None,
            error: Some("swarm semaphore closed".to_owned()),
        };
    };

    let task_url = task.url.clone();
    let timeout_secs = task.timeout_secs.filter(|secs| *secs > 0);
    let run_future = run_swarm_task_inner(
        ctx.policy_hook,
        &ctx.auth,
        hand_id.clone(),
        ctx.default_enclave,
        task,
    );

    let outcome = if let Some(secs) = timeout_secs {
        tokio::time::timeout(Duration::from_secs(secs), run_future)
            .await
            .unwrap_or_else(|_| {
                Err(SahasraError::ProtocolError(format!(
                    "swarm task `{task_id}` timed out after {secs}s"
                )))
            })
    } else {
        run_future.await
    };

    match outcome {
        Ok((url, rev, output)) => SwarmTaskResult {
            task_id,
            hand_id: Some(hand_id),
            state: SwarmTaskState::Succeeded,
            url: Some(url),
            elapsed_ms: elapsed_millis(start),
            snapshot_rev: Some(rev),
            output: Some(output),
            error: None,
        },
        Err(err) => SwarmTaskResult {
            task_id,
            hand_id: Some(hand_id),
            state: SwarmTaskState::Failed,
            url: Some(task_url),
            elapsed_ms: elapsed_millis(start),
            snapshot_rev: None,
            output: None,
            error: Some(err.to_string()),
        },
    }
}

async fn run_swarm_task_inner(
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    auth: &AuthContext,
    hand_id: HandId,
    default_enclave: String,
    task: SwarmTaskSpec,
) -> SahasraResult<(String, u64, String)> {
    let enclave = task.enclave.unwrap_or(default_enclave);
    let enclave_cfg = EnclaveConfig::default_for(&enclave);
    let _ = policy_hook
        .enforce(
            auth,
            CallerSource::HumanLocal,
            &enclave_cfg,
            &PolicyAction::CreateHand,
        )
        .await?;
    let _ = policy_hook
        .enforce(
            auth,
            CallerSource::HumanLocal,
            &enclave_cfg,
            &PolicyAction::Navigate {
                url: task.url.clone(),
            },
        )
        .await?;

    let hand_name = task.name.unwrap_or_else(|| task.id.clone());
    let mut record = HandRecord::new(NewHandParams {
        hand_id,
        name: hand_name,
        enclave,
        url: Some(task.url.trim().to_owned()),
        engine_mode: EngineMode::Full,
        interaction_mode: InteractionMode::Headless,
        takeover_token: None,
        pid: std::process::id(),
    });

    for action in &task.actions {
        if let ActKind::WaitMs { ms } = action
            && *ms > 0
        {
            tokio::time::sleep(Duration::from_millis((*ms).min(MAX_WAIT_ACTION_MS))).await;
        }
        let _ = record.apply_single_action(action, &auth.principal)?;
        record.summary.snapshot_rev = record.summary.snapshot_rev.saturating_add(1);
    }

    let final_url = record.effective_url();
    let final_title = record.effective_title();
    let final_rev = record.summary.snapshot_rev;
    Ok((final_url, final_rev, format!("ok: {final_title}")))
}

fn elapsed_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sahasra_core::{Edition, ErrorCode};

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
        Ok(())
    }

    #[tokio::test]
    async fn hand_lifecycle_navigate_and_snapshot_diff() -> TestResult {
        let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/test.sock");
        let health = backend.health().await?;
        assert_eq!(health.status, "ok");
        assert_eq!(health.edition, Edition::Community);
        assert_eq!(health.active_hands, 0);

        let created = backend
            .create_hand(CreateHandRequest {
                name: "smoke".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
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
                    ],
                },
            )
            .await?;
        assert_eq!(act_res.applied, 5);
        assert_eq!(act_res.snapshot_rev, 2);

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
                interaction_mode: InteractionMode::Headless,
            })
            .await?;

        let err = backend
            .create_hand(CreateHandRequest {
                name: "second".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Full,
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
        assert_eq!(status.swarm_id, "sw_1");
        assert_eq!(status.total, 2);
        assert_eq!(status.completed, 2);
        assert_eq!(status.failed, 0);
        assert_eq!(status.running, 0);

        let fetched = backend.get_swarm_run("sw_1").await?;
        assert_eq!(fetched, status);
        assert_eq!(backend.list_swarm_runs().await?.len(), 1);
        Ok(())
    }
}
