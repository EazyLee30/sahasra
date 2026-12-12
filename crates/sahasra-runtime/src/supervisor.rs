//! Runtime supervisor orchestrating Hand lifecycles, enclaves, browser processes,
//! RAM governance, hibernation checkpoints, takeover locks, and event streaming.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use sahasra_core::{
    AuditRecord, AuditSink, AuthContext, BrowserEngine, CallerSource, CommercialFeature,
    CreateHandRequest, DaemonEvent, DefaultPolicyHook, EnclaveConfig, EngineMode, EntitlementGate,
    GlobalConfig, HandId, HandState, HandSummary, InteractionMode, LocalOnlyOverflowScheduler,
    MigrationPolicy, NoopAuditSink, OverflowMode, OverflowScheduler, OverflowTarget,
    PlacementRequest, PolicyAction, PolicyEnforcementHook, SahasraError, SahasraPaths,
    SahasraResult,
};
use sahasra_proto::{EcoPageSignals, EcoRoutingPolicy};
use serde_json::json;
use tokio::sync::broadcast;
use tracing::{debug, warn};

use crate::discovery::{discover_chromium, discover_chromium_with};
use crate::eco_engine::{
    EcoDiscoveryEnv, discover_eco_binary, discover_eco_binary_with, resolve_eco_engine_target_with,
};
use crate::enclave::{EnclaveLayout, EnclaveManager};
use crate::governor::{
    EvictionCandidate, MemorySampler, RamAssessment, RamGovernor, RamGovernorConfig, RamWatermark,
    SysinfoMemorySampler,
};
use crate::hibernation::{HandCheckpoint, HibernationManager};
use crate::launcher::{
    BrowserLaunchSpec, ManagedBrowserProcess, ProcessLauncher, TokioProcessLauncher,
};
use crate::state_machine::{HandLifecycle, PauseReason, StateTransitionRecord};
use crate::takeover::{
    QueuedAgentCommand, TakeoverCoordinator, TakeoverLease, TakeoverReleaseResult, TakeoverToken,
};
use crate::traits::{
    DriverCheckpointState, NoopDriverHook, NoopNetHook, NoopVaultHook, RuntimeDriverHook,
    RuntimeNetHook, RuntimeVaultHook,
};

const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_GRACE_SHUTDOWN_SECS: u64 = 3;

/// Configuration bundle for constructing a [`RuntimeSupervisor`].
#[derive(Debug, Clone)]
pub struct RuntimeSupervisorConfig {
    /// Global daemon configuration (RAM limit, concurrency limit, default enclave, overflow mode).
    pub global_config: GlobalConfig,
    /// Canonical filesystem layout rooted at `~/.sahasra/`.
    pub paths: SahasraPaths,
    /// RAM governor budget and watermark hysteresis configuration.
    pub ram_governor: RamGovernorConfig,
    /// Optional browser executable override bypassing host Chromium discovery (useful in tests).
    pub browser_binary_override: Option<PathBuf>,
    /// Optional injectable Eco + Chromium discovery environment (useful for deterministic tests).
    pub eco_discovery_env: Option<EcoDiscoveryEnv>,
    /// Routing policy governing Eco lightweight engine selection and `R-11` Lite Chromium fallback.
    pub eco_routing_policy: EcoRoutingPolicy,
    /// Capacity of the `tokio::sync::broadcast` [`DaemonEvent`] bus.
    pub event_channel_capacity: usize,
    /// Graceful termination timeout before escalating to forced kill.
    pub grace_shutdown_timeout: Duration,
}

impl RuntimeSupervisorConfig {
    /// Builds a [`RuntimeSupervisorConfig`] synchronized with `global_config` and `paths`.
    pub fn new(global_config: GlobalConfig, paths: SahasraPaths) -> Self {
        let ram_governor = RamGovernorConfig {
            max_ram_mb: global_config.max_ram_mb,
            ..RamGovernorConfig::default()
        };
        Self {
            global_config,
            paths,
            ram_governor,
            browser_binary_override: None,
            eco_discovery_env: None,
            eco_routing_policy: EcoRoutingPolicy::default(),
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
            grace_shutdown_timeout: Duration::from_secs(DEFAULT_GRACE_SHUTDOWN_SECS),
        }
    }
}

/// Fluent builder for constructing a [`RuntimeSupervisor`] with pluggable hooks and fakes.
pub struct RuntimeSupervisorBuilder {
    config: RuntimeSupervisorConfig,
    launcher: Option<Arc<dyn ProcessLauncher>>,
    memory_sampler: Option<Arc<dyn MemorySampler>>,
    ram_governor: Option<RamGovernor>,
    entitlement_gate: EntitlementGate,
    overflow_scheduler: Arc<dyn OverflowScheduler>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    audit_sink: Arc<dyn AuditSink>,
    driver_hook: Arc<dyn RuntimeDriverHook>,
    vault_hook: Arc<dyn RuntimeVaultHook>,
    net_hook: Arc<dyn RuntimeNetHook>,
}

impl fmt::Debug for RuntimeSupervisorBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeSupervisorBuilder")
            .field("config", &self.config)
            .field("has_custom_launcher", &self.launcher.is_some())
            .field("has_custom_sampler", &self.memory_sampler.is_some())
            .field("has_custom_governor", &self.ram_governor.is_some())
            .field("entitlement_gate", &self.entitlement_gate)
            .finish_non_exhaustive()
    }
}

impl RuntimeSupervisorBuilder {
    /// Creates a new builder from an explicit [`RuntimeSupervisorConfig`].
    pub fn new(config: RuntimeSupervisorConfig) -> Self {
        Self {
            config,
            launcher: None,
            memory_sampler: None,
            ram_governor: None,
            entitlement_gate: EntitlementGate::community(),
            overflow_scheduler: Arc::new(LocalOnlyOverflowScheduler),
            policy_hook: Arc::new(DefaultPolicyHook),
            audit_sink: Arc::new(NoopAuditSink),
            driver_hook: Arc::new(NoopDriverHook),
            vault_hook: Arc::new(NoopVaultHook),
            net_hook: Arc::new(NoopNetHook),
        }
    }

    /// Overrides the [`RamGovernorConfig`] used when building the default [`RamGovernor`].
    pub const fn with_ram_governor_config(mut self, ram_governor: RamGovernorConfig) -> Self {
        self.config.ram_governor = ram_governor;
        self
    }

    /// Injects a pre-constructed [`RamGovernor`].
    pub fn with_ram_governor(mut self, governor: RamGovernor) -> Self {
        self.ram_governor = Some(governor);
        self
    }

    /// Injects a custom [`MemorySampler`] (e.g. [`crate::governor::FakeMemorySampler`]).
    pub fn with_memory_sampler(mut self, sampler: Arc<dyn MemorySampler>) -> Self {
        self.memory_sampler = Some(sampler);
        self
    }

    /// Injects a custom [`ProcessLauncher`] (e.g. [`crate::launcher::FakeProcessLauncher`]).
    pub fn with_process_launcher(mut self, launcher: Arc<dyn ProcessLauncher>) -> Self {
        self.launcher = Some(launcher);
        self
    }

    /// Sets the [`EntitlementGate`] governing Open-Core edition features.
    pub fn with_entitlement_gate(mut self, gate: EntitlementGate) -> Self {
        self.entitlement_gate = gate;
        self
    }

    /// Injects a custom [`OverflowScheduler`].
    pub fn with_overflow_scheduler(mut self, scheduler: Arc<dyn OverflowScheduler>) -> Self {
        self.overflow_scheduler = scheduler;
        self
    }

    /// Injects a custom [`PolicyEnforcementHook`].
    pub fn with_policy_hook(mut self, hook: Arc<dyn PolicyEnforcementHook>) -> Self {
        self.policy_hook = hook;
        self
    }

    /// Injects a custom [`AuditSink`].
    pub fn with_audit_sink(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = sink;
        self
    }

    /// Injects a custom [`RuntimeDriverHook`].
    pub fn with_driver_hook(mut self, hook: Arc<dyn RuntimeDriverHook>) -> Self {
        self.driver_hook = hook;
        self
    }

    /// Injects a custom [`RuntimeVaultHook`].
    pub fn with_vault_hook(mut self, hook: Arc<dyn RuntimeVaultHook>) -> Self {
        self.vault_hook = hook;
        self
    }

    /// Injects a custom [`RuntimeNetHook`].
    pub fn with_net_hook(mut self, hook: Arc<dyn RuntimeNetHook>) -> Self {
        self.net_hook = hook;
        self
    }

