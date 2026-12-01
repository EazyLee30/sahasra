//! Core [`HandSupervisor`] orchestrating Hand lifecycles, Enclave policy enforcement,
//! RAM budget admission & LRU auto-hibernation, Zero-restart Takeover, Session Resume,
//! audit logging, and real-time [`DaemonEvent`] broadcasting.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, AuditRecord, AuditSink, AuthContext, BrowserEngine,
    CallerSource, CreateHandRequest, DaemonEvent, DefaultPolicyHook, Edition, EnclaveConfig,
    EngineMode, EntitlementGate, GlobalConfig, HandId, HandKind, HandState, HandSummary,
    HealthResponse, InteractionMode, PolicyAction, PolicyDecision, PolicyEnforcementHook,
    SahasraError, SahasraPaths, SahasraResult, SnapshotRequest, SnapshotResponse,
};
use sahasra_proto::{
    BrowserDriver, CookieRecord, KeyInputEvent, NavigationResult, PointerInputEvent,
    ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};
use sahasra_vault::{SessionCheckpoint, VaultStore};
use serde_json::json;
use tokio::sync::{Mutex, broadcast};
use tracing::{debug, info, warn};

use crate::budget::{
    AdmissionDecision, BudgetSnapshot, BudgetWatermark, EvictionCandidate, RamBudgetGovernor,
};
use crate::chromium::{DriverFactory, ManagedChromiumProcess};
use crate::profile::ProfileManager;

const EVENT_BROADCAST_CAPACITY: usize = 512;
const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 800;

/// Live in-memory state of a managed Hand owned by [`HandSupervisor`].
#[derive(Debug)]
struct ManagedHand {
    summary: HandSummary,
    driver: Option<Arc<dyn BrowserDriver>>,
    process: Option<ManagedChromiumProcess>,
    previous_interaction_mode: InteractionMode,
    takeover_reason: Option<String>,
    last_human_note: Option<String>,
    pinned: bool,
    last_activity: DateTime<Utc>,
    proxy_addr: Option<SocketAddr>,
}

/// Lightweight synchronous metadata mirror enabling lock-free-across-await
/// [`HandSupervisor::budget_snapshot`] and [`HandSupervisor::health`] queries.
#[derive(Debug, Clone)]
struct TrackedHandMeta {
    summary: HandSummary,
    pinned: bool,
    last_activity: DateTime<Utc>,
}

/// Central async runtime coordinator supervising all Hands, Enclaves, RAM budgets,
/// Zero-restart Takeover, Session Resume checkpoints, and control-plane events.
pub struct HandSupervisor {
    config: GlobalConfig,
    paths: SahasraPaths,
    profiles: ProfileManager,
    vault: VaultStore,
    driver_factory: Arc<dyn DriverFactory>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    audit_sink: Arc<dyn AuditSink>,
    budget: RamBudgetGovernor,
    entitlements: EntitlementGate,
    enclaves: DashMap<String, EnclaveConfig>,
    hands: DashMap<HandId, Arc<Mutex<ManagedHand>>>,
    tracked: DashMap<HandId, TrackedHandMeta>,
    admission_lock: Mutex<()>,
    next_hand_seq: AtomicU64,
    events_tx: broadcast::Sender<DaemonEvent>,
    allow_eco_engine: bool,
}

impl fmt::Debug for HandSupervisor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandSupervisor")
            .field("config", &self.config)
            .field("paths", &self.paths)
            .field("budget", &self.budget)
            .field("entitlements", &self.entitlements)
            .field("enclaves_count", &self.enclaves.len())
            .field("hands_count", &self.hands.len())
            .field("allow_eco_engine", &self.allow_eco_engine)
            .finish_non_exhaustive()
    }
}

