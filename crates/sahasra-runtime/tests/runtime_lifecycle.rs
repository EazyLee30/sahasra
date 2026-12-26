//! End-to-end integration tests for `sahasra-runtime` covering Hand lifecycle,
//! zero-restart takeover, crash reconciliation, RAM governor hysteresis/eviction,
//! admission control, Open-Core overflow gating, Enclave isolation, and clean shutdown.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sahasra_core::{
    AuthContext, CallerSource, CommercialFeature, CreateHandRequest, DaemonEvent, Edition,
    EnclaveConfig, EnclavePolicyMode, EngineMode, EntitlementGate, ErrorCode, GlobalConfig, HandId,
    HandState, HandSummary, InteractionMode, LicenseClaims, OverflowMode, OverflowScheduler,
    OverflowTarget, PlacementRequest, SahasraPaths, SahasraResult,
};
use sahasra_runtime::{
    CookieManifestEntry, DriverCheckpointState, EnclaveManager, FakeMemorySampler,
    FakeProcessLauncher, HandCheckpoint, PauseReason, QueuedAgentCommand, RamGovernorConfig,
    RamWatermark, RuntimeDriverHook, RuntimeNetHook, RuntimeSupervisor, RuntimeVaultHook,
    StorageOriginManifest, TakeoverToken,
};
use tempfile::{TempDir, tempdir};
use tokio::sync::broadcast;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct RecordingDriverState {
    attached: Vec<(HandId, Option<String>, Option<String>)>,
    detached: Vec<HandId>,
    restored: Vec<HandCheckpoint>,
    refreshed: Vec<HandId>,
    capture_override: BTreeMap<HandId, DriverCheckpointState>,
    refresh_url_override: BTreeMap<HandId, String>,
}

#[derive(Debug, Clone, Default)]
struct RecordingDriverHook {
    state: Arc<Mutex<RecordingDriverState>>,
}

impl RecordingDriverHook {
    fn set_capture_state(&self, hand_id: HandId, checkpoint_state: DriverCheckpointState) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.capture_override.insert(hand_id, checkpoint_state);
    }

    fn set_refresh_url(&self, hand_id: HandId, url: impl Into<String>) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.refresh_url_override.insert(hand_id, url.into());
    }

    fn restored_checkpoints(&self) -> Vec<HandCheckpoint> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .restored
            .clone()
    }

    fn attached_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .attached
            .len()
    }

    fn detached_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .detached
            .len()
    }
}

#[async_trait]
impl RuntimeDriverHook for RecordingDriverHook {
    async fn on_attach(
        &self,
        hand_id: &HandId,
        cdp_endpoint: Option<&str>,
        initial_url: Option<&str>,
    ) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.attached.push((
            hand_id.clone(),
            cdp_endpoint.map(str::to_owned),
            initial_url.map(str::to_owned),
        ));
        Ok(())
    }

    async fn on_detach(&self, hand_id: &HandId) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.detached.push(hand_id.clone());
        Ok(())
    }

    async fn capture_checkpoint_state(
        &self,
        hand_id: &HandId,
    ) -> SahasraResult<DriverCheckpointState> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(guard
            .capture_override
            .get(hand_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn restore_checkpoint_state(
        &self,
        _hand_id: &HandId,
        checkpoint: &HandCheckpoint,
    ) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.restored.push(checkpoint.clone());
        Ok(())
    }

    async fn refresh_snapshot_rev(&self, hand_id: &HandId) -> SahasraResult<Option<String>> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.refreshed.push(hand_id.clone());
        Ok(guard.refresh_url_override.get(hand_id).cloned())
    }
}

#[derive(Debug, Default)]
struct RecordingVaultState {
    persisted: Vec<HandSummary>,
    checkpoints_saved: Vec<(HandId, PathBuf)>,
    closed: Vec<HandId>,
}

#[derive(Debug, Clone, Default)]
struct RecordingVaultHook {
    state: Arc<Mutex<RecordingVaultState>>,
}

impl RecordingVaultHook {
    fn persisted_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .persisted
            .len()
    }

    fn checkpoints_saved(&self) -> Vec<(HandId, PathBuf)> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .checkpoints_saved
            .clone()
    }

    fn closed_hands(&self) -> Vec<HandId> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
            .clone()
    }
}

#[async_trait]
impl RuntimeVaultHook for RecordingVaultHook {
    async fn persist_hand_summary(&self, summary: &HandSummary) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.persisted.push(summary.clone());
        Ok(())
    }

    async fn record_checkpoint_saved(
        &self,
        hand_id: &HandId,
        checkpoint_path: &Path,
    ) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .checkpoints_saved
            .push((hand_id.clone(), checkpoint_path.to_path_buf()));
        Ok(())
    }

    async fn record_hand_closed(&self, hand_id: &HandId) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed.push(hand_id.clone());
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RecordingNetState {
    prepared: Vec<String>,
    released: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct RecordingNetHook {
    state: Arc<Mutex<RecordingNetState>>,
}

impl RecordingNetHook {
    fn prepared_enclaves(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .prepared
            .clone()
    }

    fn released_enclaves(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .released
            .clone()
    }
}

#[async_trait]
impl RuntimeNetHook for RecordingNetHook {
    async fn prepare_enclave_network(&self, enclave: &EnclaveConfig) -> SahasraResult<Vec<String>> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.prepared.push(enclave.enclave.name.clone());
        Ok(vec![format!("--sahasra-enclave={}", enclave.enclave.name)])
    }

    async fn release_enclave_network(&self, enclave_name: &str) -> SahasraResult<()> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.released.push(enclave_name.to_owned());
        Ok(())
    }
}

