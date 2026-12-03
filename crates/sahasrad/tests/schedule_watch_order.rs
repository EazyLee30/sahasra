//! End-to-end integration tests for `sahasrad` Scheduled Watch-and-Order & Human-in-the-Loop
//! Payment Handoff (`/v1/schedules*`), including real local shop + real Chromium E2E tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Html;
use axum::routing::get;
use chrono::Utc;
use http_body_util::BodyExt as _;
use sahasra_core::{
    ApiEnvelope, EngineMode, GlobalConfig, HandState, HandSummary, InteractionMode,
};
use sahasra_runtime::discover_chromium;
use sahasrad::{
    AppState, CancelScheduleResponse, CompleteScheduleRequest, CreateScheduleRequest,
    ExecutionProfile, HumanHandoffMode, LiveChromiumBackend, ScheduleTaskSummary, WatchActionStep,
    WatchCondition, WatchTaskState, WatchTrigger, build_router,
};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep};
use tower::ServiceExt as _;

async fn call_json<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, ApiEnvelope<Resp>) {
    let mut builder = Request::builder().method(method).uri(uri);
    let payload = if let Some(val) = body {
        builder = builder.header("content-type", "application/json");
        serde_json::to_vec(&val).unwrap()
    } else {
        Vec::new()
    };
    let req = builder.body(Body::from(payload)).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).unwrap();
    (status, env)
}

async fn wait_for_schedule_state(
    router: &Router,
    schedule_id: &str,
    target: WatchTaskState,
    timeout: Duration,
) -> ScheduleTaskSummary {
    let deadline = Instant::now() + timeout;
    loop {
        let (_, env) = call_json::<ScheduleTaskSummary>(
            router,
            Method::GET,
            &format!("/v1/schedules/{schedule_id}"),
            None,
        )
        .await;
        let summary = env.data.expect("schedule summary");
        if summary.state == target || summary.state == WatchTaskState::Failed {
            return summary;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for schedule `{schedule_id}` to reach `{target:?}`; last={summary:?}"
        );
        sleep(Duration::from_millis(60)).await;
    }
}

