#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sahasra_core::{
    ActKind, ActRequest, AuthContext, BrowserEngine, CallerSource, CreateHandRequest, DaemonEvent,
    Edition, EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig, HandId,
    HandState, InteractionMode, SahasraPaths, SnapshotMode, SnapshotRequest,
};
use sahasra_proto::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyInputEvent, MockPage, MouseButton,
    PointerInputEvent, RawAxNode, ScreencastConfig, StorageSnapshot,
};
use sahasra_runtime::{BudgetWatermark, HandSupervisor, MockDriverFactory};
use sahasra_vault::VaultStore;
use tempfile::TempDir;
use tokio::sync::broadcast;

fn checkout_page() -> MockPage {
    MockPage::new(
        "https://shop.example.com/checkout",
        "Checkout",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Order Summary".to_owned(),
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Promo code".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Apply".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(3),
                ..RawAxNode::default()
            },
        ],
    )
}

fn dashboard_page() -> MockPage {
    MockPage::new(
        "https://app.example.com/dashboard",
        "Dashboard",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Workspace Dashboard".to_owned(),
                backend_dom_node_id: Some(10),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Refresh".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(11),
                ..RawAxNode::default()
            },
        ],
    )
}

fn create_req(
    name: &str,
    enclave: &str,
    url: Option<&str>,
    interaction_mode: InteractionMode,
) -> CreateHandRequest {
    CreateHandRequest {
        name: name.to_owned(),
        enclave: enclave.to_owned(),
        url: url.map(ToOwned::to_owned),
        engine_mode: EngineMode::Full,
        interaction_mode,
    }
}

async fn make_supervisor(
    config: GlobalConfig,
    factory: Arc<MockDriverFactory>,
) -> (TempDir, VaultStore, HandSupervisor) {
    let tmp = TempDir::new().unwrap();
    let paths = SahasraPaths::from_home(tmp.path().join("sahasra"));
    let vault = VaultStore::open_in_memory().await.unwrap();
    let supervisor = HandSupervisor::with_defaults(config, paths, vault.clone(), factory);
    supervisor.initialize().await.unwrap();
    (tmp, vault, supervisor)
}

fn drain_events(rx: &mut broadcast::Receiver<DaemonEvent>) -> Vec<DaemonEvent> {
    let mut events = Vec::new();
    while let Ok(evt) = rx.try_recv() {
        events.push(evt);
    }
    events
}

#[tokio::test]
async fn create_navigate_snapshot_diff_act_interaction_mode_and_close() {
    let factory = Arc::new(
        MockDriverFactory::new()
            .with_initial_rss_mb(180)
            .with_page(checkout_page()),
    );
    let (_tmp, vault, supervisor) =
        make_supervisor(GlobalConfig::default(), Arc::clone(&factory)).await;
    let mut events_rx = supervisor.subscribe_events();
    let auth = AuthContext::local_community("claude-code");

    let created = supervisor
        .create_hand(
            &auth,
            CallerSource::McpAgent,
            create_req(
                "checkout-bot",
                "default",
                Some("https://shop.example.com/checkout"),
                InteractionMode::Observe,
            ),
        )
        .await
        .unwrap();
    assert_eq!(created.hand_id, HandId::new("h1"));
    assert_eq!(created.state, HandState::Running);
    assert_eq!(created.rss_mb, 180);

    let health = supervisor.health(Edition::Community, 42);
    assert_eq!(health.status, "ok");
    assert_eq!(health.uptime_secs, 42);
    assert_eq!(health.active_hands, 1);
    assert_eq!(health.total_rss_mb, 180);
    assert_eq!(
        supervisor.budget_snapshot().watermark,
        BudgetWatermark::Normal
    );

    let full = supervisor
        .snapshot(
            &auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &SnapshotRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(full.rev, 1);
    assert_eq!(full.nodes.len(), 3);
    assert_eq!(full.nodes[1].handle, "@h1:e2");

    let diff_unchanged = supervisor
        .snapshot(
            &auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
            },
        )
        .await
        .unwrap();
    assert!(!diff_unchanged.changed);

    let act_resp = supervisor
        .act(
            &auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: "@h1:e2".to_owned(),
                        text: "SAVE10".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: "@h1:e3".to_owned(),
                    },
                ],
            },
        )
        .await
        .unwrap();
    assert_eq!(act_resp.applied, 2);

    let events = drain_events(&mut events_rx);
    assert!(events.iter().any(|evt| matches!(
        evt,
        DaemonEvent::CursorMoved {
            hand_id,
            actor,
            target_handle: Some(handle),
            ..
        } if hand_id == &created.hand_id && actor == "claude-code" && handle == "@h1:e3"
    )));

    let diff_changed = supervisor
        .snapshot(
            &auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
            },
        )
        .await
        .unwrap();
    assert!(diff_changed.changed);
    assert_eq!(diff_changed.rev, 2);
    assert!(diff_changed.text.contains("SAVE10"));

    let switched = supervisor
        .set_interaction_mode(&created.hand_id, InteractionMode::Headless)
        .await
        .unwrap();
    assert_eq!(switched.interaction_mode, InteractionMode::Headless);

    let closed = supervisor
        .close_hand(&auth, &created.hand_id)
        .await
        .unwrap();
    assert_eq!(closed.state, HandState::Closed);
    assert_eq!(closed.rss_mb, 0);
    assert!(vault.get_hand(&created.hand_id).await.unwrap().is_some());

    let double_close = supervisor
        .close_hand(&auth, &created.hand_id)
        .await
        .unwrap_err();
    assert_eq!(double_close.code(), ErrorCode::InvalidStateTransition);
}