impl HandSupervisor {
    /// Constructs a new [`HandSupervisor`] with explicit Open-Core extension hooks.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: GlobalConfig,
        paths: SahasraPaths,
        vault: VaultStore,
        driver_factory: Arc<dyn DriverFactory>,
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        audit_sink: Arc<dyn AuditSink>,
        entitlements: EntitlementGate,
    ) -> Self {
        let profiles = ProfileManager::new(paths.clone());
        let budget = RamBudgetGovernor::new(config.max_ram_mb, config.max_concurrent_hands);
        let (events_tx, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);

        Self {
            config,
            paths,
            profiles,
            vault,
            driver_factory,
            policy_hook,
            audit_sink,
            budget,
            entitlements,
            enclaves: DashMap::new(),
            hands: DashMap::new(),
            tracked: DashMap::new(),
            admission_lock: Mutex::new(()),
            next_hand_seq: AtomicU64::new(1),
            events_tx,
            allow_eco_engine: false,
        }
    }

    /// Constructs a [`HandSupervisor`] wired with Community Edition defaults
    /// ([`DefaultPolicyHook`], [`sahasra_vault::SqliteAuditSink`], and [`EntitlementGate::community`]).
    pub fn with_defaults(
        config: GlobalConfig,
        paths: SahasraPaths,
        vault: VaultStore,
        driver_factory: Arc<dyn DriverFactory>,
    ) -> Self {
        let audit_sink: Arc<dyn AuditSink> = Arc::new(vault.audit_sink());
        let policy_hook: Arc<dyn PolicyEnforcementHook> = Arc::new(DefaultPolicyHook);
        Self::new(
            config,
            paths,
            vault,
            driver_factory,
            policy_hook,
            audit_sink,
            EntitlementGate::community(),
        )
    }

    /// Explicitly enables or disables `EngineMode::Eco` (disabled by default in MVP).
    pub const fn with_eco_engine_enabled(mut self, enabled: bool) -> Self {
        self.allow_eco_engine = enabled;
        self
    }

    /// Overrides the [`RamBudgetGovernor`] configuration (e.g., custom soft/hard watermarks).
    pub const fn with_budget_governor(mut self, budget: RamBudgetGovernor) -> Self {
        self.budget = budget;
        self
    }

    /// Loads persisted Enclaves and Hands from [`VaultStore`], advances the monotonic Hand ID
    /// sequence counter past any existing `hN` rows, and ensures the default Enclave exists.
    pub async fn initialize(&self) -> SahasraResult<()> {
        let stored_enclaves = self.vault.list_enclaves().await?;
        for enclave in stored_enclaves {
            self.enclaves.insert(enclave.enclave.name.clone(), enclave);
        }

        if !self.enclaves.contains_key(&self.config.default_enclave) {
            let default_enclave = EnclaveConfig::default_for(&self.config.default_enclave);
            self.register_enclave(default_enclave).await?;
        }

        let stored_hands = self.vault.list_hands(None, None).await?;
        let mut max_seq = 0u64;
        for mut summary in stored_hands {
            if let Some(seq) = parse_hand_seq(&summary.hand_id) {
                max_seq = max_seq.max(seq);
            }

            // Any hand that was recorded as live before a crash/restart no longer has an attached
            // child process in this fresh supervisor instance; normalize it to Failed unless closed/hibernated.
            if summary.state.is_live() {
                summary.state = HandState::Failed;
                summary.pid = None;
                summary.rss_mb = 0;
                summary.updated_at = Utc::now();
                let _ = self.vault.upsert_hand(&summary).await;
            }

            let pinned = self
                .enclaves
                .get(&summary.enclave)
                .is_some_and(|cfg| cfg.engine.pin);
            let hand_id = summary.hand_id.clone();
            let last_activity = summary.updated_at;
            let prev_mode = match summary.interaction_mode {
                InteractionMode::Takeover => InteractionMode::Headless,
                other => other,
            };

            self.tracked.insert(
                hand_id.clone(),
                TrackedHandMeta {
                    summary: summary.clone(),
                    pinned,
                    last_activity,
                },
            );
            self.hands.insert(
                hand_id,
                Arc::new(Mutex::new(ManagedHand {
                    summary,
                    driver: None,
                    process: None,
                    previous_interaction_mode: prev_mode,
                    takeover_reason: None,
                    last_human_note: None,
                    pinned,
                    last_activity,
                    proxy_addr: None,
                })),
            );
        }

        if max_seq > 0 {
            let target = max_seq.saturating_add(1);
            self.next_hand_seq.fetch_max(target, Ordering::SeqCst);
        }

        Ok(())
    }

    /// Returns a reference to the active [`GlobalConfig`].
    pub const fn config(&self) -> &GlobalConfig {
        &self.config
    }

    /// Returns a reference to the configured [`SahasraPaths`].
    pub const fn paths(&self) -> &SahasraPaths {
        &self.paths
    }

    /// Returns a reference to the backing [`VaultStore`].
    pub const fn vault(&self) -> &VaultStore {
        &self.vault
    }

    /// Returns a reference to the Enclave [`ProfileManager`].
    pub const fn profiles(&self) -> &ProfileManager {
        &self.profiles
    }

    /// Returns a reference to the active [`EntitlementGate`].
    pub const fn entitlements(&self) -> &EntitlementGate {
        &self.entitlements
    }

    /// Subscribes to the live [`DaemonEvent`] broadcast stream.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events_tx.subscribe()
    }

    /// Validates, persists, and prepares directories for an [`EnclaveConfig`].
    pub async fn register_enclave(&self, cfg: EnclaveConfig) -> SahasraResult<()> {
        cfg.validate()?;
        self.vault.upsert_enclave(&cfg).await?;
        self.profiles.ensure_enclave_dirs(&cfg.enclave.name).await?;
        self.enclaves.insert(cfg.enclave.name.clone(), cfg);
        Ok(())
    }

    /// Lists all Enclaves visible to `source` (automatically hiding `human_only` Enclaves
    /// from [`CallerSource::McpAgent`] and [`CallerSource::ExternalApi`]).
    pub async fn list_enclaves(&self, source: CallerSource) -> SahasraResult<Vec<EnclaveConfig>> {
        let persisted = self.vault.list_enclaves().await?;
        for enclave in &persisted {
            self.enclaves
                .entry(enclave.enclave.name.clone())
                .or_insert_with(|| enclave.clone());
        }

        Ok(persisted
            .into_iter()
            .filter(|cfg| self.policy_hook.is_enclave_visible(source, cfg))
            .collect())
    }

    /// Fetches an Enclave configuration by name while enforcing [`CallerSource`] visibility.
    pub async fn get_enclave(
        &self,
        source: CallerSource,
        name: &str,
    ) -> SahasraResult<EnclaveConfig> {
        let cfg = self.resolve_enclave(name).await?;
        self.ensure_enclave_visible(source, &cfg)?;
        Ok(cfg)
    }

    /// Creates, admits, launches, and optionally navigates a new managed Hand.
    #[allow(clippy::too_many_lines)]
    pub async fn create_hand(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        req: CreateHandRequest,
    ) -> SahasraResult<HandSummary> {
        let enclave_cfg = self.resolve_enclave(&req.enclave).await?;

        if let Err(err) = self.ensure_enclave_visible(source, &enclave_cfg) {
            self.emit_audit(
                &enclave_cfg.enclave.name,
                None,
                &auth.principal,
                "hand.create",
                "denied",
                json!({ "source": source, "reason": err.to_string() }),
            )
            .await;
            return Err(err);
        }

        match self
            .policy_hook
            .enforce(auth, source, &enclave_cfg, &PolicyAction::CreateHand)
            .await?
        {
            PolicyDecision::Allow => {}
            PolicyDecision::RequireApproval { reason } => {
                let msg = format!("POLICY_TAKEOVER_REQUIRED: {reason}");
                self.emit_audit(
                    &enclave_cfg.enclave.name,
                    None,
                    &auth.principal,
                    "hand.create",
                    "takeover_required",
                    json!({ "reason": reason }),
                )
                .await;
                return Err(SahasraError::PolicyDenied(msg));
            }
            PolicyDecision::Deny { reason } => {
                return Err(SahasraError::PolicyDenied(reason));
            }
        }

        if (req.engine_mode == EngineMode::Eco || enclave_cfg.engine.engine_mode == EngineMode::Eco)
            && !self.allow_eco_engine
        {
            return Err(SahasraError::InvalidConfig(
                "ENGINE_NOT_ENABLED_IN_MVP: `eco` engine mode is deferred to Phase 5; use `engine_mode = full` (Chromium CDP) or explicitly enable eco mode".to_owned(),
            ));
        }

        let estimated_new_mb = self.driver_factory.estimated_hand_rss_mb();

        // Serialize admission checks and slot reservation so concurrent creates cannot overshoot budget.
        let (hand_id, hand_arc, mut summary) = {
            let _admission_guard = self.admission_lock.lock().await;
            self.ensure_admission_capacity(auth, estimated_new_mb)
                .await?;

            let seq = self.next_hand_seq.fetch_add(1, Ordering::SeqCst);
            let hand_id = HandId::new(format!("h{seq}"));
            let name = if req.name.trim().is_empty() {
                format!("hand-{seq:02}")
            } else {
                req.name.trim().to_owned()
            };

            let now = Utc::now();
            let engine = if req.engine_mode == enclave_cfg.engine.engine_mode {
                enclave_cfg.engine.driver
            } else {
                match req.engine_mode {
                    EngineMode::Full => BrowserEngine::Chromium,
                    EngineMode::Eco => BrowserEngine::Obscura,
                }
            };

            let initial_interaction = match req.interaction_mode {
                InteractionMode::Takeover => InteractionMode::Headless,
                other => other,
            };

            let created_summary = HandSummary {
                hand_id: hand_id.clone(),
                name,
                enclave: enclave_cfg.enclave.name.clone(),
                kind: HandKind::Browser,
                engine_mode: req.engine_mode,
                engine,
                interaction_mode: initial_interaction,
                state: HandState::Starting,
                url: None,
                title: None,
                rss_mb: estimated_new_mb,
                pid: None,
                snapshot_rev: 0,
                created_at: now,
                updated_at: now,
            };

            let pinned = enclave_cfg.engine.pin;
            let managed = Arc::new(Mutex::new(ManagedHand {
                summary: created_summary.clone(),
                driver: None,
                process: None,
                previous_interaction_mode: initial_interaction,
                takeover_reason: None,
                last_human_note: None,
                pinned,
                last_activity: now,
                proxy_addr: None,
            }));

            self.tracked.insert(
                hand_id.clone(),
                TrackedHandMeta {
                    summary: created_summary.clone(),
                    pinned,
                    last_activity: now,
                },
            );
            self.hands.insert(hand_id.clone(), Arc::clone(&managed));

            (hand_id, managed, created_summary)
        };

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            &hand_id,
            HandState::Created,
            HandState::Starting,
            summary.interaction_mode,
            None,
            summary.rss_mb,
            None,
        );

        let profile_dir = match self.prepare_enclave_profile(&enclave_cfg).await {
            Ok(dir) => dir,
            Err(err) => {
                self.mark_hand_failed(&hand_id, &hand_arc, auth, &err.to_string())
                    .await;
                return Err(err);
            }
        };

        let launched = match self
            .driver_factory
            .launch(&hand_id, &enclave_cfg, &profile_dir, None)
            .await
        {
            Ok(launched) => launched,
            Err(err) => {
                self.mark_hand_failed(&hand_id, &hand_arc, auth, &err.to_string())
                    .await;
                return Err(err);
            }
        };

        let measured_rss_mb = launched
            .pid
            .and_then(RamBudgetGovernor::sample_process_rss_mb)
            .unwrap_or(estimated_new_mb);

        let mut initial_url = None;
        let mut initial_title = None;
        let mut pending_takeover_reason: Option<String> = None;

        if let Some(target_url) = req.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            match self
                .policy_hook
                .evaluate(
                    auth,
                    source,
                    &enclave_cfg,
                    &PolicyAction::Navigate {
                        url: target_url.to_owned(),
                    },
                )
                .await?
            {
                PolicyDecision::Allow => match launched.driver.navigate(target_url).await {
                    Ok(nav) => {
                        initial_url = Some(nav.url);
                        initial_title = Some(nav.title);
                    }
                    Err(err) => {
                        let _ = launched.driver.close().await;
                        if let Some(proc) = launched.process {
                            let _ = proc.terminate().await;
                        }
                        self.mark_hand_failed(&hand_id, &hand_arc, auth, &err.to_string())
                            .await;
                        return Err(err);
                    }
                },
                PolicyDecision::RequireApproval { reason } => {
                    pending_takeover_reason = Some(reason);
                }
                PolicyDecision::Deny { reason } => {
                    let _ = launched.driver.close().await;
                    if let Some(proc) = launched.process {
                        let _ = proc.terminate().await;
                    }
                    self.mark_hand_failed(&hand_id, &hand_arc, auth, &reason)
                        .await;
                    return Err(SahasraError::PolicyDenied(reason));
                }
            }
        }

        let now = Utc::now();
        {
            let mut guard = hand_arc.lock().await;
            guard.driver = Some(launched.driver);
            guard.process = launched.process;
            guard.summary.pid = launched.pid;
            guard.summary.rss_mb = measured_rss_mb;
            guard.summary.url = initial_url;
            guard.summary.title = initial_title;
            guard.summary.updated_at = now;
            guard.last_activity = now;

            if let Some(reason) = &pending_takeover_reason {
                guard.summary.state = HandState::Paused;
                guard.summary.interaction_mode = InteractionMode::Takeover;
                guard.takeover_reason = Some(reason.clone());
            } else {
                guard.summary.state = HandState::Starting.transition_to(HandState::Running)?;
            }

            summary = guard.summary.clone();
            self.sync_tracked(&guard);
        }

        self.vault.upsert_hand(&summary).await?;

        if let Some(reason) = pending_takeover_reason {
            self.broadcast_state_change(
                &hand_id,
                HandState::Starting,
                HandState::Paused,
                InteractionMode::Takeover,
                summary.url.clone(),
                summary.rss_mb,
                Some(reason.clone()),
            );
            self.broadcast_event(DaemonEvent::TakeoverRequested {
                hand_id: hand_id.clone(),
                requested_by: auth.principal.clone(),
                reason: reason.clone(),
                url: req.url.clone(),
                timestamp: Utc::now(),
            });
            self.emit_audit(
                &summary.enclave,
                Some(hand_id),
                &auth.principal,
                "hand.create",
                "takeover_required",
                json!({ "reason": reason, "url": req.url }),
            )
            .await;
            return Err(SahasraError::PolicyDenied(format!(
                "POLICY_TAKEOVER_REQUIRED: {reason}"
            )));
        }

        self.broadcast_state_change(
            &hand_id,
            HandState::Starting,
            HandState::Running,
            summary.interaction_mode,
            summary.url.clone(),
            summary.rss_mb,
            None,
        );

        self.maybe_broadcast_budget_warning();

        self.emit_audit(
            &summary.enclave,
            Some(hand_id),
            &auth.principal,
            "hand.create",
            "ok",
            json!({
                "name": summary.name,
                "url": summary.url,
                "rss_mb": summary.rss_mb,
                "engine": summary.engine.as_str(),
            }),
        )
        .await;

        info!(
            hand_id = %summary.hand_id,
            enclave = %summary.enclave,
            rss_mb = summary.rss_mb,
            "created and started browser hand"
        );

        Ok(summary)
    }

    /// Lists all Hands visible to `source`, optionally filtered by `state_filter` and `enclave`.
    ///
    /// Hands belonging to `human_only` Enclaves are automatically omitted for
    /// [`CallerSource::McpAgent`] and [`CallerSource::ExternalApi`].
    pub async fn list_hands(
        &self,
        source: CallerSource,
        state_filter: Option<HandState>,
        enclave: Option<&str>,
    ) -> SahasraResult<Vec<HandSummary>> {
        let mut results = Vec::new();
        let tracked_items: Vec<HandSummary> = self
            .tracked
            .iter()
            .map(|entry| entry.value().summary.clone())
            .collect();

        for mut summary in tracked_items {
            if let Some(required_state) = state_filter
                && summary.state != required_state
            {
                continue;
            }
            if let Some(required_enclave) = enclave
                && summary.enclave != required_enclave
            {
                continue;
            }
            if !self
                .is_enclave_visible_by_name(source, &summary.enclave)
                .await
            {
                continue;
            }

            if summary.state.is_live()
                && let Some(pid) = summary.pid
                && let Some(sampled) = RamBudgetGovernor::sample_process_rss_mb(pid)
            {
                summary.rss_mb = sampled;
            }

            results.push(summary);
        }

        results.sort_by(|a, b| (a.created_at, &a.hand_id).cmp(&(b.created_at, &b.hand_id)));
        Ok(results)
    }

    /// Fetches a single [`HandSummary`] while enforcing Enclave visibility for `source`.
    pub async fn get_hand(
        &self,
        source: CallerSource,
        hand_id: &HandId,
    ) -> SahasraResult<HandSummary> {
        let mut summary = if let Some(entry) = self.tracked.get(hand_id) {
            entry.value().summary.clone()
        } else if let Some(stored) = self.vault.get_hand(hand_id).await? {
            stored
        } else {
            return Err(SahasraError::HandNotFound(hand_id.to_string()));
        };

        let enclave_cfg = self.resolve_enclave(&summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;

        if summary.state.is_live()
            && let Some(pid) = summary.pid
            && let Some(sampled) = RamBudgetGovernor::sample_process_rss_mb(pid)
        {
            summary.rss_mb = sampled;
        }

        Ok(summary)
    }

    /// Navigates a live Hand directly to `url`, enforcing Enclave visibility, Takeover freeze,
    /// and `supervised` URL gates.
    pub async fn navigate(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        hand_id: &HandId,
        url: &str,
    ) -> SahasraResult<NavigationResult> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;
        let enclave_cfg = self.resolve_enclave(&guard.summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;
        self.ensure_not_frozen_for_caller(auth, source, &guard)
            .await?;

        let driver = require_live_driver(&guard)?;

        self.evaluate_step_policy(
            auth,
            source,
            &enclave_cfg,
            &mut guard,
            &PolicyAction::Navigate {
                url: url.to_owned(),
            },
        )
        .await?;

        let nav = driver.navigate(url).await?;
        let now = Utc::now();
        guard.summary.url = Some(nav.url.clone());
        guard.summary.title = Some(nav.title.clone());
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let persisted = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&persisted).await?;
        self.emit_audit(
            &persisted.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.navigate",
            "ok",
            json!({ "url": nav.url }),
        )
        .await;

        Ok(nav)
    }

    /// Captures a compact AXTree full snapshot or incremental Delta Diff from a live Hand.
    pub async fn snapshot(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;
        let enclave_cfg = self.resolve_enclave(&guard.summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;

        let driver = require_live_driver(&guard)?;
        let response = driver.snapshot(hand_id, req).await?;

        let now = Utc::now();
        guard.summary.snapshot_rev = response.rev;
        guard.summary.url = Some(response.url.clone());
        guard.summary.title = Some(response.title.clone());
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let persisted = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&persisted).await?;
        self.emit_audit(
            &persisted.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.snapshot",
            "ok",
            json!({
                "mode": req.mode,
                "rev": response.rev,
                "changed": response.changed,
                "nodes": response.nodes.len(),
            }),
        )
        .await;

        Ok(response)
    }

    /// Executes an ordered sequence of browser actions on a live Hand with:
    /// - strict Enclave visibility (`human_only` denied to MCP / external APIs),
    /// - Zero-restart Takeover write freeze (`HAND_IN_TAKEOVER` for non-human callers),
    /// - per-step [`PolicyEnforcementHook`] evaluation (`POLICY_TAKEOVER_REQUIRED` auto-pauses
    ///   the Hand into `Paused` + `InteractionMode::Takeover` and emits `TakeoverRequested`),
    /// - live [`DaemonEvent::CursorMoved`] virtual cursor broadcasts.
    pub async fn act(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        hand_id: &HandId,
        req: &ActRequest,
    ) -> SahasraResult<ActResponse> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;
        let enclave_cfg = self.resolve_enclave(&guard.summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;
        self.ensure_not_frozen_for_caller(auth, source, &guard)
            .await?;

        let driver = require_live_driver(&guard)?;

        let mut total_applied = 0usize;
        let mut latest_url = guard.summary.url.clone().unwrap_or_default();
        let mut latest_rev = guard.summary.snapshot_rev;
        let color_token = actor_color_token(&auth.principal, source).to_owned();

        for (step_idx, action) in req.actions.iter().enumerate() {
            let policy_checks = policy_actions_for_step(action, guard.summary.url.as_deref());
            for policy_action in &policy_checks {
                self.evaluate_step_policy(auth, source, &enclave_cfg, &mut guard, policy_action)
                    .await?;
            }

            let (target_handle, label) = cursor_metadata_for_step(action);
            #[allow(clippy::cast_precision_loss)]
            let cursor_x = 320.0 + ((step_idx % 8) as f64) * 64.0;
            #[allow(clippy::cast_precision_loss)]
            let cursor_y = 220.0 + ((step_idx / 8) as f64) * 48.0;

            self.broadcast_event(DaemonEvent::CursorMoved {
                hand_id: hand_id.clone(),
                actor: auth.principal.clone(),
                color_token: color_token.clone(),
                x: cursor_x,
                y: cursor_y,
                viewport_width: DEFAULT_VIEWPORT_WIDTH,
                viewport_height: DEFAULT_VIEWPORT_HEIGHT,
                target_handle,
                label: Some(label.to_owned()),
                timestamp: Utc::now(),
            });

            let single_req = ActRequest {
                actions: vec![action.clone()],
            };
            let step_resp = driver.act(hand_id, &single_req).await?;
            total_applied = total_applied.saturating_add(step_resp.applied);
            latest_url = step_resp.url;
            latest_rev = step_resp.snapshot_rev;

            let now = Utc::now();
            guard.summary.url = Some(latest_url.clone());
            guard.summary.snapshot_rev = latest_rev;
            if matches!(action, ActKind::Navigate { .. })
                && let Ok(title) = driver.title().await
            {
                guard.summary.title = Some(title);
            }
            guard.summary.updated_at = now;
            guard.last_activity = now;
            self.sync_tracked(&guard);
        }

        if latest_url.is_empty()
            && let Ok(url) = driver.current_url().await
        {
            latest_url = url;
        }

        let persisted = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&persisted).await?;
        self.emit_audit(
            &persisted.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.act",
            "ok",
            json!({
                "applied": total_applied,
                "url": latest_url,
                "snapshot_rev": latest_rev,
            }),
        )
        .await;

        Ok(ActResponse {
            hand_id: hand_id.clone(),
            applied: total_applied,
            url: latest_url,
            snapshot_rev: latest_rev,
        })
    }

    /// Triggers **Zero-restart Takeover**: transitions `Running -> Paused` with
    /// `InteractionMode::Takeover` while keeping the backing browser process & CDP driver intact.
    pub async fn takeover(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        reason: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;

        if let Some(driver) = &guard.driver
            && !driver.capabilities().supports_zero_restart_takeover
        {
            return Err(SahasraError::PolicyDenied(format!(
                "engine `{}` does not support zero-restart takeover",
                guard.summary.engine
            )));
        }

        let prev_state = guard.summary.state;
        let next_state = prev_state.transition_to(HandState::Paused)?;

        if guard.summary.interaction_mode != InteractionMode::Takeover {
            guard.previous_interaction_mode = guard.summary.interaction_mode;
        }
        guard.summary.state = next_state;
        guard.summary.interaction_mode = InteractionMode::Takeover;
        guard.takeover_reason.clone_from(&reason);
        let now = Utc::now();
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Paused,
            InteractionMode::Takeover,
            summary.url.clone(),
            summary.rss_mb,
            reason.clone(),
        );
        self.broadcast_event(DaemonEvent::TakeoverRequested {
            hand_id: hand_id.clone(),
            requested_by: auth.principal.clone(),
            reason: reason
                .clone()
                .unwrap_or_else(|| "manual takeover".to_owned()),
            url: summary.url.clone(),
            timestamp: Utc::now(),
        });

        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.takeover",
            "ok",
            json!({
                "reason": reason,
                "zero_restart": true,
                "pid": summary.pid,
            }),
        )
        .await;

        Ok(summary)
    }

    /// Freezes a running Hand into `Paused` without switching its interaction mode to `Takeover`.
    pub async fn pause(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        reason: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;

        let prev_state = guard.summary.state;
        let next_state = prev_state.transition_to(HandState::Paused)?;
        guard.summary.state = next_state;
        guard.takeover_reason.clone_from(&reason);
        let now = Utc::now();
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Paused,
            summary.interaction_mode,
            summary.url.clone(),
            summary.rss_mb,
            reason.clone(),
        );
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.pause",
            "ok",
            json!({ "reason": reason }),
        )
        .await;

        Ok(summary)
    }

    /// Resumes a `Paused` Hand (Zero-restart hand-back) OR executes **Session Resume** on a
    /// `Hibernated` Hand (relaunching its driver and restoring URL, cookies, and `localStorage`
    /// from its persisted [`SessionCheckpoint`]).
    pub async fn resume(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        refresh_snapshot: bool,
        note: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;

        // Inspect current state without violating the `admission_lock -> ManagedHand` lock hierarchy.
        let initial_state = hand_arc.lock().await.summary.state;
        match initial_state {
            HandState::Paused => {
                self.resume_from_paused(auth, hand_id, &hand_arc, refresh_snapshot, note)
                    .await
            }
            HandState::Hibernated => {
                self.resume_from_hibernated(auth, hand_id, &hand_arc, refresh_snapshot, note)
                    .await
            }
            other => Err(SahasraError::InvalidStateTransition {
                from: other,
                to: HandState::Running,
            }),
        }
    }

    /// Persists a [`SessionCheckpoint`] (`URL + Cookies + localStorage`) to [`VaultStore`],
    /// closes the browser driver and terminates its OS process, zeroes RSS, and transitions
    /// the Hand to [`HandState::Hibernated`].
    pub async fn hibernate(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
    ) -> SahasraResult<HandSummary> {
        self.hibernate_with_reason(auth, hand_id, None).await
    }

    /// Switches a live Hand's [`InteractionMode`] (`Headless` <-> `Observe`, or into `Takeover`).
    pub async fn set_interaction_mode(
        &self,
        hand_id: &HandId,
        mode: InteractionMode,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;

        let prev_state = guard.summary.state;
        if !matches!(prev_state, HandState::Running | HandState::Paused) {
            return Err(SahasraError::InvalidStateTransition {
                from: prev_state,
                to: HandState::Running,
            });
        }

        match mode {
            InteractionMode::Takeover => {
                if let Some(driver) = &guard.driver
                    && !driver.capabilities().supports_zero_restart_takeover
                {
                    return Err(SahasraError::PolicyDenied(format!(
                        "engine `{}` does not support zero-restart takeover",
                        guard.summary.engine
                    )));
                }
                if guard.summary.interaction_mode != InteractionMode::Takeover {
                    guard.previous_interaction_mode = guard.summary.interaction_mode;
                }
                if prev_state == HandState::Running {
                    guard.summary.state = prev_state.transition_to(HandState::Paused)?;
                }
                guard.summary.interaction_mode = InteractionMode::Takeover;
            }
            InteractionMode::Headless | InteractionMode::Observe => {
                if prev_state == HandState::Paused {
                    return Err(SahasraError::InvalidStateTransition {
                        from: HandState::Paused,
                        to: HandState::Running,
                    });
                }
                guard.summary.interaction_mode = mode;
                guard.previous_interaction_mode = mode;
            }
        }

        let now = Utc::now();
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            summary.state,
            summary.interaction_mode,
            summary.url.clone(),
            summary.rss_mb,
            None,
        );

        Ok(summary)
    }

    /// Pins or unpins a Hand at runtime (pinned Hands are immune to automatic RAM eviction).
    pub async fn set_hand_pinned(&self, hand_id: &HandId, pinned: bool) -> SahasraResult<()> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;
        guard.pinned = pinned;
        self.sync_tracked(&guard);
        Ok(())
    }

    /// Starts a CDP screencast stream for a live Hand (used by Control Deck `/v1/hands/{id}/stream`).
    pub async fn start_screencast(
        &self,
        source: CallerSource,
        hand_id: &HandId,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let guard = hand_arc.lock().await;
        let enclave_cfg = self.resolve_enclave(&guard.summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;
        let driver = require_live_driver(&guard)?;
        drop(guard);
        driver.start_screencast(cfg).await
    }

    /// Stops any active screencast stream on a live Hand.
    pub async fn stop_screencast(
        &self,
        source: CallerSource,
        hand_id: &HandId,
    ) -> SahasraResult<()> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let guard = hand_arc.lock().await;
        let enclave_cfg = self.resolve_enclave(&guard.summary.enclave).await?;
        self.ensure_enclave_visible(source, &enclave_cfg)?;
        let driver = require_live_driver(&guard)?;
        drop(guard);
        driver.stop_screencast().await
    }

    /// Forwards human pointer input to a Hand currently paused in Zero-restart Takeover.
    pub async fn dispatch_pointer_input(
        &self,
        source: CallerSource,
        hand_id: &HandId,
        event: PointerInputEvent,
    ) -> SahasraResult<()> {
        if source != CallerSource::HumanLocal {
            return Err(SahasraError::PolicyDenied(
                "pointer input passthrough is restricted to local human takeover".to_owned(),
            ));
        }
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let guard = hand_arc.lock().await;
        if guard.summary.state != HandState::Paused
            || guard.summary.interaction_mode != InteractionMode::Takeover
        {
            return Err(SahasraError::InvalidStateTransition {
                from: guard.summary.state,
                to: HandState::Paused,
            });
        }
        let driver = require_live_driver(&guard)?;
        drop(guard);
        driver.dispatch_pointer_input(event).await
    }

    /// Forwards human keyboard input to a Hand currently paused in Zero-restart Takeover.
    pub async fn dispatch_key_input(
        &self,
        source: CallerSource,
        hand_id: &HandId,
        event: KeyInputEvent,
    ) -> SahasraResult<()> {
        if source != CallerSource::HumanLocal {
            return Err(SahasraError::PolicyDenied(
                "keyboard input passthrough is restricted to local human takeover".to_owned(),
            ));
        }
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let guard = hand_arc.lock().await;
        if guard.summary.state != HandState::Paused
            || guard.summary.interaction_mode != InteractionMode::Takeover
        {
            return Err(SahasraError::InvalidStateTransition {
                from: guard.summary.state,
                to: HandState::Paused,
            });
        }
        let driver = require_live_driver(&guard)?;
        drop(guard);
        driver.dispatch_key_input(event).await
    }

    /// Cleanly terminates a Hand's driver and child process, deletes any saved checkpoint,
    /// and transitions it to the terminal [`HandState::Closed`] state.
    pub async fn close_hand(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;

        let prev_state = guard.summary.state;
        let next_state = prev_state.transition_to(HandState::Closed)?;

        let driver = guard.driver.take();
        let process = guard.process.take();

        if let Some(driver) = driver
            && let Err(err) = driver.close().await
        {
            debug!(hand_id = %hand_id, error = %err, "driver close returned non-fatal error during close_hand");
        }
        if let Some(process) = process {
            process.terminate().await?;
        }

        let _ = self.vault.delete_checkpoint(hand_id).await;

        let now = Utc::now();
        guard.summary.state = next_state;
        guard.summary.rss_mb = 0;
        guard.summary.pid = None;
        guard.summary.updated_at = now;
        guard.takeover_reason = None;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Closed,
            summary.interaction_mode,
            summary.url.clone(),
            0,
            None,
        );
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.close",
            "ok",
            json!({ "previous_state": prev_state.as_str() }),
        )
        .await;

        Ok(summary)
    }

    /// Returns a synchronous point-in-time [`BudgetSnapshot`] across all live Hands.
    pub fn budget_snapshot(&self) -> BudgetSnapshot {
        let candidates = self.collect_eviction_candidates();
        self.budget.snapshot(&candidates)
    }

    /// Builds a synchronous [`HealthResponse`] for `GET /v1/health`.
    pub fn health(&self, edition: Edition, uptime_secs: u64) -> HealthResponse {
        let budget = self.budget_snapshot();
        HealthResponse {
            status: "ok".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            uptime_secs,
            edition,
            active_hands: budget.active_hands,
            total_rss_mb: budget.used_mb,
            max_ram_mb: budget.limit_mb,
            socket_path: self.paths.socket_path.to_string_lossy().into_owned(),
        }
    }

    /// Cleanly closes every live Hand (`Starting`, `Running`, `Paused`) so `sahasrad` exits
    /// with zero orphan Chromium processes. Returns the number of closed live Hands.
    pub async fn shutdown_all(&self) -> SahasraResult<usize> {
        let system_auth = AuthContext::local_community("sahasrad-shutdown");
        let hand_ids: Vec<HandId> = self.hands.iter().map(|entry| entry.key().clone()).collect();

        let mut closed_count = 0usize;
        let mut first_err: Option<SahasraError> = None;

        for hand_id in hand_ids {
            let Some(hand_arc) = self.hands.get(&hand_id).map(|e| Arc::clone(e.value())) else {
                continue;
            };
            let mut guard = hand_arc.lock().await;
            let has_live_resources =
                guard.summary.state.is_live() || guard.driver.is_some() || guard.process.is_some();
            if !has_live_resources {
                continue;
            }

            let prev_state = guard.summary.state;
            if let Some(driver) = guard.driver.take() {
                let _ = driver.close().await;
            }
            if let Some(process) = guard.process.take()
                && let Err(err) = process.terminate().await
                && first_err.is_none()
            {
                first_err = Some(err);
            }

            let now = Utc::now();
            guard.summary.state = HandState::Closed;
            guard.summary.rss_mb = 0;
            guard.summary.pid = None;
            guard.summary.updated_at = now;
            guard.takeover_reason = None;
            self.sync_tracked(&guard);
            let summary = guard.summary.clone();
            drop(guard);

            if let Err(err) = self.vault.upsert_hand(&summary).await
                && first_err.is_none()
            {
                first_err = Some(err);
            }

            self.broadcast_state_change(
                &hand_id,
                prev_state,
                HandState::Closed,
                summary.interaction_mode,
                summary.url.clone(),
                0,
                Some("daemon shutdown".to_owned()),
            );
            self.emit_audit(
                &summary.enclave,
                Some(hand_id),
                &system_auth.principal,
                "hand.shutdown",
                "ok",
                json!({ "previous_state": prev_state.as_str() }),
            )
            .await;

            closed_count += 1;
        }

        if let Some(err) = first_err {
            return Err(err);
        }

        Ok(closed_count)
    }

    // -------------------------------------------------------------------------
    // Internal lifecycle & policy helpers
    // -------------------------------------------------------------------------

    async fn resume_from_paused(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        hand_arc: &Arc<Mutex<ManagedHand>>,
        refresh_snapshot: bool,
        note: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let mut guard = hand_arc.lock().await;
        let prev_state = guard.summary.state;
        let next_state = prev_state.transition_to(HandState::Running)?;
        let restored_mode = match guard.previous_interaction_mode {
            InteractionMode::Takeover => InteractionMode::Headless,
            other => other,
        };

        if refresh_snapshot && let Some(driver) = guard.driver.clone() {
            let snap = driver
                .snapshot(hand_id, &SnapshotRequest::default())
                .await?;
            guard.summary.snapshot_rev = snap.rev;
            guard.summary.url = Some(snap.url);
            guard.summary.title = Some(snap.title);
        }

        let now = Utc::now();
        guard.summary.state = next_state;
        guard.summary.interaction_mode = restored_mode;
        guard.takeover_reason = None;
        guard.last_human_note.clone_from(&note);
        guard.summary.updated_at = now;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Running,
            restored_mode,
            summary.url.clone(),
            summary.rss_mb,
            note.clone(),
        );
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.resume",
            "ok",
            json!({
                "zero_restart": true,
                "refresh_snapshot": refresh_snapshot,
                "note": note,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await;

        Ok(summary)
    }

    #[allow(clippy::too_many_lines)]
    async fn resume_from_hibernated(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        hand_arc: &Arc<Mutex<ManagedHand>>,
        refresh_snapshot: bool,
        note: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let estimated_rss_mb = self.driver_factory.estimated_hand_rss_mb();

        // Enforce strict lock order: `admission_lock` before `ManagedHand` mutex.
        let (enclave_name, interaction_mode, fallback_url, proxy_addr) = {
            let _admission_guard = self.admission_lock.lock().await;
            self.ensure_admission_capacity(auth, estimated_rss_mb)
                .await?;

            let mut guard = hand_arc.lock().await;
            let next_state = guard.summary.state.transition_to(HandState::Starting)?;
            let now = Utc::now();
            guard.summary.state = next_state;
            guard.summary.rss_mb = estimated_rss_mb;
            guard.summary.updated_at = now;
            guard.last_activity = now;
            self.sync_tracked(&guard);
            let persisted = guard.summary.clone();

            let meta = (
                guard.summary.enclave.clone(),
                guard.summary.interaction_mode,
                guard.summary.url.clone(),
                guard.proxy_addr,
            );
            drop(guard);

            self.vault.upsert_hand(&persisted).await?;
            self.broadcast_state_change(
                hand_id,
                HandState::Hibernated,
                HandState::Starting,
                persisted.interaction_mode,
                persisted.url.clone(),
                estimated_rss_mb,
                Some("session resume".to_owned()),
            );
            meta
        };

        let enclave_cfg = self.resolve_enclave(&enclave_name).await?;
        let checkpoint = self.vault.load_checkpoint(hand_id).await?;
        let profile_dir = self.profiles.ensure_enclave_dirs(&enclave_name).await?;

        let launched = match self
            .driver_factory
            .launch(hand_id, &enclave_cfg, &profile_dir, proxy_addr)
            .await
        {
            Ok(launched) => launched,
            Err(err) => {
                self.mark_hand_failed(hand_id, hand_arc, auth, &err.to_string())
                    .await;
                return Err(err);
            }
        };

        if let Some(cp) = &checkpoint {
            let storage = checkpoint_to_storage_snapshot(cp)?;
            if let Err(err) = launched.driver.import_storage(&storage).await {
                let _ = launched.driver.close().await;
                if let Some(proc) = launched.process {
                    let _ = proc.terminate().await;
                }
                self.mark_hand_failed(hand_id, hand_arc, auth, &err.to_string())
                    .await;
                return Err(err);
            }
        } else if let Some(url) = fallback_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Err(err) = launched.driver.navigate(url).await
        {
            let _ = launched.driver.close().await;
            if let Some(proc) = launched.process {
                let _ = proc.terminate().await;
            }
            self.mark_hand_failed(hand_id, hand_arc, auth, &err.to_string())
                .await;
            return Err(err);
        }

        let current_url = launched
            .driver
            .current_url()
            .await
            .ok()
            .or_else(|| checkpoint.as_ref().map(|cp| cp.url.clone()))
            .or(fallback_url);
        let current_title = launched.driver.title().await.ok();

        let refreshed_rev = if refresh_snapshot {
            Some(
                launched
                    .driver
                    .snapshot(hand_id, &SnapshotRequest::default())
                    .await?,
            )
        } else {
            None
        };

        let measured_rss_mb = launched
            .pid
            .and_then(RamBudgetGovernor::sample_process_rss_mb)
            .unwrap_or(estimated_rss_mb);

        let restored_mode = match interaction_mode {
            InteractionMode::Takeover => InteractionMode::Headless,
            other => other,
        };

        let summary = {
            let mut guard = hand_arc.lock().await;
            guard.summary.state = guard.summary.state.transition_to(HandState::Running)?;
            guard.summary.interaction_mode = restored_mode;
            guard.driver = Some(launched.driver);
            guard.process = launched.process;
            guard.summary.pid = launched.pid;
            guard.summary.rss_mb = measured_rss_mb;
            if let Some(snap) = refreshed_rev {
                guard.summary.snapshot_rev = snap.rev;
                guard.summary.url = Some(snap.url);
                guard.summary.title = Some(snap.title);
            } else {
                guard.summary.url = current_url;
                guard.summary.title = current_title;
            }
            guard.last_human_note.clone_from(&note);
            guard.takeover_reason = None;
            let now = Utc::now();
            guard.summary.updated_at = now;
            guard.last_activity = now;
            self.sync_tracked(&guard);
            guard.summary.clone()
        };

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            HandState::Starting,
            HandState::Running,
            summary.interaction_mode,
            summary.url.clone(),
            summary.rss_mb,
            note.clone().or_else(|| Some("session resumed".to_owned())),
        );
        self.maybe_broadcast_budget_warning();
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.session_resume",
            "ok",
            json!({
                "checkpoint_restored": checkpoint.is_some(),
                "url": summary.url,
                "rss_mb": summary.rss_mb,
                "note": note,
            }),
        )
        .await;

        Ok(summary)
    }

    async fn hibernate_with_reason(
        &self,
        auth: &AuthContext,
        hand_id: &HandId,
        reason: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let hand_arc = self.get_hand_mutex(hand_id)?;
        let mut guard = hand_arc.lock().await;

        let prev_state = guard.summary.state;
        let next_state = prev_state.transition_to(HandState::Hibernated)?;

        let storage = export_storage_best_effort(hand_id, &guard).await;
        let checkpoint = build_session_checkpoint(&guard, &storage)?;
        let checkpoint_url = checkpoint.url.clone();
        self.vault.save_checkpoint(&checkpoint).await?;

        if let Some(driver) = guard.driver.take() {
            let _ = driver.close().await;
        }
        if let Some(process) = guard.process.take() {
            process.terminate().await?;
        }

        let now = Utc::now();
        guard.summary.state = next_state;
        guard.summary.url = Some(checkpoint_url);
        guard.summary.rss_mb = 0;
        guard.summary.pid = None;
        guard.summary.updated_at = now;
        guard.takeover_reason = None;
        guard.last_activity = now;
        self.sync_tracked(&guard);
        let summary = guard.summary.clone();
        drop(guard);

        self.vault.upsert_hand(&summary).await?;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Hibernated,
            summary.interaction_mode,
            summary.url.clone(),
            0,
            reason.clone(),
        );
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.hibernate",
            "ok",
            json!({
                "reason": reason,
                "url": summary.url,
                "cookies_count": storage.cookies.len(),
                "local_storage_keys": storage.local_storage.len(),
            }),
        )
        .await;

        Ok(summary)
    }

    async fn ensure_admission_capacity(
        &self,
        auth: &AuthContext,
        estimated_new_mb: u64,
    ) -> SahasraResult<()> {
        let candidates = self.collect_eviction_candidates();
        match self
            .budget
            .evaluate_admission(estimated_new_mb, &candidates)
        {
            AdmissionDecision::Admit => Ok(()),
            AdmissionDecision::HibernateThenAdmit {
                candidates: to_hibernate,
            } => {
                let snap = self.budget.snapshot(&candidates);
                self.broadcast_event(DaemonEvent::RamPressureWarning {
                    used_mb: snap.used_mb,
                    limit_mb: snap.limit_mb,
                    active_hands: snap.active_hands,
                    watermark: BudgetWatermark::Hard.as_str().to_owned(),
                    affected_hands: to_hibernate.clone(),
                    timestamp: Utc::now(),
                });

                for victim_id in &to_hibernate {
                    self.hibernate_with_reason(
                        auth,
                        victim_id,
                        Some("auto-hibernated by RAM budget governor".to_owned()),
                    )
                    .await?;
                }

                let refreshed = self.collect_eviction_candidates();
                match self.budget.evaluate_admission(estimated_new_mb, &refreshed) {
                    AdmissionDecision::Admit => Ok(()),
                    AdmissionDecision::Reject(err) => Err(err),
                    AdmissionDecision::HibernateThenAdmit { .. } => {
                        let post_snap = self.budget.snapshot(&refreshed);
                        Err(SahasraError::RamBudgetExceeded {
                            requested_mb: estimated_new_mb,
                            used_mb: post_snap.used_mb,
                            limit_mb: post_snap.limit_mb,
                        })
                    }
                }
            }
            AdmissionDecision::Reject(err) => {
                let snap = self.budget.snapshot(&candidates);
                self.broadcast_event(DaemonEvent::RamPressureWarning {
                    used_mb: snap.used_mb,
                    limit_mb: snap.limit_mb,
                    active_hands: snap.active_hands,
                    watermark: BudgetWatermark::Hard.as_str().to_owned(),
                    affected_hands: Vec::new(),
                    timestamp: Utc::now(),
                });
                self.emit_audit(
                    &self.config.default_enclave,
                    None,
                    &auth.principal,
                    "budget.admission",
                    "rejected",
                    json!({
                        "requested_mb": estimated_new_mb,
                        "used_mb": snap.used_mb,
                        "limit_mb": snap.limit_mb,
                        "active_hands": snap.active_hands,
                        "max_hands": snap.max_hands,
                    }),
                )
                .await;
                Err(err)
            }
        }
    }

    async fn evaluate_step_policy(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        enclave_cfg: &EnclaveConfig,
        guard: &mut ManagedHand,
        policy_action: &PolicyAction,
    ) -> SahasraResult<()> {
        match self
            .policy_hook
            .evaluate(auth, source, enclave_cfg, policy_action)
            .await?
        {
            PolicyDecision::Allow => Ok(()),
            PolicyDecision::Deny { reason } => {
                self.emit_audit(
                    &guard.summary.enclave,
                    Some(guard.summary.hand_id.clone()),
                    &auth.principal,
                    "policy.evaluate",
                    "denied",
                    json!({ "action": policy_action, "reason": reason }),
                )
                .await;
                Err(SahasraError::PolicyDenied(reason))
            }
            PolicyDecision::RequireApproval { reason } => {
                let prev_state = guard.summary.state;
                if guard.summary.interaction_mode != InteractionMode::Takeover {
                    guard.previous_interaction_mode = guard.summary.interaction_mode;
                }
                if prev_state != HandState::Paused {
                    guard.summary.state = prev_state.transition_to(HandState::Paused)?;
                }
                guard.summary.interaction_mode = InteractionMode::Takeover;
                guard.takeover_reason = Some(reason.clone());
                let now = Utc::now();
                guard.summary.updated_at = now;
                guard.last_activity = now;
                self.sync_tracked(guard);

                let persisted = guard.summary.clone();
                let hand_id = persisted.hand_id.clone();
                let url_for_event = match policy_action {
                    PolicyAction::Navigate { url } => Some(url.clone()),
                    _ => persisted.url.clone(),
                };

                self.vault.upsert_hand(&persisted).await?;
                self.broadcast_state_change(
                    &hand_id,
                    prev_state,
                    HandState::Paused,
                    InteractionMode::Takeover,
                    persisted.url.clone(),
                    persisted.rss_mb,
                    Some(reason.clone()),
                );
                self.broadcast_event(DaemonEvent::TakeoverRequested {
                    hand_id: hand_id.clone(),
                    requested_by: auth.principal.clone(),
                    reason: reason.clone(),
                    url: url_for_event,
                    timestamp: Utc::now(),
                });
                self.emit_audit(
                    &persisted.enclave,
                    Some(hand_id),
                    &auth.principal,
                    "policy.evaluate",
                    "takeover_required",
                    json!({ "action": policy_action, "reason": reason }),
                )
                .await;

                Err(SahasraError::PolicyDenied(format!(
                    "POLICY_TAKEOVER_REQUIRED: {reason}"
                )))
            }
        }
    }

    async fn prepare_enclave_profile(
        &self,
        enclave_cfg: &EnclaveConfig,
    ) -> SahasraResult<std::path::PathBuf> {
        let dst_dir = self.profiles.profile_dir(&enclave_cfg.enclave.name);

        if let Some(src_enclave) = &enclave_cfg.enclave.cow_clone_from {
            let src_dir = self.profiles.profile_dir(src_enclave);
            if src_dir.is_dir() && is_dir_missing_or_empty(&dst_dir).await {
                let strategy = self.profiles.clone_profile_cow(&src_dir, &dst_dir).await?;
                debug!(
                    src = %src_dir.display(),
                    dst = %dst_dir.display(),
                    strategy = strategy.as_str(),
                    "cloned enclave profile via cow_clone_from"
                );
            }
        }

        self.profiles
            .ensure_enclave_dirs(&enclave_cfg.enclave.name)
            .await
    }

    async fn mark_hand_failed(
        &self,
        hand_id: &HandId,
        hand_arc: &Arc<Mutex<ManagedHand>>,
        auth: &AuthContext,
        reason: &str,
    ) {
        let (prev_state, summary) = {
            let mut guard = hand_arc.lock().await;
            let prev = guard.summary.state;
            guard.driver = None;
            if let Some(proc) = guard.process.take() {
                let _ = proc.terminate().await;
            }
            guard.summary.state = HandState::Failed;
            guard.summary.rss_mb = 0;
            guard.summary.pid = None;
            guard.summary.updated_at = Utc::now();
            self.sync_tracked(&guard);
            (prev, guard.summary.clone())
        };

        let _ = self.vault.upsert_hand(&summary).await;
        self.broadcast_state_change(
            hand_id,
            prev_state,
            HandState::Failed,
            summary.interaction_mode,
            summary.url.clone(),
            0,
            Some(reason.to_owned()),
        );
        self.emit_audit(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.launch",
            "failed",
            json!({ "reason": reason }),
        )
        .await;
    }

    async fn resolve_enclave(&self, name: &str) -> SahasraResult<EnclaveConfig> {
        if let Some(entry) = self.enclaves.get(name) {
            return Ok(entry.value().clone());
        }

        if let Some(stored) = self.vault.get_enclave(name).await? {
            self.enclaves.insert(name.to_owned(), stored.clone());
            return Ok(stored);
        }

        if name == self.config.default_enclave {
            let default_cfg = EnclaveConfig::default_for(name);
            self.register_enclave(default_cfg.clone()).await?;
            return Ok(default_cfg);
        }

        Err(SahasraError::EnclaveNotFound(name.to_owned()))
    }

    async fn is_enclave_visible_by_name(&self, source: CallerSource, name: &str) -> bool {
        if let Some(entry) = self.enclaves.get(name) {
            return self.policy_hook.is_enclave_visible(source, entry.value());
        }
        if let Ok(Some(stored)) = self.vault.get_enclave(name).await {
            let visible = self.policy_hook.is_enclave_visible(source, &stored);
            self.enclaves.insert(name.to_owned(), stored);
            return visible;
        }
        source == CallerSource::HumanLocal
    }

    fn ensure_enclave_visible(
        &self,
        source: CallerSource,
        enclave: &EnclaveConfig,
    ) -> SahasraResult<()> {
        if self.policy_hook.is_enclave_visible(source, enclave) {
            Ok(())
        } else {
            Err(SahasraError::PolicyDenied(format!(
                "POLICY_FORBIDDEN: enclave `{}` is `human_only` and invisible to `{source:?}` callers",
                enclave.enclave.name
            )))
        }
    }

    async fn ensure_not_frozen_for_caller(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        guard: &ManagedHand,
    ) -> SahasraResult<()> {
        let is_frozen = guard.summary.state == HandState::Paused
            || guard.summary.interaction_mode == InteractionMode::Takeover;
        if is_frozen && source != CallerSource::HumanLocal {
            let reason = guard
                .takeover_reason
                .as_deref()
                .unwrap_or("human takeover active");
            self.emit_audit(
                &guard.summary.enclave,
                Some(guard.summary.hand_id.clone()),
                &auth.principal,
                "hand.act",
                "denied",
                json!({
                    "code": "HAND_IN_TAKEOVER",
                    "source": source,
                    "reason": reason,
                }),
            )
            .await;
            return Err(SahasraError::PolicyDenied(format!(
                "HAND_IN_TAKEOVER: hand `{}` is paused ({reason}); agent writes are frozen until resumed",
                guard.summary.hand_id
            )));
        }
        Ok(())
    }

    fn get_hand_mutex(&self, hand_id: &HandId) -> SahasraResult<Arc<Mutex<ManagedHand>>> {
        self.hands
            .get(hand_id)
            .map(|entry| Arc::clone(entry.value()))
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))
    }

    fn sync_tracked(&self, guard: &ManagedHand) {
        self.tracked.insert(
            guard.summary.hand_id.clone(),
            TrackedHandMeta {
                summary: guard.summary.clone(),
                pinned: guard.pinned,
                last_activity: guard.last_activity,
            },
        );
    }

    fn collect_eviction_candidates(&self) -> Vec<EvictionCandidate> {
        let now = Utc::now();
        self.tracked
            .iter()
            .filter(|entry| entry.value().summary.state.is_live())
            .map(|entry| {
                let meta = entry.value();
                let rss_mb = meta
                    .summary
                    .pid
                    .and_then(RamBudgetGovernor::sample_process_rss_mb)
                    .unwrap_or(meta.summary.rss_mb);
                let idle_secs = now
                    .signed_duration_since(meta.last_activity)
                    .num_seconds()
                    .max(0)
                    .cast_unsigned();
                let in_takeover = meta.summary.state == HandState::Paused
                    || meta.summary.interaction_mode == InteractionMode::Takeover;

                EvictionCandidate {
                    hand_id: meta.summary.hand_id.clone(),
                    enclave: meta.summary.enclave.clone(),
                    rss_mb,
                    idle_secs,
                    pinned: meta.pinned,
                    in_takeover,
                }
            })
            .collect()
    }

    fn maybe_broadcast_budget_warning(&self) {
        let snap = self.budget_snapshot();
        if matches!(
            snap.watermark,
            BudgetWatermark::Soft | BudgetWatermark::Hard
        ) {
            self.broadcast_event(DaemonEvent::RamPressureWarning {
                used_mb: snap.used_mb,
                limit_mb: snap.limit_mb,
                active_hands: snap.active_hands,
                watermark: snap.watermark.as_str().to_owned(),
                affected_hands: Vec::new(),
                timestamp: Utc::now(),
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn broadcast_state_change(
        &self,
        hand_id: &HandId,
        from: HandState,
        to: HandState,
        interaction_mode: InteractionMode,
        url: Option<String>,
        rss_mb: u64,
        reason: Option<String>,
    ) {
        self.broadcast_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from,
            to,
            interaction_mode,
            url,
            rss_mb,
            reason,
            timestamp: Utc::now(),
        });
    }

    fn broadcast_event(&self, event: DaemonEvent) {
        let _ = self.events_tx.send(event);
    }

    async fn emit_audit(
        &self,
        enclave: &str,
        hand_id: Option<HandId>,
        actor: &str,
        action: &str,
        outcome: &str,
        metadata: serde_json::Value,
    ) {
        let record = AuditRecord::new(enclave, hand_id, actor, action, outcome, metadata);
        if let Err(err) = self.audit_sink.record(&record).await {
            warn!(error = %err, action, "failed to record audit event");
        }
        self.broadcast_event(DaemonEvent::AuditLogged { record });
    }
}

fn require_live_driver(guard: &ManagedHand) -> SahasraResult<Arc<dyn BrowserDriver>> {
    if !guard.summary.state.is_live() {
        return Err(SahasraError::InvalidStateTransition {
            from: guard.summary.state,
            to: HandState::Running,
        });
    }
    guard.driver.clone().ok_or_else(|| {
        SahasraError::ProtocolError(format!(
            "hand `{}` has no attached browser driver",
            guard.summary.hand_id
        ))
    })
}

async fn export_storage_best_effort(hand_id: &HandId, guard: &ManagedHand) -> StorageSnapshot {
    let fallback_url = || {
        guard
            .summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned())
    };
    let Some(driver) = &guard.driver else {
        return StorageSnapshot {
            url: fallback_url(),
            ..StorageSnapshot::default()
        };
    };

    match driver.export_storage().await {
        Ok(snap) => snap,
        Err(err) => {
            warn!(
                hand_id = %hand_id,
                error = %err,
                "export_storage failed during hibernate; persisting URL-only checkpoint"
            );
            StorageSnapshot {
                url: fallback_url(),
                ..StorageSnapshot::default()
            }
        }
    }
}