#[derive(Debug, Default)]
struct CloudBurstOverflowScheduler;

#[async_trait]
impl OverflowScheduler for CloudBurstOverflowScheduler {
    async fn schedule(
        &self,
        gate: &EntitlementGate,
        request: &PlacementRequest,
    ) -> SahasraResult<OverflowTarget> {
        let projected = request
            .current_ram_mb
            .saturating_add(request.estimated_ram_mb);
        if request.mode == OverflowMode::CloudOnly || projected > request.max_ram_mb {
            gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            return Ok(OverflowTarget::Cloud);
        }
        Ok(OverflowTarget::Local)
    }
}

#[derive(Debug)]
struct TestHarness {
    _tmp: TempDir,
    supervisor: RuntimeSupervisor,
    launcher: Arc<FakeProcessLauncher>,
    sampler: Arc<FakeMemorySampler>,
    driver: Arc<RecordingDriverHook>,
    vault: Arc<RecordingVaultHook>,
    net: Arc<RecordingNetHook>,
}

fn drain_events(rx: &mut broadcast::Receiver<DaemonEvent>) -> Vec<DaemonEvent> {
    let mut events = Vec::new();
    while let Ok(evt) = rx.try_recv() {
        events.push(evt);
    }
    events
}

fn make_request(name: &str, enclave: &str, url: Option<&str>) -> CreateHandRequest {
    CreateHandRequest {
        name: name.to_owned(),
        enclave: enclave.to_owned(),
        url: url.map(str::to_owned),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    }
}

fn sample_driver_checkpoint_state() -> DriverCheckpointState {
    let mut metadata = BTreeMap::new();
    metadata.insert("tab_group".to_owned(), "finance".to_owned());
    DriverCheckpointState {
        url: Some("https://example.com/dashboard".to_owned()),
        title: Some("Dashboard".to_owned()),
        cookies_manifest: vec![CookieManifestEntry {
            domain: "example.com".to_owned(),
            name: "sid".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: true,
            expires_at: None,
        }],
        storage_manifest: vec![StorageOriginManifest {
            origin: "https://example.com".to_owned(),
            local_storage_keys: vec!["theme".to_owned()],
            session_storage_keys: vec!["draft_id".to_owned()],
        }],
        metadata,
    }
}

fn build_harness(
    global_config: GlobalConfig,
    ram_config: RamGovernorConfig,
) -> Result<TestHarness, Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let paths = SahasraPaths::from_home(tmp.path().join(".sahasra"));
    let launcher = Arc::new(FakeProcessLauncher::new());
    let sampler = Arc::new(FakeMemorySampler::new());
    let driver = Arc::new(RecordingDriverHook::default());
    let vault = Arc::new(RecordingVaultHook::default());
    let net = Arc::new(RecordingNetHook::default());

    let supervisor = RuntimeSupervisor::builder(global_config, paths)
        .with_ram_governor_config(ram_config)
        .with_memory_sampler(Arc::clone(&sampler) as Arc<dyn sahasra_runtime::MemorySampler>)
        .with_process_launcher(Arc::clone(&launcher) as Arc<dyn sahasra_runtime::ProcessLauncher>)
        .with_driver_hook(Arc::clone(&driver) as Arc<dyn RuntimeDriverHook>)
        .with_vault_hook(Arc::clone(&vault) as Arc<dyn RuntimeVaultHook>)
        .with_net_hook(Arc::clone(&net) as Arc<dyn RuntimeNetHook>)
        .with_browser_binary_override("/fake/chromium")
        .with_grace_shutdown_timeout(Duration::from_millis(50))
        .build()?;

    Ok(TestHarness {
        _tmp: tmp,
        supervisor,
        launcher,
        sampler,
        driver,
        vault,
        net,
    })
}

