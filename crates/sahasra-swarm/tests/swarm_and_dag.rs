#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, AuthContext, CallerSource, CreateHandRequest, EnclaveConfig,
    EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig, HandId, HandState, InteractionMode,
    SahasraError, SahasraPaths, SahasraResult, SnapshotRequest, SnapshotResponse, SwarmRunRequest,
    SwarmTaskFile, SwarmTaskSpec, SwarmTaskState,
};
use sahasra_proto::{
    BrowserDriver, DriverCapabilities, KeyInputEvent, MockBrowserDriver, MockPage,
    NavigationResult, PointerInputEvent, RawAxNode, ScreencastConfig, ScreencastFrameData,
    StorageSnapshot,
};
use sahasra_runtime::{DriverFactory, HandSupervisor, LaunchedDriver, MockDriverFactory};
use sahasra_swarm::{
    CURSOR_COLOR_TOKENS, CursorPalette, DagCheckpoint, DagEngine, DagNodeKind, DagNodeSpec,
    DagNodeState, DagWorkflowSpec, EventFilter, EventTopic, SwarmEventBus, SwarmExecutionConfig,
    SwarmScheduler, request_from_task_file, topic_of,
};
use sahasra_vault::VaultStore;
use tempfile::TempDir;
use tokio::sync::{Mutex, Notify, broadcast};

// =============================================================================
// Instrumented test DriverFactory & BrowserDriver helpers
// =============================================================================

#[derive(Debug, Default)]
struct ConcurrencyTracker {
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    total_navigations: AtomicUsize,
}

impl ConcurrencyTracker {
    fn enter(&self) {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        self.total_navigations.fetch_add(1, Ordering::SeqCst);
    }

    fn leave(&self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
struct InstrumentedDriver {
    inner: MockBrowserDriver,
    tracker: Arc<ConcurrencyTracker>,
    nav_delay: Duration,
    gate: Option<Arc<Notify>>,
    started_notify: Option<Arc<Notify>>,
    remaining_failures: Arc<Mutex<HashMap<String, usize>>>,
}

#[async_trait]
impl BrowserDriver for InstrumentedDriver {
    fn capabilities(&self) -> DriverCapabilities {
        self.inner.capabilities()
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        self.tracker.enter();
        if let Some(notify) = &self.started_notify {
            notify.notify_waiters();
        }

        if let Some(gate) = &self.gate {
            gate.notified().await;
        } else if !self.nav_delay.is_zero() {
            tokio::time::sleep(self.nav_delay).await;
        }

        let should_fail = {
            let mut map = self.remaining_failures.lock().await;
            if let Some(left) = map.get_mut(url)
                && *left > 0
            {
                *left -= 1;
                true
            } else {
                false
            }
        };

        let result = if should_fail {
            Err(SahasraError::ProtocolError(format!(
                "simulated transient CDP error navigating to `{url}`"
            )))
        } else {
            self.inner.navigate(url).await
        };

        self.tracker.leave();
        result
    }

    async fn current_url(&self) -> SahasraResult<String> {
        self.inner.current_url().await
    }

    async fn title(&self) -> SahasraResult<String> {
        self.inner.title().await
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        self.inner.snapshot(hand_id, req).await
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        self.inner.act(hand_id, req).await
    }

    async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
        self.inner.export_storage().await
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        self.inner.import_storage(snapshot).await
    }

    async fn start_screencast(
        &self,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        self.inner.start_screencast(cfg).await
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        self.inner.stop_screencast().await
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.inner.dispatch_pointer_input(event).await
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        self.inner.dispatch_key_input(event).await
    }

    async fn close(&self) -> SahasraResult<()> {
        self.inner.close().await
    }
}

#[derive(Debug)]
struct InstrumentedDriverFactory {
    tracker: Arc<ConcurrencyTracker>,
    pages: Vec<MockPage>,
    nav_delay: Duration,
    gate: Option<Arc<Notify>>,
    started_notify: Option<Arc<Notify>>,
    remaining_failures: Arc<Mutex<HashMap<String, usize>>>,
    launch_count: AtomicUsize,
}

impl InstrumentedDriverFactory {
    fn new(nav_delay: Duration) -> Self {
        Self {
            tracker: Arc::new(ConcurrencyTracker::default()),
            pages: Vec::new(),
            nav_delay,
            gate: None,
            started_notify: None,
            remaining_failures: Arc::new(Mutex::new(HashMap::new())),
            launch_count: AtomicUsize::new(0),
        }
    }

    fn with_pages(mut self, pages: impl IntoIterator<Item = MockPage>) -> Self {
        self.pages.extend(pages);
        self
    }

    fn with_gate(mut self, gate: Arc<Notify>, started_notify: Arc<Notify>) -> Self {
        self.gate = Some(gate);
        self.started_notify = Some(started_notify);
        self
    }

    fn with_transient_failures(mut self, url: impl Into<String>, count: usize) -> Self {
        let mut map = HashMap::new();
        map.insert(url.into(), count);
        self.remaining_failures = Arc::new(Mutex::new(map));
        self
    }