fn build_session_checkpoint(
    guard: &ManagedHand,
    storage: &StorageSnapshot,
) -> SahasraResult<SessionCheckpoint> {
    let checkpoint_url = if storage.url.is_empty() {
        guard
            .summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned())
    } else {
        storage.url.clone()
    };

    let cookies_val = serde_json::to_value(&storage.cookies).map_err(|err| {
        SahasraError::VaultError(format!("failed to serialize cookies for checkpoint: {err}"))
    })?;
    let local_storage_val = serde_json::to_value(&storage.local_storage).map_err(|err| {
        SahasraError::VaultError(format!(
            "failed to serialize local_storage for checkpoint: {err}"
        ))
    })?;
    let metadata_val = json!({
        "snapshot_rev": guard.summary.snapshot_rev,
        "title": guard.summary.title,
        "interaction_mode": guard.summary.interaction_mode.as_str(),
    });

    Ok(SessionCheckpoint::new(
        guard.summary.hand_id.clone(),
        &guard.summary.enclave,
        &checkpoint_url,
        cookies_val,
        local_storage_val,
        metadata_val,
    ))
}

fn parse_hand_seq(hand_id: &HandId) -> Option<u64> {
    hand_id.as_str().strip_prefix('h')?.parse::<u64>().ok()
}