fn assert_full_lifecycle_events(events: &[DaemonEvent]) {
    let state_edges: Vec<(HandState, HandState)> = events
        .iter()
        .filter_map(|evt| match evt {
            DaemonEvent::HandStateChanged { from, to, .. } => Some((*from, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(
        state_edges,
        vec![
            (HandState::Created, HandState::Starting),
            (HandState::Starting, HandState::Running),
            (HandState::Running, HandState::Paused),
            (HandState::Paused, HandState::Running),
            (HandState::Running, HandState::Hibernated),
            (HandState::Hibernated, HandState::Starting),
            (HandState::Starting, HandState::Running),
            (HandState::Running, HandState::Closed),
        ]
    );
    assert!(
        events
            .iter()
            .any(|evt| matches!(evt, DaemonEvent::TakeoverRequested { .. }))
    );
    assert!(
        events
            .iter()
            .any(|evt| matches!(evt, DaemonEvent::AuditLogged { .. }))
    );
}

#[tokio::test]
async fn full_hand_lifecycle_events_zero_restart_takeover_and_session_resume() -> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let auth = AuthContext::local_community("local-user");
    let mut events_rx = harness.supervisor.subscribe_events();

    let mut req = make_request("research", "default", Some("https://example.com"));
    req.interaction_mode = InteractionMode::Observe;
    let created = harness
        .supervisor
        .create_hand(&auth, CallerSource::HumanLocal, req)
        .await?;
    let hand_id = created.hand_id.clone();
    assert_eq!(created.state, HandState::Running);
    assert_eq!(created.interaction_mode, InteractionMode::Observe);
    assert_eq!(created.pid, Some(40_000));
    assert_eq!(harness.supervisor.active_hand_count(), 1);
    assert_eq!(harness.driver.attached_count(), 1);
    assert_eq!(harness.net.prepared_enclaves(), vec!["default"]);

    // Running -> Paused(Takeover) with ZERO-RESTART PID preservation
    let (paused, lease) = harness
        .supervisor
        .acquire_takeover(&hand_id, "alice", Some("solve MFA".to_owned()), false)
        .await?;
    assert_eq!(paused.state, HandState::Paused);
    assert_eq!(paused.interaction_mode, InteractionMode::Takeover);
    assert_eq!(paused.pid, created.pid);
    assert_eq!(harness.launcher.launched_specs().len(), 1);

    // Paused(Takeover) -> Running (restores Observe, bumps snapshot_rev, refreshes URL)
    harness
        .driver
        .set_refresh_url(hand_id.clone(), "https://example.com/dashboard");
    let (resumed, release) = harness
        .supervisor
        .resume_hand(
            &hand_id,
            Some(&lease.token),
            "alice",
            Some("MFA completed".to_owned()),
            true,
        )
        .await?;
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.interaction_mode, InteractionMode::Observe);
    assert_eq!(resumed.pid, created.pid);
    assert_eq!(resumed.snapshot_rev, 1);
    assert_eq!(
        resumed.url.as_deref(),
        Some("https://example.com/dashboard")
    );
    let Some(release) = release else {
        panic!("expected TakeoverReleaseResult when resuming takeover");
    };
    assert_eq!(release.human_note.as_deref(), Some("MFA completed"));

    // Running -> Hibernated (persists cookie & storage manifests, terminates process, RSS=0, PID=None)
    harness
        .driver
        .set_capture_state(hand_id.clone(), sample_driver_checkpoint_state());
    let (hibernated, checkpoint_path) = harness
        .supervisor
        .hibernate_hand(&hand_id, Some("idle timeout".to_owned()))
        .await?;
    assert_eq!(hibernated.state, HandState::Hibernated);
    assert_eq!(hibernated.pid, None);
    assert_eq!(hibernated.rss_mb, 0);
    assert!(checkpoint_path.is_file());
    assert!(harness.launcher.is_terminated(40_000));
    assert_eq!(harness.supervisor.active_hand_count(), 0);
    assert_eq!(harness.vault.checkpoints_saved().len(), 1);

    // Hibernated -> Starting -> Running (Session Resume restores checkpoint on a fresh PID)
    let (restored, resume_release) = harness
        .supervisor
        .resume_hand(&hand_id, None, "supervisor", None, true)
        .await?;
    assert!(resume_release.is_none());
    assert_eq!(restored.state, HandState::Running);
    assert_eq!(restored.interaction_mode, InteractionMode::Observe);
    assert_eq!(restored.pid, Some(40_001));
    assert_eq!(restored.title.as_deref(), Some("Dashboard"));
    assert_eq!(restored.snapshot_rev, 2);
    assert_eq!(harness.driver.restored_checkpoints().len(), 1);
    assert_eq!(
        harness.driver.restored_checkpoints()[0].cookies_manifest[0].name,
        "sid"
    );

    // Running -> Closed (terminates fresh process, deletes checkpoint, releases enclave network)
    let closed = harness
        .supervisor
        .close_hand(&hand_id, Some("task finished".to_owned()))
        .await?;
    assert_eq!(closed.state, HandState::Closed);
    assert_eq!(closed.pid, None);
    assert_eq!(closed.rss_mb, 0);
    assert!(harness.launcher.is_terminated(40_001));
    assert!(
        !harness
            .supervisor
            .hibernation_manager()
            .has_checkpoint(&hand_id)?
    );
    assert_eq!(harness.vault.closed_hands(), vec![hand_id.clone()]);
    assert_eq!(harness.net.released_enclaves(), vec!["default"]);
    assert!(harness.driver.detached_count() >= 2);
    assert!(harness.vault.persisted_count() >= 5);

    let events = drain_events(&mut events_rx);
    assert_full_lifecycle_events(&events);
    Ok(())
}

#[tokio::test]
async fn takeover_contention_force_preemption_token_validation_and_fifo_queue() -> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let sup = &harness.supervisor;
    let auth = AuthContext::local_community("local-user");

    let hand = sup
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("checkout", "default", Some("https://shop.example.com")),
        )
        .await?;
    let hand_id = hand.hand_id;

    let observed = sup
        .set_interaction_mode(&hand_id, InteractionMode::Observe)
        .await?;
    assert_eq!(observed.interaction_mode, InteractionMode::Observe);
    let Err(mode_err) = sup
        .set_interaction_mode(&hand_id, InteractionMode::Takeover)
        .await
    else {
        panic!("set_interaction_mode(Takeover) must be rejected");
    };
    assert_eq!(mode_err.code(), ErrorCode::PolicyDenied);

    let (paused_a, lease_a) = sup
        .acquire_takeover(&hand_id, "operator-a", Some("captcha".to_owned()), false)
        .await?;
    assert_eq!(paused_a.state, HandState::Paused);
    assert_eq!(paused_a.interaction_mode, InteractionMode::Takeover);

    let Err(guard_err) = sup.guard_agent_action(&hand_id) else {
        panic!("agent action must be blocked during takeover");
    };
    assert_eq!(guard_err.code(), ErrorCode::PolicyDenied);
    assert!(guard_err.to_string().contains("HAND_IN_TAKEOVER"));

    let t0 = Utc::now();
    let cmd1 = QueuedAgentCommand::new("c1", "claude", "click @h1:e3", t0);
    let cmd2 = QueuedAgentCommand::new(
        "c2",
        "claude",
        "type @h1:e7",
        t0 + ChronoDuration::seconds(1),
    );
    assert_eq!(sup.enqueue_frozen_command(&hand_id, cmd1.clone())?, 1);
    assert_eq!(sup.enqueue_frozen_command(&hand_id, cmd2.clone())?, 2);

    // Non-force contention fails naming active holder; force preemption preserves queue
    let Err(contention) = sup
        .acquire_takeover(&hand_id, "operator-b", None, false)
        .await
    else {
        panic!("non-force duplicate takeover must fail");
    };
    assert_eq!(contention.code(), ErrorCode::PolicyDenied);
    assert!(contention.to_string().contains("operator-a"));

    let (paused_b, lease_b) = sup
        .acquire_takeover(
            &hand_id,
            "operator-b",
            Some("urgent override".to_owned()),
            true,
        )
        .await?;
    assert_eq!(paused_b.pid, hand.pid);
    assert_ne!(lease_b.token, lease_a.token);
    assert_eq!(lease_b.preempted_owner.as_deref(), Some("operator-a"));

    for bad_token in [&lease_a.token, &TakeoverToken::new("tk_invalid")] {
        let Err(err) = sup
            .resume_hand(&hand_id, Some(bad_token), "operator-b", None, true)
            .await
        else {
            panic!("invalid or preempted token must fail on resume");
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
    }

    let (resumed, release_opt) = sup
        .resume_hand(
            &hand_id,
            Some(&lease_b.token),
            "operator-b",
            Some("solved captcha and confirmed shipping".to_owned()),
            true,
        )
        .await?;
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.interaction_mode, InteractionMode::Observe);
    assert_eq!(resumed.snapshot_rev, 1);
    let Some(release) = release_opt else {
        panic!("expected TakeoverReleaseResult");
    };
    assert_eq!(release.unfrozen_commands, vec![cmd1, cmd2]);
    assert_eq!(
        release.human_note.as_deref(),
        Some("solved captcha and confirmed shipping")
    );
    sup.guard_agent_action(&hand_id)?;
    Ok(())
}