    /// Sets a fixed browser binary path, bypassing OS Chromium discovery.
    pub fn with_browser_binary_override(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.browser_binary_override = Some(path.into());
        self
    }

    /// Injects a deterministic [`EcoDiscoveryEnv`] overriding process environment lookups.
    pub fn with_eco_discovery_env(mut self, env: EcoDiscoveryEnv) -> Self {
        self.config.eco_discovery_env = Some(env);
        self
    }

    /// Configures the [`EcoRoutingPolicy`] used for Eco engine resolution and fallback.
    pub fn with_eco_routing_policy(mut self, policy: EcoRoutingPolicy) -> Self {
        self.config.eco_routing_policy = policy;
        self
    }

    /// Sets the broadcast channel capacity for [`DaemonEvent`] subscribers.
    pub const fn with_event_channel_capacity(mut self, capacity: usize) -> Self {
        self.config.event_channel_capacity = capacity;
        self
    }

    /// Sets the graceful termination timeout used when stopping processes.
    pub const fn with_grace_shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.config.grace_shutdown_timeout = timeout;
        self
    }

    /// Validates configuration and constructs the [`RuntimeSupervisor`].
    pub fn build(self) -> SahasraResult<RuntimeSupervisor> {
        self.config.global_config.validate()?;
        if self.config.event_channel_capacity == 0 {
            return Err(SahasraError::InvalidConfig(
                "event_channel_capacity must be at least 1".to_owned(),
            ));
        }

        let (ram_governor, memory_sampler) = if let Some(governor) = self.ram_governor {
            (governor, self.memory_sampler)
        } else {
            let sampler: Arc<dyn MemorySampler> = self
                .memory_sampler
                .unwrap_or_else(|| Arc::new(SysinfoMemorySampler::new()));
            let governor = RamGovernor::new(self.config.ram_governor, Arc::clone(&sampler))?;
            (governor, Some(sampler))
        };

        let launcher: Arc<dyn ProcessLauncher> = self
            .launcher
            .unwrap_or_else(|| Arc::new(TokioProcessLauncher::new()));
        let enclave_manager = EnclaveManager::new(self.config.paths.clone());
        let hibernation = HibernationManager::from_paths(&self.config.paths);
        let (events_tx, _) = broadcast::channel(self.config.event_channel_capacity);

        Ok(RuntimeSupervisor {
            global_config: self.config.global_config,
            paths: self.config.paths,
            enclave_manager,
            launcher,
            memory_sampler,
            ram_governor,
            hibernation,
            takeover: TakeoverCoordinator::new(),
            entitlement_gate: self.entitlement_gate,
            overflow_scheduler: self.overflow_scheduler,
            policy_hook: self.policy_hook,
            audit_sink: self.audit_sink,
            driver_hook: self.driver_hook,
            vault_hook: self.vault_hook,
            net_hook: self.net_hook,
            browser_binary_override: self.config.browser_binary_override,
            eco_discovery_env: self.config.eco_discovery_env,
            eco_routing_policy: self.config.eco_routing_policy,
            grace_shutdown_timeout: self.config.grace_shutdown_timeout,
            events_tx,
            hands: DashMap::new(),
            next_hand_seq: AtomicU64::new(1),
        })
    }
}

#[derive(Debug, Clone)]
struct ResolvedLaunchTarget {
    requested_engine: BrowserEngine,
    resolved_engine: BrowserEngine,
    binary: PathBuf,
    lite_profile_fallback: bool,
    byob_agpl_external: bool,
}

#[derive(Debug)]
struct HandEntry {
    lifecycle: HandLifecycle,
    enclave_config: EnclaveConfig,
    process: Option<Arc<dyn ManagedBrowserProcess>>,
    requested_engine: BrowserEngine,
    lite_profile_fallback: bool,
    byob_agpl_external: bool,
}

#[derive(Debug)]
struct HibernateSnapshot {
    name: String,
    enclave: String,
    engine_mode: EngineMode,
    engine: BrowserEngine,
    requested_engine: BrowserEngine,
    lite_profile_fallback: bool,
    byob_agpl_external: bool,
    url: Option<String>,
    title: Option<String>,
    snapshot_rev: u64,
    process: Option<Arc<dyn ManagedBrowserProcess>>,
}

/// Central runtime coordinator managing Hand lifecycles, process handles, takeover locks,
/// enclave isolation, RAM admission/eviction, hibernation checkpoints, and live events.
pub struct RuntimeSupervisor {
    global_config: GlobalConfig,
    paths: SahasraPaths,
    enclave_manager: EnclaveManager,
    launcher: Arc<dyn ProcessLauncher>,
    memory_sampler: Option<Arc<dyn MemorySampler>>,
    ram_governor: RamGovernor,
    hibernation: HibernationManager,
    takeover: TakeoverCoordinator,
    entitlement_gate: EntitlementGate,
    overflow_scheduler: Arc<dyn OverflowScheduler>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    audit_sink: Arc<dyn AuditSink>,
    driver_hook: Arc<dyn RuntimeDriverHook>,
    vault_hook: Arc<dyn RuntimeVaultHook>,
    net_hook: Arc<dyn RuntimeNetHook>,
    browser_binary_override: Option<PathBuf>,
    eco_discovery_env: Option<EcoDiscoveryEnv>,
    eco_routing_policy: EcoRoutingPolicy,
    grace_shutdown_timeout: Duration,
    events_tx: broadcast::Sender<DaemonEvent>,
    hands: DashMap<HandId, HandEntry>,
    next_hand_seq: AtomicU64,
}

impl fmt::Debug for RuntimeSupervisor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeSupervisor")
            .field("global_config", &self.global_config)
            .field("paths", &self.paths)
            .field("enclave_manager", &self.enclave_manager)
            .field("ram_governor", &self.ram_governor)
            .field("hibernation", &self.hibernation)
            .field("takeover", &self.takeover)
            .field("entitlement_gate", &self.entitlement_gate)
            .field("browser_binary_override", &self.browser_binary_override)
            .field("has_eco_discovery_env", &self.eco_discovery_env.is_some())
            .field("eco_routing_policy", &self.eco_routing_policy)
            .field("tracked_hands", &self.hands.len())
            .finish_non_exhaustive()
    }
}

impl RuntimeSupervisor {
    /// Starts constructing a [`RuntimeSupervisor`] from `global_config` and `paths`.
    pub fn builder(global_config: GlobalConfig, paths: SahasraPaths) -> RuntimeSupervisorBuilder {
        RuntimeSupervisorBuilder::new(RuntimeSupervisorConfig::new(global_config, paths))
    }