fn checkpoint_to_storage_snapshot(cp: &SessionCheckpoint) -> SahasraResult<StorageSnapshot> {
    let cookies: Vec<CookieRecord> = if cp.cookies.is_null() {
        Vec::new()
    } else {
        serde_json::from_value(cp.cookies.clone()).map_err(|err| {
            SahasraError::VaultError(format!(
                "invalid cookies JSON in checkpoint `{}`: {err}",
                cp.hand_id
            ))
        })?
    };

    let local_storage: BTreeMap<String, String> = if cp.local_storage.is_null() {
        BTreeMap::new()
    } else {
        serde_json::from_value(cp.local_storage.clone()).map_err(|err| {
            SahasraError::VaultError(format!(
                "invalid local_storage JSON in checkpoint `{}`: {err}",
                cp.hand_id
            ))
        })?
    };

    Ok(StorageSnapshot {
        url: cp.url.clone(),
        cookies,
        local_storage,
    })
}

fn policy_actions_for_step(action: &ActKind, current_url: Option<&str>) -> Vec<PolicyAction> {
    let url_opt = current_url.map(ToOwned::to_owned);
    match action {
        ActKind::Navigate { url } => vec![
            PolicyAction::Navigate { url: url.clone() },
            PolicyAction::ExecuteAction {
                action_name: "navigate".to_owned(),
                url: Some(url.clone()),
            },
        ],
        ActKind::Click { .. } => vec![PolicyAction::ExecuteAction {
            action_name: "click".to_owned(),
            url: url_opt,
        }],
        ActKind::Type { submit, .. } => {
            let mut checks = vec![PolicyAction::ExecuteAction {
                action_name: "type".to_owned(),
                url: url_opt.clone(),
            }];
            if *submit {
                checks.push(PolicyAction::ExecuteAction {
                    action_name: "submit".to_owned(),
                    url: url_opt,
                });
            }
            checks
        }
        ActKind::Key { .. } => vec![PolicyAction::ExecuteAction {
            action_name: "key".to_owned(),
            url: url_opt,
        }],
        ActKind::WaitMs { .. } => vec![PolicyAction::ExecuteAction {
            action_name: "wait_ms".to_owned(),
            url: url_opt,
        }],
        ActKind::Eval { .. } => vec![PolicyAction::ExecuteAction {
            action_name: "eval".to_owned(),
            url: url_opt,
        }],
    }
}

fn cursor_metadata_for_step(action: &ActKind) -> (Option<String>, &'static str) {
    match action {
        ActKind::Navigate { .. } => (None, "navigate"),
        ActKind::Click { handle } => (Some(handle.clone()), "click"),
        ActKind::Type { handle, .. } => (Some(handle.clone()), "type"),
        ActKind::Key { .. } => (None, "key"),
        ActKind::WaitMs { .. } => (None, "wait"),
        ActKind::Eval { .. } => (None, "eval"),
    }
}

fn actor_color_token(principal: &str, source: CallerSource) -> &'static str {
    let lower = principal.to_ascii_lowercase();
    if lower.contains("claude") {
        "cyan-500"
    } else if lower.contains("codex") {
        "emerald-500"
    } else if lower.contains("openclaw") {
        "violet-500"
    } else {
        match source {
            CallerSource::HumanLocal => "amber-500",
            CallerSource::McpAgent => "cyan-500",
            CallerSource::ExternalApi => "sky-500",
        }
    }
}

async fn is_dir_missing_or_empty(path: &Path) -> bool {
    match tokio::fs::read_dir(path).await {
        Ok(mut entries) => entries.next_entry().await.ok().flatten().is_none(),
        Err(_) => true,
    }
}