#[tokio::test]
async fn eco_engine_denies_takeover_but_allows_approval_pause() -> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let auth = AuthContext::local_community("local-user");

    let eco_hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            CreateHandRequest {
                name: "eco-worker".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await?;

    let Err(eco_err) = harness
        .supervisor
        .acquire_takeover(&eco_hand.hand_id, "operator-b", None, false)
        .await
    else {
        panic!("eco engine must reject zero-restart takeover");
    };
    assert_eq!(eco_err.code(), ErrorCode::PolicyDenied);

    let approval_paused = harness
        .supervisor
        .pause_hand(
            &eco_hand.hand_id,
            PauseReason::Approval,
            Some("supervised gate".to_owned()),
        )
        .await?;
    assert_eq!(approval_paused.state, HandState::Paused);
    assert!(
        harness
            .supervisor
            .guard_agent_action(&eco_hand.hand_id)
            .is_err()
    );

    let (resumed, release) = harness
        .supervisor
        .resume_hand(&eco_hand.hand_id, None, "operator-b", None, false)
        .await?;
    assert!(release.is_none());
    assert_eq!(resumed.state, HandState::Running);
    harness.supervisor.guard_agent_action(&eco_hand.hand_id)?;

    Ok(())
}

#[tokio::test]
async fn process_crash_during_takeover_auto_releases_lock_and_launch_failure_marks_failed()
-> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let auth = AuthContext::local_community("local-user");
    let mut events_rx = harness.supervisor.subscribe_events();

    // Launch failure transitions Starting -> Failed and emits HandStateChanged
    harness.launcher.fail_next_launch("simulated spawn error");
    let Err(launch_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("doomed", "default", None),
        )
        .await
    else {
        panic!("expected launch failure");
    };
    assert!(launch_err.to_string().contains("simulated spawn error"));
    let failed_hands = harness.supervisor.list_hands(CallerSource::HumanLocal);
    assert_eq!(failed_hands.len(), 1);
    assert_eq!(failed_hands[0].state, HandState::Failed);
    let _ = drain_events(&mut events_rx);

    // Create healthy hand, enter takeover, enqueue frozen command, then crash its PID
    let hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("banking-flow", "default", Some("https://app.example.com")),
        )
        .await?;
    let hand_id = hand.hand_id.clone();
    let Some(pid) = hand.pid else {
        panic!("expected live PID");
    };

    let (_paused, _lease) = harness
        .supervisor
        .acquire_takeover(&hand_id, "alice", Some("2FA".to_owned()), false)
        .await?;
    harness.supervisor.enqueue_frozen_command(
        &hand_id,
        QueuedAgentCommand::new("c-crash", "agent", "click", Utc::now()),
    )?;
    assert!(
        harness
            .supervisor
            .takeover_coordinator()
            .is_locked(&hand_id)
    );
    let _ = drain_events(&mut events_rx);

    // Simulate OS crash (SIGKILL / exit 137)
    assert!(harness.launcher.simulate_crash(pid, 137));
    let crashed = harness.supervisor.reconcile_crashes().await?;
    assert_eq!(crashed, vec![hand_id.clone()]);

    // Lock auto-released (no deadlock), hand transitioned to Failed, PID cleared
    assert!(
        !harness
            .supervisor
            .takeover_coordinator()
            .is_locked(&hand_id)
    );
    assert_eq!(harness.supervisor.takeover_coordinator().active_count(), 0);
    let failed_summary = harness
        .supervisor
        .get_hand(CallerSource::HumanLocal, &hand_id)?;
    assert_eq!(failed_summary.state, HandState::Failed);
    assert_eq!(failed_summary.pid, None);
    assert_eq!(failed_summary.rss_mb, 0);

    let crash_events = drain_events(&mut events_rx);
    assert!(crash_events.iter().any(|evt| matches!(
        evt,
        DaemonEvent::HandStateChanged {
            hand_id: id,
            from: HandState::Paused,
            to: HandState::Failed,
            ..
        } if id == &hand_id
    )));

    let closed = harness.supervisor.close_hand(&hand_id, None).await?;
    assert_eq!(closed.state, HandState::Closed);

    Ok(())
}