    /// Subscribes to the live broadcast stream of [`DaemonEvent`]s.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events_tx.subscribe()
    }

    /// Returns the active [`GlobalConfig`].
    pub const fn global_config(&self) -> &GlobalConfig {
        &self.global_config
    }

    /// Returns the resolved [`SahasraPaths`] layout.
    pub const fn paths(&self) -> &SahasraPaths {
        &self.paths
    }

    /// Returns the active [`EntitlementGate`].
    pub const fn entitlement_gate(&self) -> &EntitlementGate {
        &self.entitlement_gate
    }

    /// Returns the [`RamGovernor`] enforcing RAM budgets and watermark hysteresis.
    pub const fn ram_governor(&self) -> &RamGovernor {
        &self.ram_governor
    }

    /// Returns the [`TakeoverCoordinator`] enforcing single-holder takeover locks.
    pub const fn takeover_coordinator(&self) -> &TakeoverCoordinator {
        &self.takeover
    }

    /// Returns the [`EnclaveManager`] managing isolated profiles and `enclave.toml` files.
    pub const fn enclave_manager(&self) -> &EnclaveManager {
        &self.enclave_manager
    }

    /// Returns the [`HibernationManager`] persisting disk checkpoints.
    pub const fn hibernation_manager(&self) -> &HibernationManager {
        &self.hibernation
    }

    /// Returns the count of live Hands currently in `Starting`, `Running`, or `Paused`.
    pub fn active_hand_count(&self) -> usize {
        self.hands
            .iter()
            .filter(|entry| entry.lifecycle.state().is_live())
            .count()
    }

    /// Creates, admits, launches, and attaches a new Hand inside the requested Enclave.
    pub async fn create_hand(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        req: CreateHandRequest,
    ) -> SahasraResult<HandSummary> {
        let (layout, target, placement) =
            self.validate_and_admit_create(auth, source, &req).await?;

        let hand_id = self.allocate_hand_id();
        self.register_starting_hand(&hand_id, &req, &layout, &target)?;

        let process = match self
            .launch_and_attach_process(&hand_id, &layout, &target, req.url.as_deref(), None)
            .await
        {
            Ok(process) => process,
            Err(err) => {
                self.mark_hand_failed(&hand_id, err.to_string()).await;
                let _ = self
                    .record_audit(
                        &layout.name,
                        Some(hand_id.clone()),
                        &auth.principal,
                        "hand.create",
                        "failed",
                        json!({ "error": err.to_string() }),
                    )
                    .await;
                return Err(err);
            }
        };

        let running_now = Utc::now();
        let (running_summary, run_record) = {
            let mut entry = self
                .hands
                .get_mut(&hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let rec = entry
                .lifecycle
                .mark_running(Some(process.pid()), running_now)?;
            entry.process = Some(process);
            (entry.lifecycle.to_summary(), rec)
        };

        self.vault_hook
            .persist_hand_summary(&running_summary)
            .await?;
        self.emit_state_change(
            &running_summary,
            run_record.from,
            run_record.to,
            run_record.reason,
            running_now,
        );
        self.record_audit(
            &layout.name,
            Some(hand_id),
            &auth.principal,
            "hand.create",
            "ok",
            json!({
                "requested_engine": target.requested_engine.as_str(),
                "resolved_engine": target.resolved_engine.as_str(),
                "engine": target.resolved_engine.as_str(),
                "engine_mode": req.engine_mode.as_str(),
                "lite_profile_fallback": target.lite_profile_fallback,
                "byob_agpl_external": target.byob_agpl_external,
                "placement": match placement {
                    OverflowTarget::Local => "local",
                    OverflowTarget::Cloud => "cloud",
                },
                "pid": running_summary.pid,
            }),
        )
        .await?;

        Ok(running_summary)
    }

    async fn validate_and_admit_create(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        req: &CreateHandRequest,
    ) -> SahasraResult<(EnclaveLayout, ResolvedLaunchTarget, OverflowTarget)> {
        if req.name.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "hand name must not be empty".to_owned(),
            ));
        }

        self.entitlement_gate
            .require(CommercialFeature::CoreRuntime)?;

        let enclave_name = if req.enclave.trim().is_empty() {
            self.global_config.default_enclave.as_str()
        } else {
            req.enclave.as_str()
        };
        let layout = self.enclave_manager.ensure_enclave(enclave_name)?;
        self.policy_hook
            .enforce(auth, source, &layout.config, &PolicyAction::CreateHand)
            .await?;

        if req.engine_mode == EngineMode::Eco
            && layout.config.engine.migration_policy == MigrationPolicy::RequireFullFromStart
        {
            return Err(SahasraError::InvalidConfig(format!(
                "enclave `{}` requires a full browser engine (`migration_policy = require_full_from_start`)",
                layout.config.enclave.name
            )));
        }

        // Reject Eco + Takeover BEFORE any R-11 Lite Chromium fallback can substitute Chromium.
        if req.engine_mode == EngineMode::Eco && req.interaction_mode == InteractionMode::Takeover {
            return Err(SahasraError::PolicyDenied(format!(
                "eco engine mode does not support takeover interaction mode in enclave `{}`",
                layout.config.enclave.name
            )));
        }

        let requested_engine = match req.engine {
            Some(engine) if engine.supports_mode(req.engine_mode) => engine,
            Some(engine) => {
                return Err(SahasraError::InvalidConfig(format!(
                    "engine `{engine}` does not support mode `{}`",
                    req.engine_mode
                )));
            }
            None => resolve_browser_engine(req.engine_mode, &layout.config)?,
        };
        if req.interaction_mode == InteractionMode::Takeover
            && !requested_engine.supports_zero_restart_takeover()
        {
            return Err(SahasraError::PolicyDenied(format!(
                "engine `{requested_engine}` ({}) does not support takeover interaction mode",
                req.engine_mode
            )));
        }

        let estimated_ram_mb = self.ram_governor.config().estimated_hand_ram_mb;
        let placement = self
            .ensure_admission_capacity(&layout.name, estimated_ram_mb)
            .await?;
        let target = self.resolve_create_launch_target(req, &layout.config, requested_engine)?;

        Ok((layout, target, placement))
    }

    fn resolve_create_launch_target(
        &self,
        req: &CreateHandRequest,
        enclave: &EnclaveConfig,
        requested_engine: BrowserEngine,
    ) -> SahasraResult<ResolvedLaunchTarget> {
        if requested_engine == BrowserEngine::NativeHttpEco {
            return Err(SahasraError::InvalidConfig(
                "native_http_eco requires the daemon's built-in HTTP backend".to_owned(),
            ));
        }
        if req.engine.is_some() {
            if requested_engine == BrowserEngine::Lightpanda
                && !self.eco_routing_policy.allow_byob_lightpanda
            {
                return Err(SahasraError::PolicyDenied(
                    "the runtime policy disables BYOB Lightpanda".to_owned(),
                ));
            }
            return Ok(ResolvedLaunchTarget {
                requested_engine,
                resolved_engine: requested_engine,
                binary: self.resolve_browser_binary(requested_engine)?,
                lite_profile_fallback: req.engine_mode == EngineMode::Eco
                    && requested_engine == BrowserEngine::Chromium,
                byob_agpl_external: requested_engine == BrowserEngine::Lightpanda,
            });
        }
        if let Some(override_path) = &self.browser_binary_override {
            return Ok(ResolvedLaunchTarget {
                requested_engine,
                resolved_engine: requested_engine,
                binary: override_path.clone(),
                lite_profile_fallback: false,
                byob_agpl_external: requested_engine == BrowserEngine::Lightpanda,
            });
        }

        if req.engine_mode == EngineMode::Eco {
            let env = self.effective_eco_discovery_env();
            let signals = EcoPageSignals::default();
            let resolved = resolve_eco_engine_target_with(
                enclave,
                req.interaction_mode,
                &signals,
                &self.eco_routing_policy,
                &env,
            )?;
            return Ok(ResolvedLaunchTarget {
                requested_engine: resolved.requested_engine,
                resolved_engine: resolved.resolved_engine,
                binary: resolved.binary,
                lite_profile_fallback: resolved.lite_profile_fallback,
                byob_agpl_external: resolved.byob_agpl_external,
            });
        }

        let binary = self.resolve_browser_binary(requested_engine)?;
        Ok(ResolvedLaunchTarget {
            requested_engine,
            resolved_engine: requested_engine,
            binary,
            lite_profile_fallback: false,
            byob_agpl_external: false,
        })
    }

    fn register_starting_hand(
        &self,
        hand_id: &HandId,
        req: &CreateHandRequest,
        layout: &EnclaveLayout,
        target: &ResolvedLaunchTarget,
    ) -> SahasraResult<()> {
        let now = Utc::now();
        let mut lifecycle = HandLifecycle::new(
            hand_id.clone(),
            req.name.clone(),
            layout.name.clone(),
            req.engine_mode,
            target.resolved_engine,
            req.interaction_mode,
            req.url.clone(),
        );
        if layout.config.engine.pin {
            lifecycle.set_pinned(true);
        }

        let start_record = lifecycle.start(Some("create_hand".to_owned()), now)?;
        let starting_summary = lifecycle.to_summary();
        self.hands.insert(
            hand_id.clone(),
            HandEntry {
                lifecycle,
                enclave_config: layout.config.clone(),
                process: None,
                requested_engine: target.requested_engine,
                lite_profile_fallback: target.lite_profile_fallback,
                byob_agpl_external: target.byob_agpl_external,
            },
        );
        self.emit_state_change(
            &starting_summary,
            start_record.from,
            start_record.to,
            start_record.reason,
            now,
        );
        Ok(())
    }

    /// Returns the latest [`HandSummary`] for `hand_id` if visible to `source`.
    pub fn get_hand(&self, source: CallerSource, hand_id: &HandId) -> SahasraResult<HandSummary> {
        let entry = self
            .hands
            .get(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        if !self
            .policy_hook
            .is_enclave_visible(source, &entry.enclave_config)
        {
            return Err(SahasraError::HandNotFound(hand_id.to_string()));
        }
        Ok(entry.lifecycle.to_summary())
    }

    /// Lists all tracked Hands visible to `source`, ordered deterministically by creation time and ID.
    pub fn list_hands(&self, source: CallerSource) -> Vec<HandSummary> {
        let mut summaries: Vec<HandSummary> = self
            .hands
            .iter()
            .filter(|entry| {
                self.policy_hook
                    .is_enclave_visible(source, &entry.enclave_config)
            })
            .map(|entry| entry.lifecycle.to_summary())
            .collect();
        summaries.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.hand_id.cmp(&right.hand_id))
        });
        summaries
    }

    /// Marks or unmarks `hand_id` as pinned against automatic LRU hibernation.
    pub fn set_hand_pinned(&self, hand_id: &HandId, pinned: bool) -> SahasraResult<()> {
        let mut entry = self
            .hands
            .get_mut(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        entry.lifecycle.set_pinned(pinned);
        Ok(())
    }

    /// Updates the LRU activity timestamp for `hand_id` (useful for activity tracking and tests).
    pub fn touch_hand_activity_at(
        &self,
        hand_id: &HandId,
        now: DateTime<Utc>,
    ) -> SahasraResult<()> {
        let mut entry = self
            .hands
            .get_mut(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        entry.lifecycle.touch_activity(now);
        Ok(())
    }

    /// Returns the chronological state transition history for `hand_id`.
    pub fn hand_history(&self, hand_id: &HandId) -> SahasraResult<Vec<StateTransitionRecord>> {
        let entry = self
            .hands
            .get(hand_id)
            .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
        Ok(entry.lifecycle.history().to_vec())
    }

    /// Toggles `Headless <-> Observe` while `hand_id` is in `HandState::Running`.
    pub async fn set_interaction_mode(
        &self,
        hand_id: &HandId,
        mode: InteractionMode,
    ) -> SahasraResult<HandSummary> {
        let summary = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            entry.lifecycle.set_interaction_mode(mode, Utc::now())?;
            entry.lifecycle.to_summary()
        };
        self.vault_hook.persist_hand_summary(&summary).await?;
        Ok(summary)
    }

    /// Pauses a running Hand (or switches pause reason while paused).
    pub async fn pause_hand(
        &self,
        hand_id: &HandId,
        pause_reason: PauseReason,
        reason: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let now = Utc::now();
        let (summary, record) = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let rec = if entry.lifecycle.state() == HandState::Paused {
                entry
                    .lifecycle
                    .switch_pause_reason(pause_reason, reason, now)?
            } else {
                entry.lifecycle.pause(pause_reason, reason, now)?
            };
            (entry.lifecycle.to_summary(), rec)
        };

        self.vault_hook.persist_hand_summary(&summary).await?;
        self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        Ok(summary)
    }

    /// Acquires an exclusive zero-restart takeover lock on `hand_id`, preserving its live PID
    /// and freezing agent write commands.
    pub async fn acquire_takeover(
        &self,
        hand_id: &HandId,
        owner: impl Into<String>,
        reason: Option<String>,
        force: bool,
    ) -> SahasraResult<(HandSummary, TakeoverLease)> {
        let owner = owner.into();
        let now = Utc::now();

        let (state, engine, engine_mode, enclave_name) = {
            let entry = self
                .hands
                .get(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (
                entry.lifecycle.state(),
                entry.lifecycle.engine(),
                entry.lifecycle.engine_mode(),
                entry.lifecycle.enclave().to_owned(),
            )
        };

        if !matches!(state, HandState::Running | HandState::Paused) {
            return Err(SahasraError::InvalidStateTransition {
                from: state,
                to: HandState::Paused,
            });
        }
        if !engine.supports_zero_restart_takeover() || engine_mode == EngineMode::Eco {
            return Err(SahasraError::PolicyDenied(format!(
                "hand `{hand_id}` uses engine `{engine}` ({engine_mode}) which does not support zero-restart takeover"
            )));
        }

        let lease = self
            .takeover
            .acquire(hand_id, owner.clone(), reason.clone(), force, now)?;

        let transition = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let rec = if entry.lifecycle.state() == HandState::Paused {
                entry
                    .lifecycle
                    .switch_pause_reason(PauseReason::Takeover, reason.clone(), now)
            } else {
                entry
                    .lifecycle
                    .pause(PauseReason::Takeover, reason.clone(), now)
            };
            match rec {
                Ok(record) => Ok((entry.lifecycle.to_summary(), record)),
                Err(err) => Err(err),
            }
        };

        let (summary, record) = match transition {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = self.takeover.force_release_on_crash(hand_id);
                return Err(err);
            }
        };

        self.vault_hook.persist_hand_summary(&summary).await?;
        self.emit_event(DaemonEvent::TakeoverRequested {
            hand_id: hand_id.clone(),
            requested_by: owner.clone(),
            reason: reason.unwrap_or_else(|| "human takeover".to_owned()),
            url: summary.url.clone(),
            timestamp: now,
        });
        self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        self.record_audit(
            &enclave_name,
            Some(hand_id.clone()),
            &owner,
            "hand.takeover.acquire",
            "ok",
            json!({
                "force": force,
                "preempted_owner": lease.preempted_owner,
                "pid": summary.pid,
            }),
        )
        .await?;

        Ok((summary, lease))
    }

    /// Guards agent-initiated mutations, returning [`SahasraError::PolicyDenied`] while `hand_id`
    /// is frozen under takeover or paused.
    pub fn guard_agent_action(&self, hand_id: &HandId) -> SahasraResult<()> {
        let (state, pause_reason) = {
            let entry = self
                .hands
                .get(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            (entry.lifecycle.state(), entry.lifecycle.pause_reason())
        };

        self.takeover.guard_agent_execution(hand_id)?;

        if state == HandState::Paused {
            return Err(SahasraError::PolicyDenied(format!(
                "hand `{hand_id}` is paused ({pause_reason:?}); agent execution blocked"
            )));
        }
        Ok(())
    }

    /// Appends an agent command to `hand_id`'s frozen takeover queue and returns the queue depth.
    pub fn enqueue_frozen_command(
        &self,
        hand_id: &HandId,
        command: QueuedAgentCommand,
    ) -> SahasraResult<usize> {
        if !self.hands.contains_key(hand_id) {
            return Err(SahasraError::HandNotFound(hand_id.to_string()));
        }
        self.takeover.enqueue_while_frozen(hand_id, command)
    }

    /// Resumes either a `Paused` Hand (releasing takeover lock, refreshing snapshot rev, and
    /// draining frozen commands) or a `Hibernated` Hand (Session Resume from disk checkpoint).
    pub async fn resume_hand(
        &self,
        hand_id: &HandId,
        token: Option<&TakeoverToken>,
        released_by: impl Into<String>,
        human_note: Option<String>,
        refresh_snapshot: bool,
    ) -> SahasraResult<(HandSummary, Option<TakeoverReleaseResult>)> {
        let released_by = released_by.into();
        let current_state = self.hands.get(hand_id).map(|entry| entry.lifecycle.state());

        match current_state {
            Some(HandState::Paused) => {
                self.resume_paused_hand(hand_id, token, &released_by, human_note, refresh_snapshot)
                    .await
            }
            Some(HandState::Hibernated) => {
                if token.is_some() {
                    return Err(SahasraError::PolicyDenied(format!(
                        "takeover token is not applicable when resuming hibernated hand `{hand_id}`"
                    )));
                }
                let summary = self
                    .resume_hibernated_hand(hand_id, &released_by, human_note, refresh_snapshot)
                    .await?;
                Ok((summary, None))
            }
            Some(other) => Err(SahasraError::InvalidStateTransition {
                from: other,
                to: HandState::Running,
            }),
            None => {
                if self.hibernation.has_checkpoint(hand_id)? {
                    if token.is_some() {
                        return Err(SahasraError::PolicyDenied(format!(
                            "takeover token is not applicable when resuming hibernated hand `{hand_id}`"
                        )));
                    }
                    let summary = self
                        .resume_hibernated_hand(hand_id, &released_by, human_note, refresh_snapshot)
                        .await?;
                    Ok((summary, None))
                } else {
                    Err(SahasraError::HandNotFound(hand_id.to_string()))
                }
            }
        }
    }

    /// Captures driver checkpoint state, persists it atomically to disk, terminates the backing
    /// process, clears PID & RSS, and transitions the Hand to [`HandState::Hibernated`].
    pub async fn hibernate_hand(
        &self,
        hand_id: &HandId,
        reason: Option<String>,
    ) -> SahasraResult<(HandSummary, PathBuf)> {
        let snapshot = {
            let entry = self
                .hands
                .get(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let _ = entry
                .lifecycle
                .state()
                .transition_to(HandState::Hibernated)?;
            HibernateSnapshot {
                name: entry.lifecycle.name().to_owned(),
                enclave: entry.lifecycle.enclave().to_owned(),
                engine_mode: entry.lifecycle.engine_mode(),
                engine: entry.lifecycle.engine(),
                requested_engine: entry.requested_engine,
                lite_profile_fallback: entry.lite_profile_fallback,
                byob_agpl_external: entry.byob_agpl_external,
                url: entry.lifecycle.url().map(str::to_owned),
                title: entry.lifecycle.title().map(str::to_owned),
                snapshot_rev: entry.lifecycle.snapshot_rev(),
                process: entry.process.clone(),
            }
        };

        let driver_state = self.driver_hook.capture_checkpoint_state(hand_id).await?;
        let now = Utc::now();
        let enclave_name = snapshot.enclave.clone();
        let process = snapshot.process.clone();
        let checkpoint =
            build_hibernate_checkpoint(hand_id, snapshot, driver_state, reason.as_deref(), now);

        let checkpoint_path = self.hibernation.save_checkpoint(&checkpoint)?;
        self.vault_hook
            .record_checkpoint_saved(hand_id, &checkpoint_path)
            .await?;

        if let Some(process) = process {
            if let Err(err) = self.driver_hook.on_detach(hand_id).await {
                warn!(
                    hand_id = %hand_id,
                    error = %err,
                    "driver detach failed during hibernation; continuing termination"
                );
            }
            process.terminate(self.grace_shutdown_timeout).await?;
        }

        let _ = self.takeover.force_release_on_crash(hand_id);

        let (summary, record) = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if checkpoint.url.is_some() || checkpoint.title.is_some() {
                entry.lifecycle.update_telemetry(
                    checkpoint.url.clone(),
                    checkpoint.title.clone(),
                    0,
                    now,
                );
            }
            let rec = entry.lifecycle.hibernate(reason, now)?;
            entry.process = None;
            (entry.lifecycle.to_summary(), rec)
        };

        self.vault_hook.persist_hand_summary(&summary).await?;
        self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        self.record_audit(
            &enclave_name,
            Some(hand_id.clone()),
            "supervisor",
            "hand.hibernate",
            "ok",
            json!({ "checkpoint_path": checkpoint_path.display().to_string() }),
        )
        .await?;

        Ok((summary, checkpoint_path))
    }

    /// Terminates any live process, releases takeover lock, removes disk checkpoint, and
    /// transitions `hand_id` to its terminal [`HandState::Closed`] state.
    pub async fn close_hand(
        &self,
        hand_id: &HandId,
        reason: Option<String>,
    ) -> SahasraResult<HandSummary> {
        let (process, enclave_name) = {
            let entry = self
                .hands
                .get(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let _ = entry.lifecycle.state().transition_to(HandState::Closed)?;
            (entry.process.clone(), entry.lifecycle.enclave().to_owned())
        };

        if let Some(proc_handle) = process {
            if let Err(err) = self.driver_hook.on_detach(hand_id).await {
                warn!(
                    hand_id = %hand_id,
                    error = %err,
                    "driver detach failed during close; continuing termination"
                );
            }
            proc_handle.terminate(self.grace_shutdown_timeout).await?;
        }

        let _ = self.takeover.force_release_on_crash(hand_id);
        let _ = self.hibernation.delete_checkpoint(hand_id)?;

        let now = Utc::now();
        let (summary, record) = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let rec = entry.lifecycle.close(reason, now)?;
            entry.process = None;
            (entry.lifecycle.to_summary(), rec)
        };

        self.vault_hook.persist_hand_summary(&summary).await?;
        self.vault_hook.record_hand_closed(hand_id).await?;

        let enclave_still_active = self.hands.iter().any(|entry| {
            entry.lifecycle.enclave() == enclave_name && entry.lifecycle.state().is_live()
        });
        if !enclave_still_active
            && let Err(err) = self.net_hook.release_enclave_network(&enclave_name).await
        {
            warn!(
                enclave = %enclave_name,
                error = %err,
                "failed to release enclave network after closing last live hand"
            );
        }

        self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        self.record_audit(
            &enclave_name,
            Some(hand_id.clone()),
            "supervisor",
            "hand.close",
            "ok",
            json!({}),
        )
        .await?;

        Ok(summary)
    }

    /// Polls all live managed processes for unexpected exits, auto-releases takeover locks on
    /// crashed Hands, transitions them to [`HandState::Failed`], and emits state events.
    pub async fn reconcile_crashes(&self) -> SahasraResult<Vec<HandId>> {
        let mut live_processes: Vec<(HandId, Arc<dyn ManagedBrowserProcess>)> = self
            .hands
            .iter()
            .filter_map(|entry| {
                if entry.lifecycle.state().is_live() {
                    entry
                        .process
                        .as_ref()
                        .map(|proc_handle| (entry.key().clone(), Arc::clone(proc_handle)))
                } else {
                    None
                }
            })
            .collect();
        live_processes.sort_by(|left, right| left.0.cmp(&right.0));

        let mut crashed = Vec::new();
        for (hand_id, proc_handle) in live_processes {
            let Some(exit_status) = proc_handle.try_check_exit().await? else {
                continue;
            };

            let released_lease = self.takeover.force_release_on_crash(&hand_id);
            if let Err(err) = self.driver_hook.on_detach(&hand_id).await {
                debug!(
                    hand_id = %hand_id,
                    error = %err,
                    "driver detach returned error after process crash"
                );
            }

            let now = Utc::now();
            let outcome = {
                let Some(mut entry) = self.hands.get_mut(&hand_id) else {
                    continue;
                };
                if !entry.lifecycle.state().is_live() {
                    continue;
                }
                let rec = entry.lifecycle.fail(exit_status.summary.clone(), now)?;
                entry.process = None;
                (
                    entry.lifecycle.to_summary(),
                    rec,
                    entry.lifecycle.enclave().to_owned(),
                )
            };

            let (summary, record, enclave_name) = outcome;
            self.vault_hook.persist_hand_summary(&summary).await?;
            self.emit_state_change(&summary, record.from, record.to, record.reason, now);
            self.record_audit(
                &enclave_name,
                Some(hand_id.clone()),
                "supervisor",
                "hand.crash",
                "failed",
                json!({
                    "exit_code": exit_status.code,
                    "summary": exit_status.summary,
                    "takeover_auto_released": released_lease.is_some(),
                }),
            )
            .await?;

            crashed.push(hand_id);
        }

        Ok(crashed)
    }

    /// Samples tracked process RSS, updates Hand summaries, emits [`DaemonEvent::RamPressureWarning`]
    /// on `Warn`/`Critical`, and automatically hibernates LRU idle Hands when `Critical`.
    pub async fn evaluate_ram_and_enforce(&self) -> SahasraResult<RamAssessment> {
        let now = Utc::now();
        let pids = self.collect_live_pids();
        if let Some(sampler) = &self.memory_sampler {
            let pre_sample = sampler.sample(&pids);
            self.apply_rss_sample(&pre_sample.tracked_rss_mb, now);
        }

        let candidates = self.collect_eviction_candidates();
        let mut assessment = self.ram_governor.evaluate(&pids, &candidates);
        self.apply_rss_sample(&assessment.sample.tracked_rss_mb, now);

        if self.memory_sampler.is_none() && assessment.watermark == RamWatermark::Critical {
            let hydrated = self.collect_eviction_candidates();
            let target_mb = max_mb_strictly_below_pct(
                assessment.limit_mb,
                self.ram_governor.config().warn_threshold_pct,
            );
            let target_reclaim_mb = assessment.used_mb.saturating_sub(target_mb);
            assessment.recommended_evictions =
                RamGovernor::select_lru_evictions(&hydrated, target_reclaim_mb);
        }

        let active_hands = self.active_hand_count();
        if let Some(event) = self
            .ram_governor
            .to_pressure_event(&assessment, active_hands, now)
        {
            self.emit_event(event);
        }

        if assessment.watermark == RamWatermark::Critical {
            let pressure_reason = format!(
                "auto-hibernate on critical RAM pressure ({} / {} MiB, {}%)",
                assessment.used_mb, assessment.limit_mb, assessment.utilization_pct
            );
            for hand_id in &assessment.recommended_evictions {
                match self
                    .hibernate_hand(hand_id, Some(pressure_reason.clone()))
                    .await
                {
                    Ok(_)
                    | Err(
                        SahasraError::HandNotFound(_) | SahasraError::InvalidStateTransition { .. },
                    ) => {}
                    Err(err) => return Err(err),
                }
            }
        }

        Ok(assessment)
    }

    /// Gracefully stops all live backing processes and closes every non-closed Hand.
    pub async fn shutdown_all(&self) -> SahasraResult<usize> {
        let mut hand_ids: Vec<(HandId, HandState)> = self
            .hands
            .iter()
            .filter_map(|entry| {
                let state = entry.lifecycle.state();
                (!state.is_terminal()).then(|| (entry.key().clone(), state))
            })
            .collect();
        hand_ids.sort_by(|left, right| left.0.cmp(&right.0));

        let mut closed_count = 0usize;
        for (hand_id, state) in hand_ids {
            if matches!(state, HandState::Created | HandState::Starting) {
                self.mark_hand_failed(&hand_id, "supervisor shutdown".to_owned())
                    .await;
            }
            match self
                .close_hand(&hand_id, Some("supervisor shutdown".to_owned()))
                .await
            {
                Ok(_) => {
                    closed_count = closed_count.saturating_add(1);
                }
                Err(SahasraError::InvalidStateTransition {
                    from: HandState::Closed,
                    ..
                }) => {}
                Err(err) => return Err(err),
            }
        }

        Ok(closed_count)
    }

    async fn resume_paused_hand(
        &self,
        hand_id: &HandId,
        token: Option<&TakeoverToken>,
        released_by: &str,
        human_note: Option<String>,
        refresh_snapshot: bool,
    ) -> SahasraResult<(HandSummary, Option<TakeoverReleaseResult>)> {
        let now = Utc::now();
        let release_result = if self.takeover.is_locked(hand_id) {
            Some(
                self.takeover
                    .resume(hand_id, token, released_by, human_note.clone(), now)?,
            )
        } else {
            if token.is_some() {
                return Err(SahasraError::PolicyDenied(format!(
                    "hand `{hand_id}` is paused without an active takeover lock"
                )));
            }
            None
        };

        let refreshed_url = if refresh_snapshot {
            self.driver_hook.refresh_snapshot_rev(hand_id).await?
        } else {
            None
        };

        let (summary, record, enclave_name) = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            if let Some(url) = refreshed_url {
                let current_rss = entry.lifecycle.rss_mb();
                entry
                    .lifecycle
                    .update_telemetry(Some(url), None, current_rss, now);
            }
            let rec = entry
                .lifecycle
                .resume(refresh_snapshot, human_note.clone(), now)?;
            (
                entry.lifecycle.to_summary(),
                rec,
                entry.lifecycle.enclave().to_owned(),
            )
        };

        self.vault_hook.persist_hand_summary(&summary).await?;
        self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        self.record_audit(
            &enclave_name,
            Some(hand_id.clone()),
            released_by,
            "hand.resume",
            "ok",
            json!({
                "takeover_released": release_result.is_some(),
                "human_note": human_note,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        Ok((summary, release_result))
    }

    async fn resume_hibernated_hand(
        &self,
        hand_id: &HandId,
        released_by: &str,
        human_note: Option<String>,
        refresh_snapshot: bool,
    ) -> SahasraResult<HandSummary> {
        let checkpoint = self.hibernation.load_checkpoint(hand_id)?;
        let estimated_ram_mb = self.ram_governor.config().estimated_hand_ram_mb;
        let _placement = self
            .ensure_admission_capacity(&checkpoint.enclave, estimated_ram_mb)
            .await?;

        let layout = self.enclave_manager.ensure_enclave(&checkpoint.enclave)?;
        let target = self.resolve_resume_target(hand_id, &checkpoint, &layout)?;
        self.transition_hibernated_to_starting(hand_id, &checkpoint, &layout, &target)?;

        let process = match self
            .launch_and_attach_process(
                hand_id,
                &layout,
                &target,
                checkpoint.url.as_deref(),
                Some(&checkpoint),
            )
            .await
        {
            Ok(proc_handle) => proc_handle,
            Err(err) => {
                self.mark_hand_failed(hand_id, err.to_string()).await;
                return Err(err);
            }
        };

        let refreshed_url = if refresh_snapshot {
            self.driver_hook.refresh_snapshot_rev(hand_id).await?
        } else {
            None
        };

        let run_now = Utc::now();
        let (running_summary, run_record) = {
            let mut entry = self
                .hands
                .get_mut(hand_id)
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let rec = entry.lifecycle.mark_running(Some(process.pid()), run_now)?;
            entry.lifecycle.update_telemetry(
                refreshed_url.or_else(|| checkpoint.url.clone()),
                checkpoint.title.clone(),
                0,
                run_now,
            );
            if refresh_snapshot {
                entry.lifecycle.bump_snapshot_rev(run_now);
            }
            entry.process = Some(process);
            (entry.lifecycle.to_summary(), rec)
        };

        self.vault_hook
            .persist_hand_summary(&running_summary)
            .await?;
        self.emit_state_change(
            &running_summary,
            run_record.from,
            run_record.to,
            human_note.or(run_record.reason),
            run_now,
        );
        self.record_audit(
            &checkpoint.enclave,
            Some(hand_id.clone()),
            released_by,
            "hand.resume.hibernated",
            "ok",
            json!({
                "requested_engine": target.requested_engine.as_str(),
                "resolved_engine": target.resolved_engine.as_str(),
                "engine": target.resolved_engine.as_str(),
                "engine_mode": checkpoint.engine_mode.as_str(),
                "lite_profile_fallback": target.lite_profile_fallback,
                "byob_agpl_external": target.byob_agpl_external,
                "pid": running_summary.pid,
                "url": running_summary.url,
                "snapshot_rev": running_summary.snapshot_rev,
            }),
        )
        .await?;

        Ok(running_summary)
    }

    fn resolve_resume_target(
        &self,
        hand_id: &HandId,
        checkpoint: &HandCheckpoint,
        layout: &EnclaveLayout,
    ) -> SahasraResult<ResolvedLaunchTarget> {
        let prior_entry = self
            .hands
            .get(hand_id)
            .map(|entry| (entry.requested_engine, entry.lite_profile_fallback));

        let prior_requested_engine = prior_entry
            .map(|(requested, _)| requested)
            .or_else(|| {
                checkpoint
                    .metadata
                    .get("requested_engine")
                    .and_then(|raw| parse_browser_engine(raw))
            })
            .unwrap_or_else(|| {
                if checkpoint.engine_mode == EngineMode::Eco
                    && checkpoint.engine == BrowserEngine::Chromium
                {
                    if layout.config.engine.driver.engine_mode() == EngineMode::Eco {
                        layout.config.engine.driver
                    } else {
                        BrowserEngine::Obscura
                    }
                } else {
                    checkpoint.engine
                }
            });

        let prior_lite_fallback = prior_entry.map_or_else(
            || {
                checkpoint
                    .metadata
                    .get("lite_profile_fallback")
                    .is_some_and(|val| val == "true")
                    || (checkpoint.engine_mode == EngineMode::Eco
                        && checkpoint.engine == BrowserEngine::Chromium)
            },
            |(_, lite)| lite,
        );

        if let Some(override_path) = &self.browser_binary_override {
            return Ok(ResolvedLaunchTarget {
                requested_engine: prior_requested_engine,
                resolved_engine: checkpoint.engine,
                binary: override_path.clone(),
                lite_profile_fallback: prior_lite_fallback,
                byob_agpl_external: checkpoint.engine == BrowserEngine::Lightpanda,
            });
        }

        if checkpoint.engine_mode == EngineMode::Full {
            let binary = self.resolve_browser_binary(checkpoint.engine)?;
            return Ok(ResolvedLaunchTarget {
                requested_engine: checkpoint.engine,
                resolved_engine: checkpoint.engine,
                binary,
                lite_profile_fallback: false,
                byob_agpl_external: false,
            });
        }

        if layout.config.engine.migration_policy == MigrationPolicy::RequireFullFromStart {
            return Err(SahasraError::InvalidConfig(format!(
                "enclave `{}` requires a full browser engine (`migration_policy = require_full_from_start`)",
                layout.config.enclave.name
            )));
        }

        if prior_lite_fallback
            && self.eco_routing_policy.allow_lite_chromium_fallback
            && let Ok(binary) = self.resolve_browser_binary(BrowserEngine::Chromium)
        {
            return Ok(ResolvedLaunchTarget {
                requested_engine: prior_requested_engine,
                resolved_engine: BrowserEngine::Chromium,
                binary,
                lite_profile_fallback: true,
                byob_agpl_external: false,
            });
        }

        let mut effective_enclave = layout.config.clone();
        if checkpoint.engine.engine_mode() == EngineMode::Eco {
            effective_enclave.engine.engine_mode = EngineMode::Eco;
            effective_enclave.engine.driver = checkpoint.engine;
        }
        let env = self.effective_eco_discovery_env();
        let resolved = resolve_eco_engine_target_with(
            &effective_enclave,
            InteractionMode::Headless,
            &EcoPageSignals::default(),
            &self.eco_routing_policy,
            &env,
        )?;
        Ok(ResolvedLaunchTarget {
            requested_engine: if prior_lite_fallback {
                prior_requested_engine
            } else {
                resolved.requested_engine
            },
            resolved_engine: resolved.resolved_engine,
            binary: resolved.binary,
            lite_profile_fallback: resolved.lite_profile_fallback,
            byob_agpl_external: resolved.byob_agpl_external,
        })
    }

    fn transition_hibernated_to_starting(
        &self,
        hand_id: &HandId,
        checkpoint: &HandCheckpoint,
        layout: &EnclaveLayout,
        target: &ResolvedLaunchTarget,
    ) -> SahasraResult<()> {
        let start_now = Utc::now();
        let (starting_summary, start_record) = if let Some(mut entry) = self.hands.get_mut(hand_id)
        {
            entry.requested_engine = target.requested_engine;
            entry.lite_profile_fallback = target.lite_profile_fallback;
            entry.byob_agpl_external = target.byob_agpl_external;
            let rec = entry
                .lifecycle
                .start(Some("session_resume".to_owned()), start_now)?;
            (entry.lifecycle.to_summary(), rec)
        } else {
            let mut lifecycle = HandLifecycle::new(
                hand_id.clone(),
                checkpoint.name.clone(),
                checkpoint.enclave.clone(),
                checkpoint.engine_mode,
                target.resolved_engine,
                layout.config.engine.interaction_mode,
                checkpoint.url.clone(),
            );
            if layout.config.engine.pin {
                lifecycle.set_pinned(true);
            }
            let rec = lifecycle.start(Some("session_resume".to_owned()), start_now)?;
            let summary = lifecycle.to_summary();
            self.hands.insert(
                hand_id.clone(),
                HandEntry {
                    lifecycle,
                    enclave_config: layout.config.clone(),
                    process: None,
                    requested_engine: target.requested_engine,
                    lite_profile_fallback: target.lite_profile_fallback,
                    byob_agpl_external: target.byob_agpl_external,
                },
            );
            (summary, rec)
        };

        self.emit_state_change(
            &starting_summary,
            start_record.from,
            start_record.to,
            start_record.reason,
            start_now,
        );
        Ok(())
    }

    async fn launch_and_attach_process(
        &self,
        hand_id: &HandId,
        layout: &EnclaveLayout,
        target: &ResolvedLaunchTarget,
        initial_url: Option<&str>,
        restore_checkpoint: Option<&HandCheckpoint>,
    ) -> SahasraResult<Arc<dyn ManagedBrowserProcess>> {
        let extra_args = self
            .net_hook
            .prepare_enclave_network(&layout.config)
            .await?;

        let mut spec = BrowserLaunchSpec::new(
            hand_id.clone(),
            target.binary.clone(),
            layout.profile_dir.clone(),
        )
        .with_engine(target.resolved_engine, target.lite_profile_fallback);
        spec.initial_url = initial_url.map(str::to_owned);
        spec.extra_args = extra_args;
        spec.grace_shutdown_timeout = self.grace_shutdown_timeout;

        let boxed_process = self.launcher.launch(&spec).await?;
        let process: Arc<dyn ManagedBrowserProcess> = Arc::from(boxed_process);

        if let Err(err) = self
            .driver_hook
            .on_attach(hand_id, process.cdp_endpoint(), initial_url)
            .await
        {
            let _ = process.terminate(self.grace_shutdown_timeout).await;
            return Err(err);
        }

        if let Some(checkpoint) = restore_checkpoint
            && let Err(err) = self
                .driver_hook
                .restore_checkpoint_state(hand_id, checkpoint)
                .await
        {
            let _ = self.driver_hook.on_detach(hand_id).await;
            let _ = process.terminate(self.grace_shutdown_timeout).await;
            return Err(err);
        }

        Ok(process)
    }

    async fn ensure_admission_capacity(
        &self,
        enclave_name: &str,
        estimated_ram_mb: u64,
    ) -> SahasraResult<OverflowTarget> {
        let max_ram_mb = self.ram_governor.config().max_ram_mb;
        let overflow_mode = self.global_config.overflow_mode;

        if overflow_mode == OverflowMode::CloudOnly {
            let pids = self.collect_live_pids();
            let used_mb = self.sample_and_sync_rss(&pids, Utc::now());
            let request = PlacementRequest {
                enclave: enclave_name.to_owned(),
                estimated_ram_mb,
                current_ram_mb: used_mb,
                max_ram_mb,
                mode: overflow_mode,
            };
            let target = self
                .overflow_scheduler
                .schedule(&self.entitlement_gate, &request)
                .await?;
            if target == OverflowTarget::Cloud {
                self.entitlement_gate
                    .require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Ok(target);
        }

        self.try_evict_for_concurrency_cap().await?;
        let mut pids = self.collect_live_pids();
        let mut used_mb = self.sample_and_sync_rss(&pids, Utc::now());

        if used_mb.saturating_add(estimated_ram_mb) > max_ram_mb {
            let needed_mb = used_mb
                .saturating_add(estimated_ram_mb)
                .saturating_sub(max_ram_mb);
            self.try_evict_for_ram(needed_mb).await?;
            pids = self.collect_live_pids();
            used_mb = self.sample_and_sync_rss(&pids, Utc::now());
        }

        let placement_request = PlacementRequest {
            enclave: enclave_name.to_owned(),
            estimated_ram_mb,
            current_ram_mb: used_mb,
            max_ram_mb,
            mode: overflow_mode,
        };
        let target = self
            .overflow_scheduler
            .schedule(&self.entitlement_gate, &placement_request)
            .await?;

        match target {
            OverflowTarget::Cloud => {
                self.entitlement_gate
                    .require(CommercialFeature::CloudHandPoolOverflow)?;
                Ok(OverflowTarget::Cloud)
            }
            OverflowTarget::Local => {
                if self.active_hand_count() >= self.global_config.max_concurrent_hands {
                    return Err(SahasraError::RamBudgetExceeded {
                        requested_mb: estimated_ram_mb,
                        used_mb,
                        limit_mb: max_ram_mb,
                    });
                }
                let _ = self
                    .ram_governor
                    .check_admission(&pids, Some(estimated_ram_mb))?;
                Ok(OverflowTarget::Local)
            }
        }
    }

    async fn try_evict_for_concurrency_cap(&self) -> SahasraResult<()> {
        while self.active_hand_count() >= self.global_config.max_concurrent_hands {
            let pids = self.collect_live_pids();
            let _ = self.sample_and_sync_rss(&pids, Utc::now());
            let candidates = self.collect_eviction_candidates();
            let evictions = RamGovernor::select_lru_evictions(&candidates, 1);
            let Some(victim) = evictions.first() else {
                break;
            };
            self.hibernate_hand(
                victim,
                Some("auto-hibernate to free concurrency slot".to_owned()),
            )
            .await?;
        }
        Ok(())
    }

    async fn try_evict_for_ram(&self, target_reclaim_mb: u64) -> SahasraResult<()> {
        if target_reclaim_mb == 0 {
            return Ok(());
        }
        let candidates = self.collect_eviction_candidates();
        let victims = RamGovernor::select_lru_evictions(&candidates, target_reclaim_mb);
        for victim in victims {
            self.hibernate_hand(
                &victim,
                Some(format!(
                    "auto-hibernate to reclaim {target_reclaim_mb} MiB for admission"
                )),
            )
            .await?;
        }
        Ok(())
    }

    fn effective_eco_discovery_env(&self) -> EcoDiscoveryEnv {
        self.eco_discovery_env.clone().unwrap_or_else(|| {
            EcoDiscoveryEnv::from_process(self.global_config.chromium_bin.as_deref())
        })
    }

    fn resolve_browser_binary(&self, engine: BrowserEngine) -> SahasraResult<PathBuf> {
        if let Some(override_path) = &self.browser_binary_override {
            return Ok(override_path.clone());
        }
        if let Some(env) = &self.eco_discovery_env {
            return match engine {
                BrowserEngine::Chromium => {
                    let discovered = discover_chromium_with(
                        env.chromium_bin_env.as_deref(),
                        env.chromium_bin_config.as_deref(),
                        &env.chromium_standard_candidates,
                        env.path_env.as_deref(),
                    )?;
                    Ok(discovered.path)
                }
                BrowserEngine::Obscura | BrowserEngine::Moli | BrowserEngine::Lightpanda => {
                    let discovered = discover_eco_binary_with(
                        engine,
                        env.env_override_for(engine),
                        env.path_env.as_deref(),
                    )?;
                    Ok(discovered.path)
                }
                BrowserEngine::Camoufox | BrowserEngine::NativeHttpEco => {
                    Err(SahasraError::BrowserNotFound(format!(
                        "no browser executable configured for engine `{engine}`"
                    )))
                }
            };
        }
        match engine {
            BrowserEngine::Chromium => {
                let discovered = discover_chromium(self.global_config.chromium_bin.as_deref())?;
                Ok(discovered.path)
            }
            BrowserEngine::Obscura | BrowserEngine::Moli | BrowserEngine::Lightpanda => {
                let discovered = discover_eco_binary(engine)?;
                Ok(discovered.path)
            }
            BrowserEngine::Camoufox | BrowserEngine::NativeHttpEco => {
                Err(SahasraError::BrowserNotFound(format!(
                    "no browser executable configured for engine `{engine}`"
                )))
            }
        }
    }

    fn allocate_hand_id(&self) -> HandId {
        let seq = self.next_hand_seq.fetch_add(1, Ordering::Relaxed);
        HandId::new(format!("h{seq}"))
    }

    fn collect_live_pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = self
            .hands
            .iter()
            .filter_map(|entry| {
                entry
                    .lifecycle
                    .state()
                    .is_live()
                    .then(|| entry.lifecycle.pid())
                    .flatten()
            })
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    fn sample_and_sync_rss(&self, pids: &[u32], now: DateTime<Utc>) -> u64 {
        if let Some(sampler) = &self.memory_sampler {
            let sample = sampler.sample(pids);
            self.apply_rss_sample(&sample.tracked_rss_mb, now);
            return sample.total_tracked_rss_mb;
        }
        match self.ram_governor.check_admission(pids, Some(0)) {
            Ok(used_mb) | Err(SahasraError::RamBudgetExceeded { used_mb, .. }) => used_mb,
            Err(_) => self
                .hands
                .iter()
                .filter(|entry| entry.lifecycle.state().is_live())
                .fold(0_u64, |acc, entry| {
                    acc.saturating_add(entry.lifecycle.rss_mb())
                }),
        }
    }

    fn apply_rss_sample(
        &self,
        tracked_rss_mb: &std::collections::BTreeMap<u32, u64>,
        now: DateTime<Utc>,
    ) {
        let updates: Vec<(HandId, u64)> = self
            .hands
            .iter()
            .filter_map(|entry| {
                let pid = entry.lifecycle.pid()?;
                tracked_rss_mb
                    .get(&pid)
                    .map(|&rss_mb| (entry.key().clone(), rss_mb))
            })
            .collect();

        for (hand_id, rss_mb) in updates {
            if let Some(mut entry) = self.hands.get_mut(&hand_id) {
                entry.lifecycle.set_rss_mb(rss_mb, now);
            }
        }
    }

    fn collect_eviction_candidates(&self) -> Vec<EvictionCandidate> {
        self.hands
            .iter()
            .map(|entry| {
                let hand_id = entry.key().clone();
                let in_takeover =
                    entry.lifecycle.is_in_takeover() || self.takeover.is_locked(&hand_id);
                EvictionCandidate {
                    hand_id,
                    state: entry.lifecycle.state(),
                    rss_mb: entry.lifecycle.rss_mb(),
                    last_active_at: entry.lifecycle.last_active_at(),
                    pinned: entry.lifecycle.is_pinned(),
                    in_takeover,
                }
            })
            .collect()
    }

    async fn mark_hand_failed(&self, hand_id: &HandId, failure_reason: String) {
        let now = Utc::now();
        let outcome = {
            let Some(mut entry) = self.hands.get_mut(hand_id) else {
                return;
            };
            match entry.lifecycle.fail(failure_reason, now) {
                Ok(rec) => {
                    entry.process = None;
                    Some((entry.lifecycle.to_summary(), rec))
                }
                Err(_) => None,
            }
        };

        if let Some((summary, record)) = outcome {
            let _ = self.vault_hook.persist_hand_summary(&summary).await;
            self.emit_state_change(&summary, record.from, record.to, record.reason, now);
        }
    }

    fn emit_state_change(
        &self,
        summary: &HandSummary,
        from: HandState,
        to: HandState,
        reason: Option<String>,
        timestamp: DateTime<Utc>,
    ) {
        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: summary.hand_id.clone(),
            from,
            to,
            interaction_mode: summary.interaction_mode,
            url: summary.url.clone(),
            rss_mb: summary.rss_mb,
            reason,
            timestamp,
        });
    }

    fn emit_event(&self, event: DaemonEvent) {
        let _ = self.events_tx.send(event);
    }

    async fn record_audit(
        &self,
        enclave: &str,
        hand_id: Option<HandId>,
        actor: &str,
        action: &str,
        outcome: &str,
        metadata: serde_json::Value,
    ) -> SahasraResult<()> {
        let record = AuditRecord::new(enclave, hand_id, actor, action, outcome, metadata);
        self.audit_sink.record(&record).await?;
        self.emit_event(DaemonEvent::AuditLogged { record });
        Ok(())
    }
}

fn resolve_browser_engine(
    requested_mode: EngineMode,
    enclave: &EnclaveConfig,
) -> SahasraResult<BrowserEngine> {
    if requested_mode == EngineMode::Eco
        && enclave.engine.migration_policy == MigrationPolicy::RequireFullFromStart
    {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave `{}` requires a full browser engine (`migration_policy = require_full_from_start`)",
            enclave.enclave.name
        )));
    }
    if enclave.engine.driver.engine_mode() == requested_mode {
        return Ok(enclave.engine.driver);
    }
    match requested_mode {
        EngineMode::Full => Ok(BrowserEngine::Chromium),
        EngineMode::Eco => Ok(BrowserEngine::Obscura),
    }
}