#[tokio::test]
async fn zero_restart_takeover_freezes_mcp_preserves_driver_and_restores_mode() {
    let factory = Arc::new(
        MockDriverFactory::new()
            .with_initial_rss_mb(180)
            .with_page(checkout_page()),
    );
    let (_tmp, _vault, supervisor) =
        make_supervisor(GlobalConfig::default(), Arc::clone(&factory)).await;
    let agent_auth = AuthContext::local_community("claude-code");
    let human_auth = AuthContext::local_community("local-user");

    let created = supervisor
        .create_hand(
            &agent_auth,
            CallerSource::McpAgent,
            create_req(
                "takeover-hand",
                "default",
                Some("https://shop.example.com/checkout"),
                InteractionMode::Observe,
            ),
        )
        .await
        .unwrap();
    let driver = factory.driver_for(&created.hand_id).await.unwrap();
    assert_eq!(factory.launch_count(), 1);

    // Zero-restart Takeover: Running -> Paused(Takeover), backing driver stays live!
    let taken_over = supervisor
        .takeover(&human_auth, &created.hand_id, Some("solve 2FA".to_owned()))
        .await
        .unwrap();
    assert_eq!(taken_over.state, HandState::Paused);
    assert_eq!(taken_over.interaction_mode, InteractionMode::Takeover);
    assert_eq!(factory.launch_count(), 1);
    assert!(!driver.is_closed().await);

    // MCP writes rejected with HAND_IN_TAKEOVER while paused
    let frozen = supervisor
        .act(
            &agent_auth,
            CallerSource::McpAgent,
            &created.hand_id,
            &ActRequest {
                actions: vec![ActKind::Key {
                    key: "Enter".to_owned(),
                }],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(frozen.code(), ErrorCode::PolicyDenied);
    assert!(frozen.to_string().contains("HAND_IN_TAKEOVER"));

    // Human screencast + pointer/key input passthrough succeeds during Takeover
    let mut frame_rx = supervisor
        .start_screencast(
            CallerSource::HumanLocal,
            &created.hand_id,
            ScreencastConfig::focus_preset(),
        )
        .await
        .unwrap();
    assert_eq!(frame_rx.recv().await.unwrap().width, 1280);
    supervisor
        .dispatch_pointer_input(
            CallerSource::HumanLocal,
            &created.hand_id,
            PointerInputEvent::down(320.0, 240.0, MouseButton::Left),
        )
        .await
        .unwrap();
    supervisor
        .dispatch_key_input(
            CallerSource::HumanLocal,
            &created.hand_id,
            KeyInputEvent::key_down("Enter"),
        )
        .await
        .unwrap();
    supervisor
        .stop_screencast(CallerSource::HumanLocal, &created.hand_id)
        .await
        .unwrap();
    assert_eq!(driver.recorded_pointer_events().await.len(), 1);

    // Zero-restart Resume restores Observe mode, refreshes snapshot, keeps exact same driver!
    let resumed = supervisor
        .resume(
            &human_auth,
            &created.hand_id,
            true,
            Some("2FA completed".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.interaction_mode, InteractionMode::Observe);
    assert_eq!(resumed.snapshot_rev, 1);
    assert_eq!(factory.launch_count(), 1);
    assert!(!driver.is_closed().await);

    // MCP writes succeed again after hand-back
    let post = supervisor
        .act(
            &agent_auth,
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
    assert_eq!(post.applied, 1);
}

#[tokio::test]
async fn hibernate_and_session_resume_restore_url_cookies_and_local_storage() {
    let factory = Arc::new(
        MockDriverFactory::new()
            .with_initial_rss_mb(180)
            .with_page(checkout_page()),
    );
    let (_tmp, vault, supervisor) =
        make_supervisor(GlobalConfig::default(), Arc::clone(&factory)).await;
    let auth = AuthContext::local_community("local-user");

    let created = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req(
                "hib-hand",
                "default",
                Some("https://shop.example.com/checkout"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();

    let driver_before = factory.driver_for(&created.hand_id).await.unwrap();
    let mut expected_ls = BTreeMap::new();
    expected_ls.insert("cart_id".to_owned(), "cart_991".to_owned());
    expected_ls.insert("promo".to_owned(), "SAVE10".to_owned());
    let seeded_storage = StorageSnapshot {
        url: "https://shop.example.com/checkout".to_owned(),
        cookies: vec![CookieRecord {
            name: "session_token".to_owned(),
            value: "tok_secret_123".to_owned(),
            domain: "shop.example.com".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: true,
            same_site: Some("Lax".to_owned()),
            expires: None,
        }],
        local_storage: expected_ls.clone(),
    };
    driver_before.import_storage(&seeded_storage).await.unwrap();

    // Hibernate persists checkpoint, closes driver, zeroes RSS
    let hibernated = supervisor.hibernate(&auth, &created.hand_id).await.unwrap();
    assert_eq!(hibernated.state, HandState::Hibernated);
    assert_eq!(hibernated.rss_mb, 0);
    assert_eq!(hibernated.pid, None);
    assert!(driver_before.is_closed().await);
    assert_eq!(supervisor.budget_snapshot().active_hands, 0);
    assert_eq!(supervisor.budget_snapshot().used_mb, 0);

    let saved_cp = vault
        .load_checkpoint(&created.hand_id)
        .await
        .unwrap()
        .expect("checkpoint should exist in VaultStore");
    assert_eq!(saved_cp.url, "https://shop.example.com/checkout");

    // Session Resume relaunches a fresh driver and restores URL + cookies + localStorage
    let resumed = supervisor
        .resume(&auth, &created.hand_id, true, Some("restored".to_owned()))
        .await
        .unwrap();
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.rss_mb, 180);
    assert_eq!(
        resumed.url.as_deref(),
        Some("https://shop.example.com/checkout")
    );
    assert_eq!(factory.launch_count(), 2);

    let driver_after = factory.driver_for(&created.hand_id).await.unwrap();
    assert!(!Arc::ptr_eq(&driver_before, &driver_after));
    let restored = driver_after.export_storage().await.unwrap();
    assert_eq!(restored.url, seeded_storage.url);
    assert_eq!(restored.cookies, seeded_storage.cookies);
    assert_eq!(restored.local_storage, expected_ls);
}

#[tokio::test]
async fn human_only_enclave_is_hidden_and_denied_for_mcp_and_external_api() {
    let factory = Arc::new(MockDriverFactory::new().with_page(dashboard_page()));
    let (_tmp, _vault, supervisor) = make_supervisor(GlobalConfig::default(), factory).await;
    let human_auth = AuthContext::local_community("local-user");
    let mcp_auth = AuthContext::local_community("codex");

    let mut bank = EnclaveConfig::default_for("personal-bank");
    bank.policy.mode = EnclavePolicyMode::HumanOnly;
    supervisor.register_enclave(bank).await.unwrap();

    assert!(
        supervisor
            .list_enclaves(CallerSource::HumanLocal)
            .await
            .unwrap()
            .iter()
            .any(|e| e.enclave.name == "personal-bank")
    );
    assert!(
        !supervisor
            .list_enclaves(CallerSource::McpAgent)
            .await
            .unwrap()
            .iter()
            .any(|e| e.enclave.name == "personal-bank")
    );
    assert!(
        !supervisor
            .list_enclaves(CallerSource::ExternalApi)
            .await
            .unwrap()
            .iter()
            .any(|e| e.enclave.name == "personal-bank")
    );

    let bank_hand = supervisor
        .create_hand(
            &human_auth,
            CallerSource::HumanLocal,
            create_req(
                "my-bank",
                "personal-bank",
                Some("https://app.example.com/dashboard"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();

    // MCP cannot create, list, inspect, or snapshot inside `human_only`
    assert_eq!(
        supervisor
            .create_hand(
                &mcp_auth,
                CallerSource::McpAgent,
                create_req(
                    "agent-bank",
                    "personal-bank",
                    None,
                    InteractionMode::Headless
                ),
            )
            .await
            .unwrap_err()
            .code(),
        ErrorCode::PolicyDenied
    );
    assert!(
        supervisor
            .list_hands(CallerSource::McpAgent, None, None)
            .await
            .unwrap()
            .iter()
            .all(|h| h.hand_id != bank_hand.hand_id)
    );
    assert_eq!(
        supervisor
            .get_hand(CallerSource::McpAgent, &bank_hand.hand_id)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        supervisor
            .snapshot(
                &mcp_auth,
                CallerSource::McpAgent,
                &bank_hand.hand_id,
                &SnapshotRequest::default(),
            )
            .await
            .unwrap_err()
            .code(),
        ErrorCode::PolicyDenied
    );
}

#[tokio::test]
async fn supervised_enclave_auto_pauses_on_urls_and_actions_and_emits_takeover_requested() {
    let factory = Arc::new(
        MockDriverFactory::new()
            .with_page(checkout_page())
            .with_page(dashboard_page()),
    );
    let (_tmp, _vault, supervisor) = make_supervisor(GlobalConfig::default(), factory).await;
    let mut events_rx = supervisor.subscribe_events();
    let human_auth = AuthContext::local_community("local-user");
    let mcp_auth = AuthContext::local_community("codex");

    let mut prod = EnclaveConfig::default_for("prod-ops");
    prod.policy.mode = EnclavePolicyMode::Supervised;
    prod.policy.pause_on_urls = vec!["*/checkout*".to_owned()];
    prod.policy.pause_on_actions = vec!["click".to_owned()];
    supervisor.register_enclave(prod).await.unwrap();

    let hand = supervisor
        .create_hand(
            &mcp_auth,
            CallerSource::McpAgent,
            create_req(
                "ops-agent",
                "prod-ops",
                Some("https://app.example.com/dashboard"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();
    let snap = supervisor
        .snapshot(
            &mcp_auth,
            CallerSource::McpAgent,
            &hand.hand_id,
            &SnapshotRequest::default(),
        )
        .await
        .unwrap();
    let refresh_btn = snap.nodes[1].handle.clone();
    let _ = drain_events(&mut events_rx);

    // 1. Trigger `pause_on_urls`
    let url_err = supervisor
        .act(
            &mcp_auth,
            CallerSource::McpAgent,
            &hand.hand_id,
            &ActRequest {
                actions: vec![ActKind::Navigate {
                    url: "https://shop.example.com/checkout".to_owned(),
                }],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(url_err.code(), ErrorCode::PolicyDenied);
    assert!(url_err.to_string().contains("POLICY_TAKEOVER_REQUIRED"));

    let paused = supervisor
        .get_hand(CallerSource::HumanLocal, &hand.hand_id)
        .await
        .unwrap();
    assert_eq!(paused.state, HandState::Paused);
    assert_eq!(paused.interaction_mode, InteractionMode::Takeover);
    assert_eq!(
        paused.url.as_deref(),
        Some("https://app.example.com/dashboard")
    );
    assert!(drain_events(&mut events_rx).iter().any(|evt| matches!(
        evt,
        DaemonEvent::TakeoverRequested { hand_id, .. } if hand_id == &hand.hand_id
    )));

    // 2. Resume and trigger `pause_on_actions` (`click`)
    supervisor
        .resume(&human_auth, &hand.hand_id, false, None)
        .await
        .unwrap();
    let _ = drain_events(&mut events_rx);

    let act_err = supervisor
        .act(
            &mcp_auth,
            CallerSource::McpAgent,
            &hand.hand_id,
            &ActRequest {
                actions: vec![ActKind::Click {
                    handle: refresh_btn,
                }],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(act_err.code(), ErrorCode::PolicyDenied);
    assert!(act_err.to_string().contains("POLICY_TAKEOVER_REQUIRED"));
    assert_eq!(
        supervisor
            .get_hand(CallerSource::HumanLocal, &hand.hand_id)
            .await
            .unwrap()
            .state,
        HandState::Paused
    );
    assert!(drain_events(&mut events_rx).iter().any(|evt| matches!(
        evt,
        DaemonEvent::TakeoverRequested { hand_id, .. } if hand_id == &hand.hand_id
    )));
}

#[tokio::test]
async fn eco_mode_guard_and_cow_clone_from_profile_cloning() {
    let factory = Arc::new(MockDriverFactory::new().with_initial_rss_mb(160));
    let (_tmp, _vault, supervisor) = make_supervisor(GlobalConfig::default(), factory).await;
    let auth = AuthContext::local_community("local-user");

    // Eco mode rejected cleanly in MVP unless explicitly enabled
    let eco_err = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            CreateHandRequest {
                name: "eco-test".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(eco_err.code(), ErrorCode::InvalidConfig);
    assert!(eco_err.to_string().contains("ENGINE_NOT_ENABLED_IN_MVP"));

    // cow_clone_from clones source enclave profile on hand creation
    let base_profile = supervisor
        .profiles()
        .ensure_enclave_dirs("base")
        .await
        .unwrap();
    tokio::fs::write(base_profile.join("Cookies"), b"cloned-session")
        .await
        .unwrap();
    supervisor
        .register_enclave(EnclaveConfig::default_for("base"))
        .await
        .unwrap();

    let mut worker_enclave = EnclaveConfig::default_for("worker-cow");
    worker_enclave.enclave.cow_clone_from = Some("base".to_owned());
    supervisor.register_enclave(worker_enclave).await.unwrap();

    let hand = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req("w1", "worker-cow", None, InteractionMode::Headless),
        )
        .await
        .unwrap();
    assert_eq!(hand.state, HandState::Running);
    assert_eq!(
        tokio::fs::read_to_string(
            supervisor
                .profiles()
                .profile_dir("worker-cow")
                .join("Cookies")
        )
        .await
        .unwrap(),
        "cloned-session"
    );

    // Explicit eco opt-in succeeds and enforces non-takeover capability check
    let eco_tmp = TempDir::new().unwrap();
    let eco_paths = SahasraPaths::from_home(eco_tmp.path().join("eco-home"));
    let eco_vault = VaultStore::open_in_memory().await.unwrap();
    let eco_factory = Arc::new(
        MockDriverFactory::new()
            .with_capabilities(DriverCapabilities::for_engine(BrowserEngine::Obscura)),
    );
    let eco_sup =
        HandSupervisor::with_defaults(GlobalConfig::default(), eco_paths, eco_vault, eco_factory)
            .with_eco_engine_enabled(true);
    eco_sup.initialize().await.unwrap();

    let eco_hand = eco_sup
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            CreateHandRequest {
                name: "eco-worker".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await
        .unwrap();
    assert_eq!(eco_hand.engine_mode, EngineMode::Eco);
    assert_eq!(eco_hand.engine, BrowserEngine::Obscura);
    assert_eq!(
        eco_sup
            .takeover(&auth, &eco_hand.hand_id, None)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::PolicyDenied
    );
}

#[tokio::test]
async fn ram_budget_auto_hibernates_lru_and_shutdown_all_closes_live_hands() {
    let factory = Arc::new(MockDriverFactory::new().with_initial_rss_mb(300));
    let config = GlobalConfig {
        max_ram_mb: 650,
        max_concurrent_hands: 4,
        ..GlobalConfig::default()
    };
    let (_tmp, _vault, supervisor) = make_supervisor(config, Arc::clone(&factory)).await;
    let auth = AuthContext::local_community("local-user");

    let h1 = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req(
                "w1",
                "default",
                Some("https://example.com/1"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();
    let h2 = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req(
                "w2",
                "default",
                Some("https://example.com/2"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();
    supervisor.set_hand_pinned(&h2.hand_id, true).await.unwrap();

    // Launching h3 (300 MiB) exceeds 650 MiB -> auto-hibernates h1 while sparing pinned h2
    let h3 = supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req(
                "w3",
                "default",
                Some("https://example.com/3"),
                InteractionMode::Headless,
            ),
        )
        .await
        .unwrap();
    assert_eq!(h3.state, HandState::Running);
    let h1_after = supervisor
        .get_hand(CallerSource::HumanLocal, &h1.hand_id)
        .await
        .unwrap();
    assert_eq!(h1_after.state, HandState::Hibernated);
    assert_eq!(h1_after.rss_mb, 0);

    // Put h3 in Takeover -> both active hands (h2 pinned + h3 takeover) are protected -> Reject
    supervisor
        .takeover(&auth, &h3.hand_id, Some("inspect".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        supervisor
            .create_hand(
                &auth,
                CallerSource::HumanLocal,
                create_req("w4", "default", None, InteractionMode::Headless),
            )
            .await
            .unwrap_err()
            .code(),
        ErrorCode::RamBudgetExceeded
    );

    // shutdown_all cleanly closes all live hands (h2 Running + h3 Paused) and preserves h1 Hibernated
    let h2_driver = factory.driver_for(&h2.hand_id).await.unwrap();
    let h3_driver = factory.driver_for(&h3.hand_id).await.unwrap();
    let closed_count = supervisor.shutdown_all().await.unwrap();
    assert_eq!(closed_count, 2);
    assert!(h2_driver.is_closed().await);
    assert!(h3_driver.is_closed().await);
    assert_eq!(supervisor.budget_snapshot().active_hands, 0);
    assert_eq!(supervisor.budget_snapshot().used_mb, 0);
    assert_eq!(
        supervisor
            .get_hand(CallerSource::HumanLocal, &h2.hand_id)
            .await
            .unwrap()
            .state,
        HandState::Closed
    );
    assert_eq!(
        supervisor
            .get_hand(CallerSource::HumanLocal, &h3.hand_id)
            .await
            .unwrap()
            .state,
        HandState::Closed
    );
    assert_eq!(
        supervisor
            .get_hand(CallerSource::HumanLocal, &h1.hand_id)
            .await
            .unwrap()
            .state,
        HandState::Hibernated
    );
}

#[tokio::test]
async fn restart_recovery_advances_monotonic_ids_and_resumes_hibernated_hand() {
    let tmp = TempDir::new().unwrap();
    let paths = SahasraPaths::from_home(tmp.path().join("sahasra"));
    let db_path = paths.db_path.clone();
    let auth = AuthContext::local_community("local-user");

    {
        let vault = VaultStore::open(&db_path).await.unwrap();
        let factory = Arc::new(MockDriverFactory::new().with_initial_rss_mb(140));
        let sup1 = HandSupervisor::with_defaults(
            GlobalConfig::default(),
            paths.clone(),
            vault.clone(),
            factory,
        );
        sup1.initialize().await.unwrap();

        let h1 = sup1
            .create_hand(
                &auth,
                CallerSource::HumanLocal,
                create_req(
                    "persisted-hib",
                    "default",
                    Some("https://example.com/saved"),
                    InteractionMode::Headless,
                ),
            )
            .await
            .unwrap();
        let _h2 = sup1
            .create_hand(
                &auth,
                CallerSource::HumanLocal,
                create_req(
                    "crashed-live",
                    "default",
                    Some("https://example.com/live"),
                    InteractionMode::Headless,
                ),
            )
            .await
            .unwrap();
        sup1.hibernate(&auth, &h1.hand_id).await.unwrap();
        vault.close().await;
    }

    let vault = VaultStore::open(&db_path).await.unwrap();
    let factory = Arc::new(MockDriverFactory::new().with_initial_rss_mb(140));
    let sup2 =
        HandSupervisor::with_defaults(GlobalConfig::default(), paths, vault.clone(), factory);
    sup2.initialize().await.unwrap();

    assert_eq!(
        sup2.get_hand(CallerSource::HumanLocal, &HandId::new("h1"))
            .await
            .unwrap()
            .state,
        HandState::Hibernated
    );
    assert_eq!(
        sup2.get_hand(CallerSource::HumanLocal, &HandId::new("h2"))
            .await
            .unwrap()
            .state,
        HandState::Failed
    );

    let resumed = sup2
        .resume(&auth, &HandId::new("h1"), false, None)
        .await
        .unwrap();
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.url.as_deref(), Some("https://example.com/saved"));

    let h3 = sup2
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            create_req("fresh", "default", None, InteractionMode::Headless),
        )
        .await
        .unwrap();
    assert_eq!(h3.hand_id, HandId::new("h3"));

    let running = sup2
        .list_hands(
            CallerSource::HumanLocal,
            Some(HandState::Running),
            Some("default"),
        )
        .await
        .unwrap();
    assert_eq!(running.len(), 2);

    let nav = sup2
        .navigate(
            &auth,
            CallerSource::HumanLocal,
            &h3.hand_id,
            "https://docs.rs/tokio",
        )
        .await
        .unwrap();
    assert_eq!(nav.url, "https://docs.rs/tokio");

    sup2.shutdown_all().await.unwrap();
    vault.close().await;
}