struct FourTierHands {
    pinned: HandSummary,
    takeover: HandSummary,
    old_idle: HandSummary,
    new_idle: HandSummary,
    pids: [u32; 4],
}

async fn setup_four_tier_ram_hands(
    supervisor: &RuntimeSupervisor,
    auth: &AuthContext,
) -> Result<FourTierHands, Box<dyn std::error::Error>> {
    let pinned = supervisor
        .create_hand(
            auth,
            CallerSource::HumanLocal,
            make_request("pinned", "default", Some("https://pinned.example.com")),
        )
        .await?;
    let takeover = supervisor
        .create_hand(
            auth,
            CallerSource::HumanLocal,
            make_request("takeover", "default", Some("https://takeover.example.com")),
        )
        .await?;
    let old_idle = supervisor
        .create_hand(
            auth,
            CallerSource::HumanLocal,
            make_request("old-idle", "default", Some("https://old.example.com")),
        )
        .await?;
    let new_idle = supervisor
        .create_hand(
            auth,
            CallerSource::HumanLocal,
            make_request("new-idle", "default", Some("https://new.example.com")),
        )
        .await?;

    let (Some(p0), Some(p1), Some(p2), Some(p3)) =
        (pinned.pid, takeover.pid, old_idle.pid, new_idle.pid)
    else {
        panic!("expected all four hands to have live PIDs");
    };

    supervisor.set_hand_pinned(&pinned.hand_id, true)?;
    let _ = supervisor
        .acquire_takeover(
            &takeover.hand_id,
            "alice",
            Some("active login".to_owned()),
            false,
        )
        .await?;

    let base = Utc::now();
    supervisor.touch_hand_activity_at(&pinned.hand_id, base - ChronoDuration::minutes(40))?;
    supervisor.touch_hand_activity_at(&takeover.hand_id, base - ChronoDuration::minutes(30))?;
    supervisor.touch_hand_activity_at(&old_idle.hand_id, base - ChronoDuration::minutes(20))?;
    supervisor.touch_hand_activity_at(&new_idle.hand_id, base - ChronoDuration::minutes(1))?;

    Ok(FourTierHands {
        pinned,
        takeover,
        old_idle,
        new_idle,
        pids: [p0, p1, p2, p3],
    })
}

fn assert_post_eviction_states(harness: &TestHarness, hands: &FourTierHands) -> TestResult {
    let sup = &harness.supervisor;
    assert_eq!(
        sup.get_hand(CallerSource::HumanLocal, &hands.pinned.hand_id)?
            .state,
        HandState::Running
    );
    assert_eq!(
        sup.get_hand(CallerSource::HumanLocal, &hands.takeover.hand_id)?
            .state,
        HandState::Paused
    );
    assert_eq!(
        sup.get_hand(CallerSource::HumanLocal, &hands.new_idle.hand_id)?
            .state,
        HandState::Running
    );
    let evicted = sup.get_hand(CallerSource::HumanLocal, &hands.old_idle.hand_id)?;
    assert_eq!(evicted.state, HandState::Hibernated);
    assert_eq!(evicted.pid, None);
    assert_eq!(evicted.rss_mb, 0);
    assert!(harness.launcher.is_terminated(hands.pids[2]));
    assert!(
        sup.hibernation_manager()
            .has_checkpoint(&hands.old_idle.hand_id)?
    );
    Ok(())
}