    fn tracker(&self) -> Arc<ConcurrencyTracker> {
        Arc::clone(&self.tracker)
    }

    fn launch_count(&self) -> usize {
        self.launch_count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl DriverFactory for InstrumentedDriverFactory {
    async fn launch(
        &self,
        _hand_id: &HandId,
        _enclave: &EnclaveConfig,
        _profile_dir: &Path,
        _proxy_addr: Option<SocketAddr>,
    ) -> SahasraResult<LaunchedDriver> {
        let mut mock = MockBrowserDriver::new();
        for page in &self.pages {
            mock = mock.with_page(page.clone());
        }
        self.launch_count.fetch_add(1, Ordering::SeqCst);
        Ok(LaunchedDriver {
            driver: Arc::new(InstrumentedDriver {
                inner: mock,
                tracker: Arc::clone(&self.tracker),
                nav_delay: self.nav_delay,
                gate: self.gate.clone(),
                started_notify: self.started_notify.clone(),
                remaining_failures: Arc::clone(&self.remaining_failures),
            }),
            pid: None,
            process: None,
        })
    }

    fn estimated_hand_rss_mb(&self) -> u64 {
        128
    }
}

fn page_fixture(url: &str, title: &str, heading: &str) -> MockPage {
    MockPage::new(
        url,
        title,
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: heading.to_owned(),
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Continue".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
        ],
    )
}

async fn setup_supervisor(
    factory: Arc<dyn DriverFactory>,
) -> (TempDir, VaultStore, Arc<HandSupervisor>) {
    let tmp = TempDir::new().unwrap();
    let paths = SahasraPaths::from_home(tmp.path().join("sahasra"));
    let vault = VaultStore::open_in_memory().await.unwrap();
    let config = GlobalConfig {
        max_ram_mb: 4096,
        max_concurrent_hands: 16,
        ..GlobalConfig::default()
    };
    let supervisor = Arc::new(HandSupervisor::with_defaults(
        config,
        paths,
        vault.clone(),
        factory,
    ));
    supervisor.initialize().await.unwrap();
    (tmp, vault, supervisor)
}

// =============================================================================
// 1. SwarmEventBus tests
// =============================================================================

#[tokio::test]
async fn event_bus_monotonic_seq_filtering_palette_and_supervisor_bridge() {
    let factory = Arc::new(MockDriverFactory::new().with_page(page_fixture(
        "https://docs.example.com",
        "Docs",
        "Sahasra Docs",
    )));
    let (_tmp, _vault, supervisor) = setup_supervisor(factory).await;

    let bus = SwarmEventBus::new(128);
    let bridge = bus.bridge_from_supervisor(&supervisor);

    let mut all_rx = bus.subscribe();
    let mut cursor_rx = bus.subscribe_filtered(EventFilter {
        topics: vec![EventTopic::Cursor],
        hand_ids: vec![HandId::new("h1")],
    });
    let mut wildcard_hand_rx = bus.subscribe_filtered(EventFilter {
        topics: vec![EventTopic::Hand],
        hand_ids: vec![HandId::new("*")],
    });

    let auth = AuthContext::local_community("claude-code");
    let created = supervisor
        .create_hand(
            &auth,
            CallerSource::McpAgent,
            CreateHandRequest {
                name: "bridge-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://docs.example.com".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Observe,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.hand_id, HandId::new("h1"));

    supervisor
        .act(
            &auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "document.title".to_owned(),
                }],
            },
        )
        .await
        .unwrap();