fn build_hibernate_checkpoint(
    hand_id: &HandId,
    snapshot: HibernateSnapshot,
    driver_state: DriverCheckpointState,
    reason: Option<&str>,
    now: DateTime<Utc>,
) -> HandCheckpoint {
    let mut metadata = driver_state.metadata;
    if let Some(reason_text) = reason {
        metadata
            .entry("reason".to_owned())
            .or_insert_with(|| reason_text.to_owned());
    }
    if snapshot.engine_mode == EngineMode::Eco
        || snapshot.lite_profile_fallback
        || snapshot.byob_agpl_external
    {
        metadata
            .entry("requested_engine".to_owned())
            .or_insert_with(|| snapshot.requested_engine.as_str().to_owned());
        metadata
            .entry("lite_profile_fallback".to_owned())
            .or_insert_with(|| snapshot.lite_profile_fallback.to_string());
        metadata
            .entry("byob_agpl_external".to_owned())
            .or_insert_with(|| snapshot.byob_agpl_external.to_string());
    }

    HandCheckpoint::new(
        hand_id.clone(),
        snapshot.name,
        snapshot.enclave,
        snapshot.engine_mode,
        snapshot.engine,
        now,
    )
    .with_url(driver_state.url.or(snapshot.url))
    .with_title(driver_state.title.or(snapshot.title))
    .with_snapshot_rev(snapshot.snapshot_rev)
    .with_cookies_manifest(driver_state.cookies_manifest)
    .with_storage_manifest(driver_state.storage_manifest)
    .with_metadata(metadata)
}

fn parse_browser_engine(raw: &str) -> Option<BrowserEngine> {
    match raw {
        "chromium" => Some(BrowserEngine::Chromium),
        "native_http_eco" => Some(BrowserEngine::NativeHttpEco),
        "obscura" => Some(BrowserEngine::Obscura),
        "moli" => Some(BrowserEngine::Moli),
        "lightpanda" => Some(BrowserEngine::Lightpanda),
        "camoufox" => Some(BrowserEngine::Camoufox),
        _ => None,
    }
}

fn max_mb_strictly_below_pct(limit_mb: u64, threshold_pct: u8) -> u64 {
    let numerator = u128::from(limit_mb) * u128::from(threshold_pct);
    if numerator == 0 {
        return 0;
    }
    u64::try_from((numerator - 1) / 100).unwrap_or(u64::MAX)
}