#[tokio::test]
async fn ram_governor_watermarks_hysteresis_and_lru_auto_hibernation_protects_pinned_and_takeover()
-> TestResult {
    let global = GlobalConfig {
        max_ram_mb: 1000,
        max_concurrent_hands: 8,
        ..GlobalConfig::default()
    };
    let ram_cfg = RamGovernorConfig {
        max_ram_mb: 1000,
        warn_threshold_pct: 75,
        critical_threshold_pct: 85,
        hysteresis_pct: 5,
        estimated_hand_ram_mb: 100,
    };
    let harness = build_harness(global, ram_cfg)?;
    let sup = &harness.supervisor;
    let auth = AuthContext::local_community("local-user");
    let mut events_rx = sup.subscribe_events();
    let hands = setup_four_tier_ram_hands(sup, &auth).await?;
    let [pid_pinned, pid_takeover, pid_old, pid_new] = hands.pids;

    // 1. <75% (700 MiB) -> Normal, no pressure warning
    harness.sampler.set_pid_rss(pid_pinned, 200);
    harness.sampler.set_pid_rss(pid_takeover, 200);
    harness.sampler.set_pid_rss(pid_old, 150);
    harness.sampler.set_pid_rss(pid_new, 150);
    let _ = drain_events(&mut events_rx);
    let a_norm = sup.evaluate_ram_and_enforce().await?;
    assert_eq!(a_norm.watermark, RamWatermark::Normal);
    assert_eq!(a_norm.used_mb, 700);
    assert!(
        !drain_events(&mut events_rx)
            .iter()
            .any(|evt| matches!(evt, DaemonEvent::RamPressureWarning { .. }))
    );

    // 2. 75-84% (800 MiB) -> Warn, emits RamPressureWarning, no auto-hibernation
    harness.sampler.set_pid_rss(pid_old, 250);
    let a_warn = sup.evaluate_ram_and_enforce().await?;
    assert_eq!(a_warn.watermark, RamWatermark::Warn);
    assert!(drain_events(&mut events_rx).iter().any(|evt| matches!(
        evt,
        DaemonEvent::RamPressureWarning { watermark, .. } if watermark == "warn"
    )));
    assert_eq!(sup.active_hand_count(), 4);

    // 3. Hysteresis: 720 MiB (72%, >= 70% warn_exit) stays Warn
    harness.sampler.set_pid_rss(pid_old, 170);
    assert_eq!(
        sup.evaluate_ram_and_enforce().await?.watermark,
        RamWatermark::Warn
    );
    let _ = drain_events(&mut events_rx);

    // 4. >=85% (900 MiB) -> Critical: auto-hibernates old_idle only, protects pinned & takeover
    harness.sampler.set_pid_rss(pid_old, 250);
    harness.sampler.set_pid_rss(pid_new, 250);
    let a_crit = sup.evaluate_ram_and_enforce().await?;
    assert_eq!(a_crit.watermark, RamWatermark::Critical);
    assert_eq!(
        a_crit.recommended_evictions,
        vec![hands.old_idle.hand_id.clone()]
    );
    assert!(drain_events(&mut events_rx).iter().any(|evt| matches!(
        evt,
        DaemonEvent::RamPressureWarning {
            watermark,
            affected_hands,
            ..
        } if watermark == "critical" && affected_hands == &vec![hands.old_idle.hand_id.clone()]
    )));
    assert_post_eviction_states(&harness, &hands)?;

    // Live RSS is now 650 MiB (<70% warn_exit) -> cleanly returns to Normal
    let a_recovered = sup.evaluate_ram_and_enforce().await?;
    assert_eq!(a_recovered.used_mb, 650);
    assert_eq!(a_recovered.watermark, RamWatermark::Normal);

    // Restore evicted hand from disk checkpoint
    let (resumed, _) = sup
        .resume_hand(&hands.old_idle.hand_id, None, "user", None, false)
        .await?;
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.url.as_deref(), Some("https://old.example.com"));
    assert!(resumed.pid.is_some());
    Ok(())
}