    // Receive bridged HandStateChanged event via wildcard filter
    let hand_env = tokio::time::timeout(Duration::from_secs(2), wildcard_hand_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(topic_of(&hand_env.event), EventTopic::Hand);
    assert_eq!(hand_env.hand_id(), Some(&HandId::new("h1")));

    // Receive bridged CursorMoved event via topic + hand_id filter
    let cursor_env = tokio::time::timeout(Duration::from_secs(2), cursor_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(topic_of(&cursor_env.event), EventTopic::Cursor);
    assert_eq!(cursor_env.hand_id(), Some(&HandId::new("h1")));

    // Verify strictly monotonic sequence numbers on the unfiltered stream
    let mut last_seq = 0u64;
    for _ in 0..4 {
        let env = tokio::time::timeout(Duration::from_secs(2), all_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            env.seq > last_seq,
            "expected strictly monotonic seq: prev={last_seq}, got={}",
            env.seq
        );
        last_seq = env.seq;
    }

    // Verify CursorPalette determinism across known and custom labels
    let palette_samples = [
        "claude-code",
        "codex",
        "openclaw",
        "swarm-worker",
        "local-user",
        "agent-custom-42",
    ];
    for label in palette_samples {
        let c1 = CursorPalette::color_for(label);
        let c2 = CursorPalette::color_for(label);
        assert_eq!(c1, c2);
        assert!(CURSOR_COLOR_TOKENS.contains(&c1));
    }

    bridge.abort();
}

// =============================================================================
// 2. SwarmScheduler tests
// =============================================================================

#[tokio::test]
async fn scheduler_six_tasks_bounded_concurrency_three_persists_and_cleans_up() {
    let pages: Vec<MockPage> = (1..=6)
        .map(|i| {
            page_fixture(
                &format!("https://vendor-{i}.example.com/pricing"),
                &format!("Vendor {i} Pricing"),
                &format!("Vendor {i} Enterprise Plan"),
            )
        })
        .collect();

    let factory =
        Arc::new(InstrumentedDriverFactory::new(Duration::from_millis(45)).with_pages(pages));
    let tracker = factory.tracker();
    let (_tmp, vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;

    let bus = Arc::new(SwarmEventBus::new(128));
    let scheduler = SwarmScheduler::new(
        Arc::clone(&supervisor),
        Arc::clone(&bus),
        SwarmExecutionConfig {
            default_timeout: Duration::from_secs(10),
            max_retries: 0,
            retry_backoff_base: Duration::from_millis(10),
            cleanup_hands_on_finish: true,
        },
    );

    let tasks: Vec<SwarmTaskSpec> = (1..=6)
        .map(|i| SwarmTaskSpec {
            id: format!("t{i}"),
            name: Some(format!("vendor-{i}")),
            enclave: None,
            url: format!("https://vendor-{i}.example.com/pricing"),
            actions: vec![ActKind::Eval {
                expression: "document.title".to_owned(),
            }],
            timeout_secs: Some(10),
        })
        .collect();

    let req = SwarmRunRequest {
        concurrency: 3,
        enclave: "default".to_owned(),
        tasks,
    };

    let auth = AuthContext::local_community("claude-code");
    let status = scheduler
        .run_and_wait(auth, CallerSource::McpAgent, req)
        .await
        .unwrap();

    assert!(status.swarm_id.starts_with("sw_"));
    assert_eq!(status.total, 6);
    assert_eq!(status.completed, 6);
    assert_eq!(status.failed, 0);
    assert_eq!(status.running, 0);
    assert_eq!(status.results.len(), 6);

    // Concurrency bound respected: never exceeds 3, and genuinely executed concurrently
    assert!(
        tracker.max_in_flight() <= 3,
        "max in-flight exceeded concurrency=3: {}",
        tracker.max_in_flight()
    );
    assert!(
        tracker.max_in_flight() >= 2,
        "expected parallel execution across concurrency=3, observed max_in_flight={}",
        tracker.max_in_flight()
    );

    for (idx, result) in status.results.iter().enumerate() {
        let num = idx + 1;
        assert_eq!(result.task_id, format!("t{num}"));
        assert_eq!(result.state, SwarmTaskState::Succeeded);
        assert!(result.hand_id.is_some());
        assert_eq!(result.snapshot_rev, Some(1));
        assert_eq!(
            result.url.as_deref(),
            Some(format!("https://vendor-{num}.example.com/pricing").as_str())
        );
        let output = result.output.as_deref().unwrap();
        assert!(
            output.contains(&format!("Vendor {num} Enterprise Plan")),
            "expected snapshot output for vendor {num}, got: {output}"
        );
        assert!(result.error.is_none());

        // Completed autonomous hands were cleaned up (`cleanup_hands_on_finish == true`)
        let hand_id = result.hand_id.as_ref().unwrap();
        let hand = supervisor
            .get_hand(CallerSource::HumanLocal, hand_id)
            .await
            .unwrap();
        assert_eq!(hand.state, HandState::Closed);
    }

    // Persisted in VaultStore and queryable via status() / list() / fresh scheduler fallback
    let persisted = vault
        .get_swarm_status(&status.swarm_id)
        .await
        .unwrap()
        .expect("swarm status should be persisted in VaultStore");
    assert_eq!(persisted, status);
    assert_eq!(scheduler.status(&status.swarm_id).await.unwrap(), status);

    let listed = scheduler.list(10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].swarm_id, status.swarm_id);

    let fresh_scheduler = SwarmScheduler::with_default_config(Arc::clone(&supervisor), bus);
    assert_eq!(
        fresh_scheduler.status(&status.swarm_id).await.unwrap(),
        status
    );
}

#[tokio::test]
async fn scheduler_supervised_pause_on_urls_marks_paused_and_preserves_hand() {
    let factory = Arc::new(MockDriverFactory::new().with_pages([
        page_fixture("https://shop.example.com/catalog", "Catalog", "Catalog"),
        page_fixture("https://shop.example.com/checkout", "Checkout", "Checkout"),
    ]));
    let (_tmp, vault, supervisor) = setup_supervisor(factory).await;

    let mut supervised = EnclaveConfig::default_for("prod-ops");
    supervised.policy.mode = EnclavePolicyMode::Supervised;
    supervised.policy.pause_on_urls = vec!["*/checkout*".to_owned()];
    supervisor.register_enclave(supervised).await.unwrap();

    let bus = Arc::new(SwarmEventBus::new(64));
    let bridge = bus.bridge_from_supervisor(&supervisor);
    let mut takeover_rx = bus.subscribe_filtered(EventFilter::with_topics([EventTopic::Takeover]));

    let scheduler = SwarmScheduler::new(
        Arc::clone(&supervisor),
        Arc::clone(&bus),
        SwarmExecutionConfig {
            default_timeout: Duration::from_secs(10),
            max_retries: 3, // Must NOT blindly retry POLICY_TAKEOVER_REQUIRED
            retry_backoff_base: Duration::from_millis(5),
            cleanup_hands_on_finish: true, // Must NOT close paused Hand
        },
    );

    let req = SwarmRunRequest {
        concurrency: 2,
        enclave: "prod-ops".to_owned(),
        tasks: vec![
            SwarmTaskSpec {
                id: "safe-task".to_owned(),
                name: Some("catalog".to_owned()),
                enclave: None,
                url: "https://shop.example.com/catalog".to_owned(),
                actions: Vec::new(),
                timeout_secs: None,
            },
            SwarmTaskSpec {
                id: "guarded-task".to_owned(),
                name: Some("checkout".to_owned()),
                enclave: None,
                url: "https://shop.example.com/checkout".to_owned(),
                actions: Vec::new(),
                timeout_secs: None,
            },
        ],
    };

    let agent_auth = AuthContext::local_community("codex");
    let status = scheduler
        .run_and_wait(agent_auth, CallerSource::McpAgent, req)
        .await
        .unwrap();

    assert_eq!(status.total, 2);
    assert_eq!(status.completed, 1);
    assert_eq!(status.failed, 0);
    assert_eq!(status.running, 0);

    let safe_res = &status.results[0];
    assert_eq!(safe_res.task_id, "safe-task");
    assert_eq!(safe_res.state, SwarmTaskState::Succeeded);

    let guarded_res = &status.results[1];
    assert_eq!(guarded_res.task_id, "guarded-task");
    assert_eq!(guarded_res.state, SwarmTaskState::Paused);
    assert!(
        guarded_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("POLICY_TAKEOVER_REQUIRED"))
    );

    // Preserved Hand remains live in Paused + Takeover state for human intervention
    let paused_hand_id = guarded_res
        .hand_id
        .as_ref()
        .expect("paused task should retain its allocated hand_id");
    let hand = supervisor
        .get_hand(CallerSource::HumanLocal, paused_hand_id)
        .await
        .unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);