#[tokio::test]
async fn simulated_at_countdown_manual_trigger_payment_handoff_and_cancel() {
    let state = AppState::local_default(GlobalConfig::default(), "mem://schedules");
    let router = build_router(state);

    let future_time = Utc::now() + chrono::Duration::minutes(10);
    let create_req = CreateScheduleRequest {
        name: "10am-drop".to_owned(),
        enclave: Some("default".to_owned()),
        url: "https://shop.example/drop".to_owned(),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at: future_time,
            prewarm_secs: 30,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::StandardBrowser,
        calibrate_server_clock: false,
        protocol_probe: None,
        protocol_action: None,
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status, created_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&create_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let created = created_env.data.unwrap();
    assert_eq!(created.state, WatchTaskState::Scheduled);
    assert!(created.countdown_secs.unwrap_or(0) > 500);

    // Manually trigger immediately -> should execute and pause in WaitingHumanPayment with Takeover.
    let (trig_status, _) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        &format!("/v1/schedules/{}/trigger", created.schedule_id),
        None,
    )
    .await;
    assert_eq!(trig_status, StatusCode::OK);

    let waiting = wait_for_schedule_state(
        &router,
        &created.schedule_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(waiting.state, WatchTaskState::WaitingHumanPayment);
    assert!(waiting.takeover_token.is_some());
    let hand_id = waiting.hand_id.expect("hand created");

    // Verify underlying Hand is genuinely paused in Takeover waiting for the human to pay.
    let (_, hand_env) =
        call_json::<HandSummary>(&router, Method::GET, &format!("/v1/hands/{hand_id}"), None).await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);

    // Human completes order after paying.
    let (comp_status, comp_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        &format!("/v1/schedules/{}/complete", created.schedule_id),
        Some(
            serde_json::to_value(CompleteScheduleRequest {
                note: Some("paid manually via QR".to_owned()),
                resume_after_verification: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(comp_status, StatusCode::OK);
    assert_eq!(comp_env.data.unwrap().state, WatchTaskState::Completed);

    // List and delete cleanup.
    let (_, list_env) =
        call_json::<Vec<ScheduleTaskSummary>>(&router, Method::GET, "/v1/schedules", None).await;
    assert_eq!(list_env.data.unwrap().len(), 1);

    let (del_status, del_env) = call_json::<CancelScheduleResponse>(
        &router,
        Method::DELETE,
        &format!("/v1/schedules/{}", created.schedule_id),
        None,
    )
    .await;
    assert_eq!(del_status, StatusCode::OK);
    assert!(del_env.data.unwrap().cancelled);
}

async fn spawn_mock_restock_shop() -> (
    std::net::SocketAddr,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let item_hits = Arc::new(AtomicUsize::new(0));
    let checkout_hits = Arc::new(AtomicUsize::new(0));
    let item_hits_route = Arc::clone(&item_hits);
    let checkout_hits_route = Arc::clone(&checkout_hits);

    let shop_app = Router::new()
        .route(
            "/item",
            get(move || {
                let hits = item_hits_route.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    if hits == 1 {
                        Html(
                            "<!doctype html><html><head><title>限量商品 - 缺货</title></head>\
                             <body><h1>限量商品</h1><p>当前已售罄 (Out of Stock)</p></body></html>",
                        )
                    } else {
                        Html(
                            "<!doctype html><html><head><title>限量商品 - 现货开抢</title></head>\
                             <body><h1>限量商品</h1><p>现货充足</p>\
                             <a id=\"buy\" href=\"/checkout\">立即购买</a></body></html>",
                        )
                    }
                }
            }),
        )
        .route(
            "/checkout",
            get(move || {
                checkout_hits_route.fetch_add(1, Ordering::SeqCst);
                async move {
                    Html(
                        "<!doctype html><html><head><title>待付款结算页</title></head>\
                         <body><h1>订单已生成，等待真人确认付款</h1></body></html>",
                    )
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shop_app).await;
    });
    (shop_addr, checkout_hits, shop_handle)
}

#[tokio::test]
async fn live_chromium_eco_restock_watch_upgrades_to_full_clicks_buy_and_waits_for_human_payment() {
    if discover_chromium(None).is_err() {
        eprintln!("SKIP live_chromium_eco_restock_watch: Chrome/Chromium not installed");
        return;
    }

    let (shop_addr, checkout_hits, shop_handle) = spawn_mock_restock_shop().await;

    let backend = Arc::new(LiveChromiumBackend::new(
        GlobalConfig::default(),
        "mem://live-shop",
    ));
    let state = AppState::new(Arc::clone(&backend) as Arc<dyn sahasrad::ControlPlaneBackend>);
    let router = build_router(state.clone());

    let create_req = CreateScheduleRequest {
        name: "gpu-restock-watch".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::Poll {
            interval_ms: 500,
            max_attempts: Some(6),
            watch_mode: EngineMode::Eco,
            condition: WatchCondition::TextContains {
                needle: "立即购买".to_owned(),
                case_sensitive: false,
            },
        },
        pre_payment_actions: vec![
            WatchActionStep::ClickText {
                name_contains: "立即购买".to_owned(),
                role: None,
            },
            WatchActionStep::WaitMs { ms: 250 },
        ],
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::StandardBrowser,
        calibrate_server_clock: false,
        protocol_probe: None,
        protocol_action: None,
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status, created_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&create_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let schedule_id = created_env.data.unwrap().schedule_id;

    let waiting = wait_for_schedule_state(
        &router,
        &schedule_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(20),
    )
    .await;

    assert_eq!(
        waiting.state,
        WatchTaskState::WaitingHumanPayment,
        "summary={waiting:?}"
    );
    assert!(
        waiting.attempts >= 2,
        "expected at least 2 watch polls, got {}",
        waiting.attempts
    );
    assert!(waiting.takeover_token.is_some());
    assert!(
        checkout_hits.load(Ordering::SeqCst) >= 1,
        "expected Buy Now click to navigate to /checkout"
    );

    let hand_id = waiting.hand_id.clone().expect("live hand_id");
    let (_, hand_env) =
        call_json::<HandSummary>(&router, Method::GET, &format!("/v1/hands/{hand_id}"), None).await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.engine_mode, EngineMode::Full);
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);
    assert!(
        hand.url
            .as_deref()
            .unwrap_or_default()
            .contains("/checkout"),
        "expected Hand parked on /checkout for human payment, got {:?}",
        hand.url
    );

    state.scheduler().cancel_all().await;
    backend.shutdown().await;
    shop_handle.abort();
}

#[tokio::test]
async fn live_chromium_captcha_guard_halts_and_resumes_after_human_verification() {
    if discover_chromium(None).is_err() {
        eprintln!("SKIP live_chromium_captcha_guard: Chrome/Chromium not installed");
        return;
    }

    let verified = Arc::new(AtomicBool::new(false));
    let verified_route = Arc::clone(&verified);
    let shop_app = Router::new().route(
        "/gated",
        get(move || {
            let is_verified = verified_route.load(Ordering::SeqCst);
            async move {
                if is_verified {
                    Html(
                        "<!doctype html><html><head><title>验证通过 - 结算</title></head>\
                         <body><h1>已进入待付款页</h1></body></html>",
                    )
                } else {
                    Html(
                        "<!doctype html><html><head><title>安全验证</title></head>\
                         <body><h1>请完成人机验证 (CAPTCHA)</h1>\
                         <button>立即购买</button></body></html>",
                    )
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shop_app).await;
    });

    let backend = Arc::new(LiveChromiumBackend::new(
        GlobalConfig::default(),
        "mem://live-captcha",
    ));
    let state = AppState::new(Arc::clone(&backend) as Arc<dyn sahasrad::ControlPlaneBackend>);
    let router = build_router(state.clone());

    let create_req = CreateScheduleRequest {
        name: "captcha-guarded-drop".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/gated"),
        existing_hand_id: None,
        trigger: WatchTrigger::Poll {
            interval_ms: 500,
            max_attempts: Some(4),
            watch_mode: EngineMode::Eco,
            condition: WatchCondition::Always,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::StandardBrowser,
        calibrate_server_clock: false,
        protocol_probe: None,
        protocol_action: None,
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status, created_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&create_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let schedule_id = created_env.data.unwrap().schedule_id;

    // Must halt in WaitingHumanVerification (never bypass CAPTCHA!).
    let halted = wait_for_schedule_state(
        &router,
        &schedule_id,
        WatchTaskState::WaitingHumanVerification,
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(halted.state, WatchTaskState::WaitingHumanVerification);
    assert!(halted.takeover_token.is_some());

    // Simulate human completing CAPTCHA and resuming the workflow.
    verified.store(true, Ordering::SeqCst);
    let (res_status, _) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        &format!("/v1/schedules/{schedule_id}/complete"),
        Some(
            serde_json::to_value(CompleteScheduleRequest {
                note: Some("human solved CAPTCHA".to_owned()),
                resume_after_verification: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(res_status, StatusCode::OK);

    let ready_to_pay = wait_for_schedule_state(
        &router,
        &schedule_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(ready_to_pay.state, WatchTaskState::WaitingHumanPayment);

    state.scheduler().cancel_all().await;
    backend.shutdown().await;
    shop_handle.abort();
}