#[tokio::test]
async fn admission_control_enforces_concurrency_cap_and_ram_budget_with_lru_eviction() -> TestResult
{
    let auth = AuthContext::local_community("local-user");
    let global_cap = GlobalConfig {
        max_ram_mb: 1000,
        max_concurrent_hands: 2,
        ..GlobalConfig::default()
    };
    let ram_cap = RamGovernorConfig {
        max_ram_mb: 1000,
        estimated_hand_ram_mb: 200,
        ..RamGovernorConfig::default()
    };
    let harness = build_harness(global_cap, ram_cap)?;

    let h1 = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("h-one", "default", None),
        )
        .await?;
    let h2 = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("h-two", "default", None),
        )
        .await?;
    let t0 = Utc::now();
    harness
        .supervisor
        .touch_hand_activity_at(&h1.hand_id, t0 - ChronoDuration::minutes(10))?;
    harness
        .supervisor
        .touch_hand_activity_at(&h2.hand_id, t0 - ChronoDuration::minutes(1))?;

    // Pin both -> 3rd hand cannot evict and fails with RamBudgetExceeded
    harness.supervisor.set_hand_pinned(&h1.hand_id, true)?;
    harness.supervisor.set_hand_pinned(&h2.hand_id, true)?;
    let Err(cap_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("h-three", "default", None),
        )
        .await
    else {
        panic!("expected RamBudgetExceeded when max_concurrent_hands saturated by pinned hands");
    };
    assert_eq!(cap_err.code(), ErrorCode::RamBudgetExceeded);

    // Unpin oldest (h1) -> 3rd hand auto-hibernates h1 and succeeds
    harness.supervisor.set_hand_pinned(&h1.hand_id, false)?;
    let h3 = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("h-three", "default", None),
        )
        .await?;
    assert_eq!(h3.state, HandState::Running);
    assert_eq!(
        harness
            .supervisor
            .get_hand(CallerSource::HumanLocal, &h1.hand_id)?
            .state,
        HandState::Hibernated
    );
    assert_eq!(harness.supervisor.active_hand_count(), 2);

    // Saturate RAM with pinned hands -> admission fails with RamBudgetExceeded
    harness.supervisor.set_hand_pinned(&h3.hand_id, true)?;
    if let (Some(pid2), Some(pid3)) = (h2.pid, h3.pid) {
        harness.sampler.set_pid_rss(pid2, 450);
        harness.sampler.set_pid_rss(pid3, 450);
    }
    let Err(ram_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("h-four", "default", None),
        )
        .await
    else {
        panic!("expected RamBudgetExceeded under saturated RAM");
    };
    assert_eq!(ram_err.code(), ErrorCode::RamBudgetExceeded);

    Ok(())
}

#[tokio::test]
async fn entitlement_gate_blocks_community_overflow_and_allows_cloud_hybrid_overflow() -> TestResult
{
    let auth = AuthContext::local_community("local-user");

    // Community Edition + CloudOnPressure under un-evictable RAM pressure -> LicenseRequired
    let tmp_comm = tempdir()?;
    let paths_comm = SahasraPaths::from_home(tmp_comm.path().join(".sahasra"));
    let sampler_comm = Arc::new(FakeMemorySampler::new());
    let launcher_comm = Arc::new(FakeProcessLauncher::new());
    let sup_comm = RuntimeSupervisor::builder(
        GlobalConfig {
            max_ram_mb: 500,
            max_concurrent_hands: 8,
            overflow_mode: OverflowMode::CloudOnPressure,
            ..GlobalConfig::default()
        },
        paths_comm,
    )
    .with_ram_governor_config(RamGovernorConfig {
        max_ram_mb: 500,
        estimated_hand_ram_mb: 250,
        ..RamGovernorConfig::default()
    })
    .with_memory_sampler(Arc::clone(&sampler_comm) as Arc<dyn sahasra_runtime::MemorySampler>)
    .with_process_launcher(Arc::clone(&launcher_comm) as Arc<dyn sahasra_runtime::ProcessLauncher>)
    .with_browser_binary_override("/fake/chromium")
    .build()?;

    let first = sup_comm
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("local-one", "default", None),
        )
        .await?;
    sup_comm.set_hand_pinned(&first.hand_id, true)?;
    if let Some(pid) = first.pid {
        sampler_comm.set_pid_rss(pid, 400);
    }

    let Err(lic_err) = sup_comm
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("overflow-denied", "default", None),
        )
        .await
    else {
        panic!("Community CloudOnPressure overflow must require CloudHybrid license");
    };
    assert_eq!(lic_err.code(), ErrorCode::LicenseRequired);

    // CloudHybrid Edition + CloudBurstOverflowScheduler succeeds under local RAM pressure
    let tmp_cloud = tempdir()?;
    let paths_cloud = SahasraPaths::from_home(tmp_cloud.path().join(".sahasra"));
    let sampler_cloud = Arc::new(FakeMemorySampler::new());
    let launcher_cloud = Arc::new(FakeProcessLauncher::new());
    let cloud_gate = EntitlementGate::from_verified_claims(LicenseClaims {
        license_id: "lic_cloud_01".to_owned(),
        edition: Edition::CloudHybrid,
        holder: "ops@example.com".to_owned(),
        seats: 5,
        issued_at: Utc::now(),
        expires_at: None,
        allowed_features: Vec::new(),
        major_version_cap: None,
    });
    let sup_cloud = RuntimeSupervisor::builder(
        GlobalConfig {
            max_ram_mb: 500,
            max_concurrent_hands: 8,
            overflow_mode: OverflowMode::CloudOnPressure,
            ..GlobalConfig::default()
        },
        paths_cloud,
    )
    .with_ram_governor_config(RamGovernorConfig {
        max_ram_mb: 500,
        estimated_hand_ram_mb: 250,
        ..RamGovernorConfig::default()
    })
    .with_entitlement_gate(cloud_gate)
    .with_overflow_scheduler(Arc::new(CloudBurstOverflowScheduler))
    .with_memory_sampler(Arc::clone(&sampler_cloud) as Arc<dyn sahasra_runtime::MemorySampler>)
    .with_process_launcher(Arc::clone(&launcher_cloud) as Arc<dyn sahasra_runtime::ProcessLauncher>)
    .with_browser_binary_override("/fake/chromium")
    .build()?;

    let local_hand = sup_cloud
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("local-pinned", "default", None),
        )
        .await?;
    sup_cloud.set_hand_pinned(&local_hand.hand_id, true)?;
    if let Some(pid) = local_hand.pid {
        sampler_cloud.set_pid_rss(pid, 400);
    }

    let overflowed = sup_cloud
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("cloud-burst", "default", None),
        )
        .await?;
    assert_eq!(overflowed.state, HandState::Running);
    assert_eq!(sup_cloud.entitlement_gate().edition(), Edition::CloudHybrid);

    Ok(())
}