    // Bridged TakeoverRequested event arrived on SwarmEventBus
    let takeover_evt = tokio::time::timeout(Duration::from_secs(2), takeover_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(takeover_evt.hand_id(), Some(paused_hand_id));

    // Human can resume the preserved Hand cleanly
    let human_auth = AuthContext::local_community("local-user");
    let resumed = supervisor
        .resume(
            &human_auth,
            paused_hand_id,
            false,
            Some("approved checkout".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(resumed.state, HandState::Running);

    let persisted = vault
        .get_swarm_status(&status.swarm_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.results[1].state, SwarmTaskState::Paused);

    bridge.abort();
}

#[tokio::test]
async fn scheduler_cancel_cancels_remaining_queued_tasks_and_persists() {
    let gate = Arc::new(Notify::new());
    let started_notify = Arc::new(Notify::new());
    let factory = Arc::new(
        InstrumentedDriverFactory::new(Duration::ZERO)
            .with_gate(Arc::clone(&gate), Arc::clone(&started_notify)),
    );
    let tracker = factory.tracker();
    let (_tmp, vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;

    let bus = Arc::new(SwarmEventBus::new(64));
    let scheduler = SwarmScheduler::with_default_config(Arc::clone(&supervisor), bus);

    let tasks: Vec<SwarmTaskSpec> = (1..=6)
        .map(|i| SwarmTaskSpec {
            id: format!("job-{i}"),
            name: None,
            enclave: None,
            url: format!("https://example.com/job/{i}"),
            actions: Vec::new(),
            timeout_secs: Some(10),
        })
        .collect();

    let submitted = scheduler
        .submit(
            AuthContext::local_community("claude-code"),
            CallerSource::McpAgent,
            SwarmRunRequest {
                concurrency: 2,
                enclave: "default".to_owned(),
                tasks,
            },
        )
        .await
        .unwrap();

    // Deterministically wait until both concurrency slots are actively in-flight
    tokio::time::timeout(Duration::from_secs(2), async {
        while tracker.in_flight() < 2 {
            started_notify.notified().await;
        }
    })
    .await
    .unwrap();

    let cancelled = scheduler.cancel(&submitted.swarm_id).await.unwrap();
    let cancelled_count = cancelled
        .results
        .iter()
        .filter(|r| r.state == SwarmTaskState::Cancelled)
        .count();
    assert_eq!(cancelled_count, 4);

    // Release the 2 already in-flight tasks and wait for the swarm to settle
    gate.notify_waiters();
    let final_status = scheduler.wait(&submitted.swarm_id).await.unwrap();
    assert_eq!(final_status.running, 0);
    assert_eq!(final_status.completed, 2);
    assert_eq!(final_status.failed, 0);
    assert_eq!(
        final_status
            .results
            .iter()
            .filter(|r| r.state == SwarmTaskState::Cancelled)
            .count(),
        4
    );

    let persisted = vault
        .get_swarm_status(&submitted.swarm_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted, final_status);
}

#[tokio::test]
async fn scheduler_retries_retryable_errors_handles_non_retryable_and_enforces_timeout() {
    let flaky_url = "https://flaky.example.com/data";
    let factory = Arc::new(
        InstrumentedDriverFactory::new(Duration::ZERO)
            .with_pages([page_fixture(flaky_url, "Flaky OK", "Recovered Data")])
            .with_transient_failures(flaky_url, 2),
    );
    let (_tmp, _vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;

    let bus = Arc::new(SwarmEventBus::new(64));
    let scheduler = SwarmScheduler::new(
        Arc::clone(&supervisor),
        bus,
        SwarmExecutionConfig {
            default_timeout: Duration::from_secs(5),
            max_retries: 2,
            retry_backoff_base: Duration::from_millis(5),
            cleanup_hands_on_finish: true,
        },
    );

    let req = SwarmRunRequest {
        concurrency: 2,
        enclave: "default".to_owned(),
        tasks: vec![
            // Fails twice with retryable ProtocolError, then succeeds on attempt 3
            SwarmTaskSpec {
                id: "flaky".to_owned(),
                name: None,
                enclave: None,
                url: flaky_url.to_owned(),
                actions: Vec::new(),
                timeout_secs: None,
            },
            // Missing enclave -> non-retryable EnclaveNotFound, fails immediately without retry
            SwarmTaskSpec {
                id: "bad-enclave".to_owned(),
                name: None,
                enclave: Some("does-not-exist".to_owned()),
                url: "https://example.com".to_owned(),
                actions: Vec::new(),
                timeout_secs: None,
            },
        ],
    };

    let status = scheduler
        .run_and_wait(
            AuthContext::local_community("claude-code"),
            CallerSource::McpAgent,
            req,
        )
        .await
        .unwrap();

    assert_eq!(status.total, 2);
    assert_eq!(status.completed, 1);
    assert_eq!(status.failed, 1);
    assert_eq!(status.results[0].state, SwarmTaskState::Succeeded);
    assert!(
        status.results[0]
            .output
            .as_deref()
            .is_some_and(|out| out.contains("Recovered Data"))
    );
    assert_eq!(factory.launch_count(), 3); // 2 failed attempts + 1 successful retry
    assert_eq!(status.results[1].state, SwarmTaskState::Failed);
    assert!(
        status.results[1]
            .error
            .as_deref()
            .is_some_and(|err| err.contains("enclave not found"))
    );

    // Timeout enforcement test
    let slow_factory = Arc::new(InstrumentedDriverFactory::new(Duration::from_millis(250)));
    let (_tmp2, _vault2, slow_sup) = setup_supervisor(slow_factory).await;
    let slow_scheduler = SwarmScheduler::new(
        Arc::clone(&slow_sup),
        Arc::new(SwarmEventBus::new(16)),
        SwarmExecutionConfig {
            default_timeout: Duration::from_millis(40),
            max_retries: 0,
            retry_backoff_base: Duration::from_millis(5),
            cleanup_hands_on_finish: true,
        },
    );

    let timeout_status = slow_scheduler
        .run_and_wait(
            AuthContext::local_community("claude-code"),
            CallerSource::McpAgent,
            SwarmRunRequest {
                concurrency: 1,
                enclave: "default".to_owned(),
                tasks: vec![SwarmTaskSpec {
                    id: "slow-task".to_owned(),
                    name: None,
                    enclave: None,
                    url: "https://slow.example.com".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: None,
                }],
            },
        )
        .await
        .unwrap();

    assert_eq!(timeout_status.failed, 1);
    assert_eq!(timeout_status.results[0].state, SwarmTaskState::Failed);
    assert!(
        timeout_status.results[0]
            .error
            .as_deref()
            .is_some_and(|msg| msg.contains("timed out"))
    );
}

#[tokio::test]
async fn scheduler_validates_inputs_and_converts_swarm_task_file() {
    let factory = Arc::new(MockDriverFactory::new());
    let (_tmp, _vault, supervisor) = setup_supervisor(factory).await;
    let scheduler =
        SwarmScheduler::with_default_config(supervisor, Arc::new(SwarmEventBus::new(16)));
    let auth = AuthContext::local_community("local-user");

    // Empty tasks rejected
    let empty_err = scheduler
        .submit(
            auth.clone(),
            CallerSource::HumanLocal,
            SwarmRunRequest {
                concurrency: 2,
                enclave: "default".to_owned(),
                tasks: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(empty_err.code(), ErrorCode::InvalidConfig);

    // Zero concurrency rejected
    let zero_err = scheduler
        .submit(
            auth,
            CallerSource::HumanLocal,
            SwarmRunRequest {
                concurrency: 0,
                enclave: "default".to_owned(),
                tasks: vec![SwarmTaskSpec {
                    id: "t1".to_owned(),
                    name: None,
                    enclave: None,
                    url: "https://example.com".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: None,
                }],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(zero_err.code(), ErrorCode::InvalidConfig);

    // Unknown swarm ID returns HandNotFound (HTTP 404 / CLI exit 4)
    let missing_err = scheduler.status("sw_missing").await.unwrap_err();
    assert_eq!(missing_err.code(), ErrorCode::HandNotFound);

    // SwarmTaskFile -> SwarmRunRequest helper
    let toml_raw = r#"
schema_version = 1

[swarm]
name = "smoke"
default_enclave = "default"
concurrency = 2

[[tasks]]
id = "t1"
url = "https://example.com"
"#;
    let file = SwarmTaskFile::from_toml_str(toml_raw).unwrap();
    let converted = request_from_task_file(&file).unwrap();
    assert_eq!(converted.concurrency, 2);
    assert_eq!(converted.enclave, "default");
    assert_eq!(converted.tasks.len(), 1);
}

// =============================================================================
// 3. DagEngine tests
// =============================================================================

#[test]
fn dag_engine_rejects_cycles_and_missing_dependencies() {
    // 2-node cycle: A -> B -> A
    let cycle_spec = DagWorkflowSpec {
        name: "cyclic".to_owned(),
        concurrency: 2,
        nodes: vec![
            DagNodeSpec {
                id: "a".to_owned(),
                depends_on: vec!["b".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "a".to_owned(),
                },
            },
            DagNodeSpec {
                id: "b".to_owned(),
                depends_on: vec!["a".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "b".to_owned(),
                },
            },
        ],
    };
    let cycle_err = DagEngine::validate_spec(&cycle_spec).unwrap_err();
    assert_eq!(cycle_err.code(), ErrorCode::InvalidConfig);
    assert!(cycle_err.to_string().contains("cycle"));

    // Self-loop: A -> A
    let self_loop = DagWorkflowSpec {
        name: "self-loop".to_owned(),
        concurrency: 1,
        nodes: vec![DagNodeSpec {
            id: "a".to_owned(),
            depends_on: vec!["a".to_owned()],
            kind: DagNodeKind::Noop {
                output: "a".to_owned(),
            },
        }],
    };
    assert_eq!(
        DagEngine::validate_spec(&self_loop).unwrap_err().code(),
        ErrorCode::InvalidConfig
    );

    // Missing dependency reference
    let missing_dep = DagWorkflowSpec {
        name: "missing-dep".to_owned(),
        concurrency: 2,
        nodes: vec![DagNodeSpec {
            id: "a".to_owned(),
            depends_on: vec!["ghost".to_owned()],
            kind: DagNodeKind::Noop {
                output: "a".to_owned(),
            },
        }],
    };
    let missing_err = DagEngine::validate_spec(&missing_dep).unwrap_err();
    assert_eq!(missing_err.code(), ErrorCode::InvalidConfig);
    assert!(missing_err.to_string().contains("ghost"));
}

#[tokio::test]
async fn dag_diamond_fan_out_runs_in_parallel_and_passes_upstream_outputs() {
    let pages = [
        page_fixture("https://a.example.com", "Alpha", "Alpha Result"),
        page_fixture("https://b.example.com", "Beta", "Beta Result"),
        page_fixture("https://c.example.com", "Gamma", "Gamma Result"),
    ];
    let factory =
        Arc::new(InstrumentedDriverFactory::new(Duration::from_millis(45)).with_pages(pages));
    let tracker = factory.tracker();
    let (_tmp, _vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;

    let engine =
        DagEngine::new(Arc::clone(&supervisor)).with_event_bus(Arc::new(SwarmEventBus::new(64)));

    let diamond = DagWorkflowSpec {
        name: "diamond-research".to_owned(),
        concurrency: 3,
        nodes: vec![
            DagNodeSpec {
                id: "seed".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Noop {
                    output: "seed-ready".to_owned(),
                },
            },
            DagNodeSpec {
                id: "branch-a".to_owned(),
                depends_on: vec!["seed".to_owned()],
                kind: DagNodeKind::Browser {
                    enclave: "default".to_owned(),
                    url: "https://a.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "branch-b".to_owned(),
                depends_on: vec!["seed".to_owned()],
                kind: DagNodeKind::Browser {
                    enclave: "default".to_owned(),
                    url: "https://b.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "branch-c".to_owned(),
                depends_on: vec!["seed".to_owned()],
                kind: DagNodeKind::Browser {
                    enclave: "default".to_owned(),
                    url: "https://c.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "join".to_owned(),
                depends_on: vec![
                    "branch-a".to_owned(),
                    "branch-b".to_owned(),
                    "branch-c".to_owned(),
                ],
                kind: DagNodeKind::Noop {
                    output: "JOIN[{{branch-a}} || {{branch-b}} || {{branch-c}}]".to_owned(),
                },
            },
        ],
    };

    let auth = AuthContext::local_community("claude-code");
    let report = engine
        .run(&auth, CallerSource::McpAgent, &diamond)
        .await
        .unwrap();

    assert_eq!(report.workflow_name, "diamond-research");
    assert!(report.is_complete());
    assert!(!report.has_failures());
    assert_eq!(
        report.topological_order.first().map(String::as_str),
        Some("seed")
    );
    assert_eq!(
        report.topological_order.last().map(String::as_str),
        Some("join")
    );

    // All 3 fan-out browser branches overlapped concurrently up to concurrency=3
    assert!(tracker.max_in_flight() <= 3);
    assert!(
        tracker.max_in_flight() >= 2,
        "expected parallel fan-out across 3 branches, got max_in_flight={}",
        tracker.max_in_flight()
    );

    let join = &report.nodes["join"];
    assert_eq!(join.state, DagNodeState::Succeeded);
    assert_eq!(join.upstream_outputs.len(), 3);
    assert!(join.upstream_outputs["branch-a"].contains("Alpha Result"));
    assert!(join.upstream_outputs["branch-b"].contains("Beta Result"));
    assert!(join.upstream_outputs["branch-c"].contains("Gamma Result"));

    let join_output = join.output.as_deref().unwrap();
    assert!(join_output.contains("Alpha Result"));
    assert!(join_output.contains("Beta Result"));
    assert!(join_output.contains("Gamma Result"));
}

#[tokio::test]
async fn dag_approval_gate_pauses_and_resumes_from_checkpoint_without_rerunning_upstream() {
    let pages = [
        page_fixture("https://src.example.com", "Source", "Extracted Payload"),
        page_fixture("https://dst.example.com", "Target", "Published"),
    ];
    let factory = Arc::new(InstrumentedDriverFactory::new(Duration::ZERO).with_pages(pages));
    let (_tmp, _vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;
    let engine = DagEngine::new(supervisor);

    let spec = DagWorkflowSpec {
        name: "release-pipeline".to_owned(),
        concurrency: 2,
        nodes: vec![
            DagNodeSpec {
                id: "fetch".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Browser {
                    enclave: "default".to_owned(),
                    url: "https://src.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "side-audit".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Noop {
                    output: "audit-green".to_owned(),
                },
            },
            DagNodeSpec {
                id: "gate".to_owned(),
                depends_on: vec!["fetch".to_owned()],
                kind: DagNodeKind::ApprovalGate {
                    prompt: "Approve publishing extracted payload?".to_owned(),
                },
            },
            DagNodeSpec {
                id: "publish".to_owned(),
                depends_on: vec!["gate".to_owned()],
                kind: DagNodeKind::Browser {
                    enclave: "default".to_owned(),
                    url: "https://dst.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
        ],
    };

    let auth = AuthContext::local_community("claude-code");

    // Pass 1: runs up to ApprovalGate and pauses cleanly
    let paused_report = engine
        .run(&auth, CallerSource::McpAgent, &spec)
        .await
        .unwrap();
    assert!(!paused_report.is_complete());
    assert_eq!(paused_report.waiting_approval_nodes(), vec!["gate"]);
    assert_eq!(paused_report.nodes["fetch"].state, DagNodeState::Succeeded);
    assert_eq!(
        paused_report.nodes["side-audit"].state,
        DagNodeState::Succeeded
    );
    assert_eq!(
        paused_report.nodes["gate"].state,
        DagNodeState::WaitingApproval
    );
    assert_eq!(
        paused_report.nodes["gate"].output.as_deref(),
        Some("Approve publishing extracted payload?")
    );
    assert!(paused_report.nodes["gate"].upstream_outputs["fetch"].contains("Extracted Payload"));
    assert_eq!(paused_report.nodes["publish"].state, DagNodeState::Pending);
    assert_eq!(factory.launch_count(), 1);

    // Serialize & deserialize checkpoint, approve gate, and resume
    let checkpoint_json = serde_json::to_string(&paused_report.to_checkpoint()).unwrap();
    let mut checkpoint: DagCheckpoint = serde_json::from_str(&checkpoint_json).unwrap();
    checkpoint.approve("gate");

    let resumed_report = engine
        .run_from_checkpoint(&auth, CallerSource::McpAgent, &spec, &checkpoint)
        .await
        .unwrap();
    assert!(resumed_report.is_complete());
    assert!(!resumed_report.has_failures());
    assert_eq!(resumed_report.nodes["fetch"].state, DagNodeState::Succeeded);
    assert_eq!(resumed_report.nodes["gate"].state, DagNodeState::Succeeded);
    assert_eq!(
        resumed_report.nodes["publish"].state,
        DagNodeState::Succeeded
    );
    // Upstream `fetch` reused checkpoint output; only `publish` launched a new Hand
    assert_eq!(factory.launch_count(), 2);
}

#[tokio::test]
async fn dag_upstream_failure_skips_downstream_transitively_while_siblings_succeed() {
    let factory = Arc::new(MockDriverFactory::new());
    let (_tmp, _vault, supervisor) = setup_supervisor(factory).await;
    let engine = DagEngine::new(supervisor);

    let spec = DagWorkflowSpec {
        name: "partial-failure".to_owned(),
        concurrency: 2,
        nodes: vec![
            DagNodeSpec {
                id: "bad-browser".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Browser {
                    enclave: "nonexistent-enclave".to_owned(),
                    url: "https://fail.example.com".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "mid-downstream".to_owned(),
                depends_on: vec!["bad-browser".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "should-not-run".to_owned(),
                },
            },
            DagNodeSpec {
                id: "leaf-downstream".to_owned(),
                depends_on: vec!["mid-downstream".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "also-skipped".to_owned(),
                },
            },
            DagNodeSpec {
                id: "sibling-ok".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Noop {
                    output: "sibling-output".to_owned(),
                },
            },
            DagNodeSpec {
                id: "sibling-child".to_owned(),
                depends_on: vec!["sibling-ok".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "child:{{sibling-ok}}".to_owned(),
                },
            },
        ],
    };

    let report = engine
        .run(
            &AuthContext::local_community("claude-code"),
            CallerSource::McpAgent,
            &spec,
        )
        .await
        .unwrap();

    assert!(report.is_complete());
    assert!(report.has_failures());
    assert_eq!(report.nodes["bad-browser"].state, DagNodeState::Failed);
    assert_eq!(report.nodes["mid-downstream"].state, DagNodeState::Skipped);
    assert_eq!(report.nodes["leaf-downstream"].state, DagNodeState::Skipped);
    assert_eq!(report.nodes["sibling-ok"].state, DagNodeState::Succeeded);
    assert_eq!(report.nodes["sibling-child"].state, DagNodeState::Succeeded);
    assert_eq!(
        report.nodes["sibling-child"].output.as_deref(),
        Some("child:sibling-output")
    );
}

#[tokio::test]
async fn scheduler_exhausting_retries_records_failure_and_closes_hands() {
    let broken_url = "https://broken.example.com/always-502";
    let factory = Arc::new(
        InstrumentedDriverFactory::new(Duration::ZERO).with_transient_failures(broken_url, 10),
    );
    let (_tmp, _vault, supervisor) =
        setup_supervisor(Arc::clone(&factory) as Arc<dyn DriverFactory>).await;

    let scheduler = SwarmScheduler::new(
        Arc::clone(&supervisor),
        Arc::new(SwarmEventBus::new(16)),
        SwarmExecutionConfig {
            default_timeout: Duration::from_secs(5),
            max_retries: 1,
            retry_backoff_base: Duration::from_millis(5),
            cleanup_hands_on_finish: true,
        },
    );

    let status = scheduler
        .run_and_wait(
            AuthContext::local_community("claude-code"),
            CallerSource::McpAgent,
            SwarmRunRequest {
                concurrency: 1,
                enclave: "default".to_owned(),
                tasks: vec![SwarmTaskSpec {
                    id: "always-fails".to_owned(),
                    name: None,
                    enclave: None,
                    url: broken_url.to_owned(),
                    actions: Vec::new(),
                    timeout_secs: None,
                }],
            },
        )
        .await
        .unwrap();

    // 1 initial attempt + 1 retry = 2 launches total
    assert_eq!(factory.launch_count(), 2);
    assert_eq!(status.completed, 0);
    assert_eq!(status.failed, 1);
    assert_eq!(status.results[0].state, SwarmTaskState::Failed);
    assert!(
        status.results[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("simulated transient CDP error"))
    );

    let active = supervisor
        .list_hands(CallerSource::HumanLocal, Some(HandState::Running), None)
        .await
        .unwrap();
    assert!(active.is_empty(), "failed hands should be cleaned up");
}

#[tokio::test]
async fn dag_browser_node_hitting_supervised_gate_preserves_hand_and_pauses_downstream() {
    let factory = Arc::new(MockDriverFactory::new().with_page(page_fixture(
        "https://billing.example.com/pay",
        "Pay",
        "Confirm Payment",
    )));
    let (_tmp, _vault, supervisor) = setup_supervisor(factory).await;

    let mut supervised = EnclaveConfig::default_for("billing-ops");
    supervised.policy.mode = EnclavePolicyMode::Supervised;
    supervised.policy.pause_on_urls = vec!["*/pay*".to_owned()];
    supervisor.register_enclave(supervised).await.unwrap();

    let engine = DagEngine::new(Arc::clone(&supervisor));
    let spec = DagWorkflowSpec {
        name: "supervised-dag".to_owned(),
        concurrency: 2,
        nodes: vec![
            DagNodeSpec {
                id: "pay-step".to_owned(),
                depends_on: Vec::new(),
                kind: DagNodeKind::Browser {
                    enclave: "billing-ops".to_owned(),
                    url: "https://billing.example.com/pay".to_owned(),
                    actions: Vec::new(),
                },
            },
            DagNodeSpec {
                id: "after-pay".to_owned(),
                depends_on: vec!["pay-step".to_owned()],
                kind: DagNodeKind::Noop {
                    output: "done".to_owned(),
                },
            },
        ],
    };

    let report = engine
        .run(
            &AuthContext::local_community("codex"),
            CallerSource::McpAgent,
            &spec,
        )
        .await
        .unwrap();

    assert!(!report.is_complete());
    assert_eq!(report.waiting_approval_nodes(), vec!["pay-step"]);
    assert_eq!(
        report.nodes["pay-step"].state,
        DagNodeState::WaitingApproval
    );
    assert_eq!(report.nodes["after-pay"].state, DagNodeState::Pending);

    let hand_id = report.nodes["pay-step"]
        .hand_id
        .as_ref()
        .expect("paused browser node should retain hand_id");
    let hand = supervisor
        .get_hand(CallerSource::HumanLocal, hand_id)
        .await
        .unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);
}