#[tokio::test]
async fn enclave_isolation_hides_human_only_from_mcp_and_isolates_user_data_dir() -> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let auth = AuthContext::local_community("local-user");

    let mut bank_cfg = EnclaveConfig::default_for("personal-bank");
    bank_cfg.policy.mode = EnclavePolicyMode::HumanOnly;
    let bank_layout = harness
        .supervisor
        .enclave_manager()
        .save_enclave_config(&bank_cfg)?;
    let research_layout = harness
        .supervisor
        .enclave_manager()
        .ensure_enclave("research")?;

    // MCP agent is denied creating a Hand inside HumanOnly enclave
    let Err(denied) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::McpAgent,
            make_request("sneaky", "personal-bank", None),
        )
        .await
    else {
        panic!("McpAgent must not create hands in HumanOnly enclave");
    };
    assert_eq!(denied.code(), ErrorCode::PolicyDenied);

    let bank_hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("bank-tab", "personal-bank", Some("https://bank.example")),
        )
        .await?;
    let research_hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::McpAgent,
            make_request("docs-tab", "research", Some("https://docs.example")),
        )
        .await?;

    // MCP sees only research; HumanLocal sees both
    let mcp_visible = harness.supervisor.list_hands(CallerSource::McpAgent);
    assert_eq!(mcp_visible.len(), 1);
    assert_eq!(mcp_visible[0].hand_id, research_hand.hand_id);

    let Err(hidden) = harness
        .supervisor
        .get_hand(CallerSource::McpAgent, &bank_hand.hand_id)
    else {
        panic!("HumanOnly hand must be hidden from McpAgent get_hand");
    };
    assert_eq!(hidden.code(), ErrorCode::HandNotFound);

    let human_visible = harness.supervisor.list_hands(CallerSource::HumanLocal);
    assert_eq!(human_visible.len(), 2);
    assert_eq!(
        harness
            .supervisor
            .get_hand(CallerSource::HumanLocal, &bank_hand.hand_id)?
            .enclave,
        "personal-bank"
    );

    // Distinct isolated --user-data-dir arguments
    let specs = harness.launcher.launched_specs();
    assert_eq!(specs.len(), 2);
    assert_ne!(specs[0].user_data_dir, specs[1].user_data_dir);
    assert!(
        specs[0]
            .build_args()
            .contains(&EnclaveManager::chromium_user_data_dir_arg(&bank_layout))
    );
    assert!(
        specs[1]
            .build_args()
            .contains(&EnclaveManager::chromium_user_data_dir_arg(
                &research_layout
            ))
    );

    Ok(())
}

#[tokio::test]
async fn shutdown_all_leaves_zero_orphan_processes_locks_or_checkpoints() -> TestResult {
    let harness = build_harness(GlobalConfig::default(), RamGovernorConfig::default())?;
    let auth = AuthContext::local_community("local-user");

    let running = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("live-normal", "default", None),
        )
        .await?;
    let stub = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("live-stubborn", "default", None),
        )
        .await?;
    let hibernated = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            make_request("hib-hand", "default", None),
        )
        .await?;

    let _ = harness
        .supervisor
        .acquire_takeover(&stub.hand_id, "alice", None, false)
        .await?;
    let Some(stub_pid) = stub.pid else {
        panic!("expected stubborn hand PID");
    };
    assert!(harness.launcher.simulate_ignore_sigterm(stub_pid));

    let _ = harness
        .supervisor
        .hibernate_hand(&hibernated.hand_id, None)
        .await?;
    assert!(
        harness
            .supervisor
            .hibernation_manager()
            .has_checkpoint(&hibernated.hand_id)?
    );

    let closed_count = harness.supervisor.shutdown_all().await?;
    assert_eq!(closed_count, 3);
    assert_eq!(harness.supervisor.active_hand_count(), 0);
    assert!(harness.launcher.active_pids().is_empty());
    assert!(harness.launcher.was_force_killed(stub_pid));
    assert_eq!(harness.supervisor.takeover_coordinator().active_count(), 0);
    assert!(
        harness
            .supervisor
            .hibernation_manager()
            .list_checkpoints()?
            .is_empty()
    );

    for hand_id in [&running.hand_id, &stub.hand_id, &hibernated.hand_id] {
        assert_eq!(
            harness
                .supervisor
                .get_hand(CallerSource::HumanLocal, hand_id)?
                .state,
            HandState::Closed
        );
    }

    assert_eq!(harness.supervisor.shutdown_all().await?, 0);

    Ok(())
}
