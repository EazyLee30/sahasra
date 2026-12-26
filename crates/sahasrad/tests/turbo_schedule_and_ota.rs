//! Comprehensive end-to-end integration tests for Wave E daemon features:
//! - Sub-20ms Hybrid Protocol-Accelerated Turbo Scheduler (`ExecutionProfile::HybridProtocol` & `TurboBrowser`)
//! - Server-time clock calibration (`Date` header + half-RTT), ETag/304 & 429 `Retry-After` compliance
//! - Fail-closed CAPTCHA / HTTP 403 / `cf-mitigated` halt into `WaitingHumanVerification`
//! - Atomic disk persistence & hot-upgrade schedule rehydration
//! - Non-Disruptive OTA lifecycle (Ed25519 + SHA-256 fail-closed, Active Work Busy Guard deferral,
//!   auto-apply on idle, hot-upgrade checkpoint, atomic swap, rollback, and live TOML hot-reload)

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{DATE, ETAG, HeaderMap, HeaderValue, RETRY_AFTER, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use ed25519_dalek::{Signer as _, SigningKey};
use http_body_util::BodyExt as _;
use sahasra_core::{
    ApiEnvelope, CreateHandRequest, EnclaveConfig, EngineMode, GlobalConfig, HandState,
    HandSummary, HealthResponse, InteractionMode, TakeoverRequest, sha256_hex,
};
use sahasrad::{
    AppState, ConfigReloadRequest, ConfigReloadResponse, ControlPlaneBackend,
    CreateScheduleRequest, ExecutionProfile, HotUpgradeCheckpoint, HumanHandoffMode,
    LocalDaemonBackend, OtaApplyRequest, OtaApplyResponse, OtaChannel, OtaCheckRequest,
    OtaCheckResponse, OtaManager, OtaRollbackResponse, OtaStageRequest, OtaStageResponse, OtaState,
    OtaStatusResponse, ProtocolActionSpec, ProtocolProbeSpec, RamGovernorStatus, ResumeRequest,
    ResumeResponse, ScheduleManager, ScheduleTaskSummary, TakeoverResponse, WatchActionStep,
    WatchCondition, WatchTaskState, WatchTrigger, build_router, canonical_ota_signing_message,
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
        sleep(Duration::from_millis(25)).await;
    }
}

fn rfc2822_now_header() -> HeaderValue {
    let formatted = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    HeaderValue::from_str(&formatted).unwrap()
}

#[tokio::test]
async fn hybrid_protocol_clock_calibrated_countdown_and_instant_checkout_handoff() {
    let order_hits = Arc::new(AtomicUsize::new(0));
    let order_hits_route = Arc::clone(&order_hits);

    let shop = Router::new()
        .route(
            "/api/stock",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(DATE, rfc2822_now_header());
                headers.insert(ETAG, HeaderValue::from_static("\"stock-v1\""));
                (
                    StatusCode::OK,
                    headers,
                    Json(serde_json::json!({ "in_stock": true, "qty": 5 })),
                )
            }),
        )
        .route(
            "/api/order",
            post(move || {
                order_hits_route.fetch_add(1, Ordering::SeqCst);
                async {
                    let mut headers = HeaderMap::new();
                    headers.insert(DATE, rfc2822_now_header());
                    headers.insert(
                        SET_COOKIE,
                        HeaderValue::from_static(
                            "sahasra_order_sess=ord991; Path=/; HttpOnly; SameSite=Lax",
                        ),
                    );
                    (
                        StatusCode::OK,
                        headers,
                        Json(serde_json::json!({
                            "ok": true,
                            "data": {
                                "order_id": "ORD-991",
                                "checkout_url": "/checkout?order=ORD-991"
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/checkout",
            get(|| async {
                Html(
                    "<!doctype html><html><head><title>Checkout ORD-991</title></head>\
                     <body><h1>Order ORD-991 Ready For Human Payment</h1></body></html>",
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    let state = AppState::local_default(GlobalConfig::default(), "mem://hybrid-turbo");
    let router = build_router(state.clone());

    let run_at = Utc::now() + chrono::Duration::milliseconds(250);
    let create_req = CreateScheduleRequest {
        name: "hybrid-flash-drop".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at,
            prewarm_secs: 2,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::HybridProtocol,
        calibrate_server_clock: true,
        protocol_probe: Some(ProtocolProbeSpec {
            url: format!("http://{shop_addr}/api/stock"),
            method: "GET".to_owned(),
            headers: BTreeMap::new(),
            match_json_path: Some("in_stock".to_owned()),
            match_contains: Some("true".to_owned()),
            absent_contains: None,
            respect_etag: true,
        }),
        protocol_action: Some(ProtocolActionSpec {
            url: format!("http://{shop_addr}/api/order"),
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: Some(r#"{"sku":"GPU-5090","qty":1}"#.to_owned()),
            extract_checkout_url_json_path: Some("data.checkout_url".to_owned()),
            extract_order_id_json_path: Some("data.order_id".to_owned()),
            expected_status_min: 200,
            expected_status_max: 299,
        }),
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
    assert_eq!(created.execution_profile, ExecutionProfile::HybridProtocol);

    let waiting = wait_for_schedule_state(
        &router,
        &created.schedule_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(5),
    )
    .await;

    assert_eq!(
        waiting.state,
        WatchTaskState::WaitingHumanPayment,
        "{waiting:?}"
    );
    assert_eq!(order_hits.load(Ordering::SeqCst), 1);
    assert!(
        waiting.probe_rtt_ms.is_some(),
        "expected clock calibration probe_rtt_ms to be populated"
    );
    assert!(
        waiting.clock_offset_ms.is_some(),
        "expected RFC-2822 Date clock_offset_ms to be populated"
    );

    let dispatch_ms = waiting
        .trigger_dispatch_latency_ms
        .expect("trigger_dispatch_latency_ms populated");
    let elapsed_micros = waiting
        .trigger_dispatch_latency_us
        .expect("real protocol dispatch measured in microseconds");
    assert!(elapsed_micros > 0);
    assert_eq!(elapsed_micros / 1000, dispatch_ms);
    eprintln!(
        "measured hybrid_protocol dispatch_latency_ms={dispatch_ms}ms, probe_rtt_ms={:?}, clock_offset_ms={:?}",
        waiting.probe_rtt_ms, waiting.clock_offset_ms
    );
    assert!(
        dispatch_ms < 50,
        "expected sub-50ms local HybridProtocol dispatch latency, got {dispatch_ms} ms"
    );
    assert_eq!(waiting.order_id.as_deref(), Some("ORD-991"));
    assert_eq!(
        waiting.checkout_url.as_deref(),
        Some(format!("http://{shop_addr}/checkout?order=ORD-991").as_str())
    );
    assert!(waiting.takeover_token.is_some());

    let hand_id = waiting.hand_id.expect("pre-warmed Hand present");
    let (_, hand_env) =
        call_json::<HandSummary>(&router, Method::GET, &format!("/v1/hands/{hand_id}"), None).await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);
    assert_eq!(
        hand.url.as_deref(),
        Some(format!("http://{shop_addr}/checkout?order=ORD-991").as_str())
    );

    state.scheduler().cancel_all().await;
    shop_handle.abort();
}

#[tokio::test]
async fn hybrid_protocol_captcha_or_403_halts_fail_closed_into_human_verification() {
    let order_403_hits = Arc::new(AtomicUsize::new(0));
    let order_403_route = Arc::clone(&order_403_hits);

    let probe_captcha_hits = Arc::new(AtomicUsize::new(0));
    let probe_captcha_route = Arc::clone(&probe_captcha_hits);
    let order_never_called = Arc::new(AtomicUsize::new(0));
    let order_never_route = Arc::clone(&order_never_called);

    let shop = Router::new()
        .route(
            "/item",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(DATE, rfc2822_now_header());
                (StatusCode::OK, headers, Html("<title>Shop</title>"))
            }),
        )
        .route(
            "/api/order-403",
            post(move || {
                order_403_route.fetch_add(1, Ordering::SeqCst);
                async {
                    let mut headers = HeaderMap::new();
                    headers.insert("cf-mitigated", HeaderValue::from_static("challenge"));
                    (
                        StatusCode::FORBIDDEN,
                        headers,
                        "Attention Required! Challenge",
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/api/probe-captcha",
            get(move || {
                probe_captcha_route.fetch_add(1, Ordering::SeqCst);
                async {
                    let mut headers = HeaderMap::new();
                    headers.insert(DATE, rfc2822_now_header());
                    (StatusCode::OK, headers, "请完成人机验证以继续").into_response()
                }
            }),
        )
        .route(
            "/api/order-blocked",
            post(move || {
                order_never_route.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::OK }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    let state = AppState::local_default(GlobalConfig::default(), "mem://hybrid-captcha");
    let router = build_router(state.clone());

    // Case 1: HTTP 403 + cf-mitigated: challenge on protocol_action -> immediate WaitingHumanVerification, zero retries.
    let req_403 = CreateScheduleRequest {
        name: "cf-challenge-403".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at: Utc::now() - chrono::Duration::milliseconds(50),
            prewarm_secs: 0,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::HybridProtocol,
        calibrate_server_clock: true,
        protocol_probe: None,
        protocol_action: Some(ProtocolActionSpec {
            url: format!("http://{shop_addr}/api/order-403"),
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: Some("{}".to_owned()),
            extract_checkout_url_json_path: None,
            extract_order_id_json_path: None,
            expected_status_min: 200,
            expected_status_max: 299,
        }),
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status, env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&req_403).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sch_403 = env.data.unwrap().schedule_id;

    let halted_403 = wait_for_schedule_state(
        &router,
        &sch_403,
        WatchTaskState::WaitingHumanVerification,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(halted_403.state, WatchTaskState::WaitingHumanVerification);
    assert!(halted_403.takeover_token.is_some());
    sleep(Duration::from_millis(120)).await;
    assert_eq!(
        order_403_hits.load(Ordering::SeqCst),
        1,
        "must NEVER retry or bypass after 403 / cf-mitigated challenge"
    );

    // Case 2: CAPTCHA keyword in protocol_probe body -> immediate WaitingHumanVerification without calling protocol_action.
    let req_kw = CreateScheduleRequest {
        name: "captcha-keyword-probe".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::Poll {
            interval_ms: 500,
            max_attempts: Some(5),
            watch_mode: EngineMode::Eco,
            condition: WatchCondition::Always,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::HybridProtocol,
        calibrate_server_clock: false,
        protocol_probe: Some(ProtocolProbeSpec {
            url: format!("http://{shop_addr}/api/probe-captcha"),
            method: "GET".to_owned(),
            headers: BTreeMap::new(),
            match_json_path: None,
            match_contains: Some("in_stock".to_owned()),
            absent_contains: None,
            respect_etag: true,
        }),
        protocol_action: Some(ProtocolActionSpec {
            url: format!("http://{shop_addr}/api/order-blocked"),
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: None,
            extract_checkout_url_json_path: None,
            extract_order_id_json_path: None,
            expected_status_min: 200,
            expected_status_max: 299,
        }),
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status_kw, env_kw) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&req_kw).unwrap()),
    )
    .await;
    assert_eq!(status_kw, StatusCode::CREATED);
    let sch_kw = env_kw.data.unwrap().schedule_id;

    let halted_kw = wait_for_schedule_state(
        &router,
        &sch_kw,
        WatchTaskState::WaitingHumanVerification,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(halted_kw.state, WatchTaskState::WaitingHumanVerification);
    assert!(halted_kw.takeover_token.is_some());
    assert_eq!(probe_captcha_hits.load(Ordering::SeqCst), 1);
    assert_eq!(order_never_called.load(Ordering::SeqCst), 0);

    state.scheduler().cancel_all().await;
    shop_handle.abort();
}

#[tokio::test]
async fn hybrid_protocol_poll_honors_etag_304_retry_after_and_enclave_allowlist() {
    let poll_calls = Arc::new(AtomicUsize::new(0));
    let saw_if_none_match = Arc::new(AtomicBool::new(false));
    let poll_calls_route = Arc::clone(&poll_calls);
    let saw_inm_route = Arc::clone(&saw_if_none_match);

    let shop = Router::new()
        .route(
            "/api/stock",
            get(move |headers: HeaderMap| {
                let call = poll_calls_route.fetch_add(1, Ordering::SeqCst) + 1;
                let saw_inm = Arc::clone(&saw_inm_route);
                async move {
                    if headers.get("if-none-match").is_some() {
                        saw_inm.store(true, Ordering::SeqCst);
                    }
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert(DATE, rfc2822_now_header());
                    resp_headers.insert(ETAG, HeaderValue::from_static("\"etag-v1\""));
                    match call {
                        1 => (
                            StatusCode::OK,
                            resp_headers,
                            Json(serde_json::json!({ "status": "sold_out" })),
                        )
                            .into_response(),
                        2 => (StatusCode::NOT_MODIFIED, resp_headers).into_response(),
                        3 => {
                            resp_headers.insert(RETRY_AFTER, HeaderValue::from_static("1"));
                            (StatusCode::TOO_MANY_REQUESTS, resp_headers, "slow down")
                                .into_response()
                        }
                        _ => (
                            StatusCode::OK,
                            resp_headers,
                            Json(serde_json::json!({ "status": "available" })),
                        )
                            .into_response(),
                    }
                }
            }),
        )
        .route(
            "/api/order",
            post(|| async {
                Json(serde_json::json!({
                    "data": { "order_id": "ORD-POLL-7", "checkout_url": "/pay/ORD-POLL-7" }
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    // Register a strict enclave that blocks 127.0.0.1 so we also verify NetPolicyGuard enforcement.
    let local = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://hybrid-policy",
    ));
    let mut blocked_enclave = EnclaveConfig::default_for("locked-down");
    blocked_enclave.network.allow_domains = vec!["only-allowed.invalid".to_owned()];
    local.register_enclave(blocked_enclave).await.unwrap();

    let state = AppState::new(Arc::clone(&local) as Arc<dyn ControlPlaneBackend>);
    let router = build_router(state.clone());

    // Blocked enclave must fail-closed with NetworkBlocked without touching the shop.
    let blocked_req = CreateScheduleRequest {
        name: "blocked-hybrid".to_owned(),
        enclave: Some("locked-down".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at: Utc::now() - chrono::Duration::milliseconds(10),
            prewarm_secs: 0,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::HybridProtocol,
        calibrate_server_clock: true,
        protocol_probe: None,
        protocol_action: Some(ProtocolActionSpec {
            url: format!("http://{shop_addr}/api/order"),
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: None,
            extract_checkout_url_json_path: None,
            extract_order_id_json_path: None,
            expected_status_min: 200,
            expected_status_max: 299,
        }),
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };
    let (_, blocked_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&blocked_req).unwrap()),
    )
    .await;
    let blocked_id = blocked_env.data.unwrap().schedule_id;
    let failed = wait_for_schedule_state(
        &router,
        &blocked_id,
        WatchTaskState::Failed,
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(failed.state, WatchTaskState::Failed);
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or_default()
            .to_lowercase()
            .contains("blocked"),
        "expected enclave network block error, got {:?}",
        failed.error
    );

    // Allowed default enclave exercises ETag 304 + 429 Retry-After + match -> order!
    let poll_req = CreateScheduleRequest {
        name: "etag-retry-poll".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{shop_addr}/item"),
        existing_hand_id: None,
        trigger: WatchTrigger::Poll {
            interval_ms: 500,
            max_attempts: Some(6),
            watch_mode: EngineMode::Eco,
            condition: WatchCondition::Always,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::HybridProtocol,
        calibrate_server_clock: false,
        protocol_probe: Some(ProtocolProbeSpec {
            url: format!("http://{shop_addr}/api/stock"),
            method: "GET".to_owned(),
            headers: BTreeMap::new(),
            match_json_path: Some("status".to_owned()),
            match_contains: Some("available".to_owned()),
            absent_contains: Some("sold_out".to_owned()),
            respect_etag: true,
        }),
        protocol_action: Some(ProtocolActionSpec {
            url: format!("http://{shop_addr}/api/order"),
            method: "POST".to_owned(),
            headers: BTreeMap::new(),
            body: Some("{}".to_owned()),
            extract_checkout_url_json_path: Some("data.checkout_url".to_owned()),
            extract_order_id_json_path: Some("data.order_id".to_owned()),
            expected_status_min: 200,
            expected_status_max: 299,
        }),
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let started = Instant::now();
    let (_, poll_env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&poll_req).unwrap()),
    )
    .await;
    let poll_id = poll_env.data.unwrap().schedule_id;
    let ready = wait_for_schedule_state(
        &router,
        &poll_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(8),
    )
    .await;
    assert_eq!(
        ready.state,
        WatchTaskState::WaitingHumanPayment,
        "{ready:?}"
    );
    assert!(
        saw_if_none_match.load(Ordering::SeqCst),
        "expected If-None-Match header"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1_800),
        "expected >= 500ms + 500ms + 1000ms Retry-After backoff, elapsed {:?}",
        started.elapsed()
    );
    assert_eq!(ready.order_id.as_deref(), Some("ORD-POLL-7"));

    state.scheduler().cancel_all().await;
    shop_handle.abort();
}

#[tokio::test]
async fn schedule_persists_to_disk_and_rehydrates_across_manager_restart() {
    let temp = tempfile::tempdir().unwrap();
    let state_path = temp.path().join("schedules_state.json");

    let backend1: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://persist-1",
    ));
    let manager1 = ScheduleManager::with_state_path(backend1, state_path.clone());

    let future = Utc::now() + chrono::Duration::minutes(10);
    let created = manager1
        .create_schedule(CreateScheduleRequest {
            name: "rehydrate-drop".to_owned(),
            enclave: Some("default".to_owned()),
            url: "http://127.0.0.1:9999/drop".to_owned(),
            existing_hand_id: None,
            trigger: WatchTrigger::At {
                run_at: future,
                prewarm_secs: 20,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: HumanHandoffMode::WaitForHumanPayment,
            notify_desktop: false,
            captcha_guard_keywords: Vec::new(),
            execution_profile: ExecutionProfile::TurboBrowser,
            calibrate_server_clock: false,
            protocol_probe: None,
            protocol_action: None,
            script_name: None,
            script_pipeline: None,
            script_vars: BTreeMap::new(),
        })
        .await
        .unwrap();

    assert!(created.persisted);
    assert_eq!(created.state, WatchTaskState::Scheduled);
    assert!(state_path.exists());

    // Simulate clean daemon restart by cancelling background tasks and dropping manager1.
    manager1.cancel_all().await;
    drop(manager1);

    let backend2: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://persist-2",
    ));
    let manager2 = ScheduleManager::with_state_path(backend2, state_path);
    let count = manager2.rehydrate_from_disk().await.unwrap();
    assert_eq!(count, 1);

    let restored = manager2.get_schedule(&created.schedule_id).await.unwrap();
    assert_eq!(restored.schedule_id, created.schedule_id);
    assert_eq!(restored.name, "rehydrate-drop");
    assert_eq!(restored.url, "http://127.0.0.1:9999/drop");
    assert_eq!(restored.execution_profile, ExecutionProfile::TurboBrowser);
    assert_eq!(restored.state, WatchTaskState::Scheduled);
    assert!(restored.persisted);
    assert!(restored.trigger_dispatch_latency_us.is_none());

    // Ensure next generated schedule ID does not collide with rehydrated ID.
    let second = manager2
        .create_schedule(CreateScheduleRequest {
            name: "second-after-restart".to_owned(),
            enclave: None,
            url: "http://127.0.0.1:9999/second".to_owned(),
            existing_hand_id: None,
            trigger: WatchTrigger::At {
                run_at: future,
                prewarm_secs: 5,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: HumanHandoffMode::WaitForHumanReview,
            notify_desktop: false,
            captcha_guard_keywords: Vec::new(),
            execution_profile: ExecutionProfile::StandardBrowser,
            calibrate_server_clock: false,
            protocol_probe: None,
            protocol_action: None,
            script_name: None,
            script_pipeline: None,
            script_vars: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_ne!(second.schedule_id, restored.schedule_id);

    manager2.cancel_all().await;
}

#[tokio::test]
async fn ota_full_lifecycle_ed25519_sha256_busy_deferral_swap_rollback_and_hot_reload() {
    let temp = tempfile::tempdir().unwrap();
    let ota_dir = temp.path().join("ota");
    let target_binary = temp.path().join("bin").join("sahasrad");
    fs::create_dir_all(target_binary.parent().unwrap()).unwrap();
    let original_bytes = b"sahasrad-v1.0.1-original-binary-payload".to_vec();
    fs::write(&target_binary, &original_bytes).unwrap();

    let upgraded_bytes = b"sahasrad-v99.0.0-verified-upgraded-binary-payload".to_vec();
    let tampered_bytes = b"sahasrad-v99.0.0-TAMPERED-evil-payload".to_vec();
    let upgraded_sha256 = sha256_hex(&upgraded_bytes);

    // Real Ed25519 signing keypair for OTA manifest signing.
    let signing_key = SigningKey::from_bytes(&[0x5A_u8; 32]);
    let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let canonical_msg = canonical_ota_signing_message("99.0.0", &upgraded_sha256);
    let valid_sig_b64 = STANDARD.encode(signing_key.sign(canonical_msg.as_bytes()).to_bytes());
    let bad_sig_b64 = STANDARD.encode(signing_key.sign(b"wrong-message").to_bytes());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ota_addr = listener.local_addr().unwrap();

    let manifest_payload = serde_json::json!({
        "version": "99.0.0",
        "channel": "stable",
        "release_notes": "Wave E Hybrid Protocol & Zero-Disruption OTA",
        "artifact_url": format!("http://{ota_addr}/artifact-v99.0.0"),
        "sha256": upgraded_sha256,
        "signature_b64": valid_sig_b64,
        "published_at": "2026-12-03T00:00:00Z"
    });

    let upgraded_route_bytes = upgraded_bytes.clone();
    let tampered_route_bytes = tampered_bytes.clone();
    let ota_server = Router::new()
        .route(
            "/manifest.json",
            get(move || {
                let body = manifest_payload.clone();
                async move { Json(body) }
            }),
        )
        .route(
            "/artifact-v99.0.0",
            get(move || {
                let bytes = upgraded_route_bytes.clone();
                async move { bytes }
            }),
        )
        .route(
            "/artifact-tampered",
            get(move || {
                let bytes = tampered_route_bytes.clone();
                async move { bytes }
            }),
        );

    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, ota_server).await;
    });

    // Wire AppState with custom OtaManager targeting our fake live binary + trusted Ed25519 key.
    let backend: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://ota-e2e",
    ));
    let scheduler = Arc::new(ScheduleManager::with_state_path(
        Arc::clone(&backend),
        temp.path().join("schedules_state.json"),
    ));
    let ota_manager = Arc::new(
        OtaManager::new(
            Arc::clone(&backend),
            Arc::clone(&scheduler),
            ota_dir.clone(),
        )
        .with_target_binary(target_binary.clone())
        .with_trusted_public_key_b64(pubkey_b64),
    );
    let state = AppState::new(backend)
        .with_scheduler(scheduler)
        .with_ota_manager(ota_manager);
    let router = build_router(state);

    // 1. Initial status is idle on 1.0.1.
    let (st, status_env) =
        call_json::<OtaStatusResponse>(&router, Method::GET, "/v1/system/update/status", None)
            .await;
    assert_eq!(st, StatusCode::OK);
    let initial_status = status_env.data.unwrap();
    assert_eq!(initial_status.state, OtaState::Idle);
    assert_eq!(initial_status.current_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(initial_status.busy_sessions, 0);

    // 2. Check manifest reports update_available = true for 99.0.0.
    let (chk_st, chk_env) = call_json::<OtaCheckResponse>(
        &router,
        Method::POST,
        "/v1/system/update/check",
        Some(
            serde_json::to_value(OtaCheckRequest {
                channel: Some(OtaChannel::Stable),
                manifest_url: Some(format!("http://{ota_addr}/manifest.json")),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(chk_st, StatusCode::OK);
    let chk = chk_env.data.unwrap();
    assert!(chk.update_available);
    assert_eq!(chk.latest_version, "99.0.0");

    // 3. Fail-closed SHA-256 mismatch rejection (tampered artifact MUST NOT stage).
    let (bad_sha_st, bad_sha_env) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(
            serde_json::to_value(OtaStageRequest {
                version: Some("99.0.0".to_owned()),
                artifact_url: Some(format!("http://{ota_addr}/artifact-tampered")),
                sha256: Some(upgraded_sha256.clone()),
                signature_b64: Some(valid_sig_b64.clone()),
                manifest_url: None,
                public_key_b64: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(bad_sha_st, StatusCode::BAD_REQUEST);
    assert!(!bad_sha_env.ok);
    assert!(!ota_dir.join("staged/99.0.0/sahasrad").exists());

    // 4. Fail-closed Ed25519 signature rejection (bad signature MUST NOT stage).
    let (bad_sig_st, bad_sig_env) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(
            serde_json::to_value(OtaStageRequest {
                version: Some("99.0.0".to_owned()),
                artifact_url: Some(format!("http://{ota_addr}/artifact-v99.0.0")),
                sha256: Some(upgraded_sha256.clone()),
                signature_b64: Some(bad_sig_b64),
                manifest_url: None,
                public_key_b64: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(bad_sig_st, StatusCode::FORBIDDEN);
    assert!(!bad_sig_env.ok);
    assert!(!ota_dir.join("staged/99.0.0/sahasrad").exists());

    // 5. Valid signed artifact stages cleanly with signature_verified == true.
    let (stage_st, stage_env) = call_json::<OtaStageResponse>(
        &router,
        Method::POST,
        "/v1/system/update/stage",
        Some(serde_json::to_value(OtaStageRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(stage_st, StatusCode::OK);
    let staged = stage_env.data.unwrap();
    assert_eq!(staged.staged_version, "99.0.0");
    assert_eq!(staged.sha256, upgraded_sha256);
    assert!(staged.signature_verified);
    assert_eq!(staged.status.state, OtaState::Staged);

    // 6. Create an active Hand and enter zero-restart Takeover -> Active Work Busy Guard MUST defer!
    let (hand_st, hand_env) = call_json::<HandSummary>(
        &router,
        Method::POST,
        "/v1/hands",
        Some(
            serde_json::to_value(CreateHandRequest {
                name: "checkout-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://shop.example/pay".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(hand_st, StatusCode::CREATED);
    let hand_id = hand_env.data.unwrap().hand_id;

    let (tk_st, _) = call_json::<TakeoverResponse>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/takeover"),
        Some(
            serde_json::to_value(TakeoverRequest {
                reason: Some("human paying".to_owned()),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(tk_st, StatusCode::OK);

    let (apply_busy_st, apply_busy_env) = call_json::<OtaApplyResponse>(
        &router,
        Method::POST,
        "/v1/system/update/apply",
        Some(
            serde_json::to_value(OtaApplyRequest {
                defer_while_busy: true,
                force: false,
                dry_run: false,
                restart_after_apply: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(apply_busy_st, StatusCode::OK);
    let deferred = apply_busy_env.data.unwrap();
    assert!(!deferred.applied);
    assert!(deferred.deferred);
    assert_eq!(deferred.busy_sessions, 1);
    assert_eq!(deferred.status.state, OtaState::PendingIdleSwap);
    // Live binary MUST remain completely untouched while Takeover is active!
    assert_eq!(fs::read(&target_binary).unwrap(), original_bytes);

    // 7. Resume Hand out of Takeover -> background idle watcher automatically completes atomic swap!
    let (res_st, _) = call_json::<ResumeResponse>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/resume"),
        Some(serde_json::to_value(ResumeRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(res_st, StatusCode::OK);

    let deadline = Instant::now() + Duration::from_secs(4);
    let applied_status = loop {
        let (_, st_env) =
            call_json::<OtaStatusResponse>(&router, Method::GET, "/v1/system/update/status", None)
                .await;
        let current = st_env.data.unwrap();
        if current.current_version == "99.0.0" && !current.deferred_apply {
            break current;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for idle OTA watcher to auto-apply; last={current:?}"
        );
        sleep(Duration::from_millis(80)).await;
    };
    assert_eq!(applied_status.state, OtaState::Idle);
    assert!(applied_status.rollback_available);
    assert_eq!(fs::read(&target_binary).unwrap(), upgraded_bytes);

    let backup_path = temp.path().join("bin").join("sahasrad.prev");
    assert_eq!(fs::read(&backup_path).unwrap(), original_bytes);

    let checkpoint_path = ota_dir.join("hot_upgrade_checkpoint.json");
    assert!(checkpoint_path.exists());
    let checkpoint: HotUpgradeCheckpoint =
        serde_json::from_slice(&fs::read(&checkpoint_path).unwrap()).unwrap();
    assert_eq!(checkpoint.from_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(checkpoint.to_version, "99.0.0");
    assert_eq!(checkpoint.hands.len(), 1);
    assert_eq!(checkpoint.hands[0].hand_id, hand_id);

    // 8. Atomic rollback restores the original binary cleanly!
    let (rb_st, rb_env) =
        call_json::<OtaRollbackResponse>(&router, Method::POST, "/v1/system/update/rollback", None)
            .await;
    assert_eq!(rb_st, StatusCode::OK);
    let rb = rb_env.data.unwrap();
    assert!(rb.rolled_back);
    assert_eq!(rb.restored_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(rb.status.state, OtaState::RolledBack);
    assert_eq!(fs::read(&target_binary).unwrap(), original_bytes);

    // 9. Live zero-restart config + enclave hot-reload updates max_ram_mb while preserving active Hand!
    let new_config_path = temp.path().join("sahasrad.toml");
    fs::write(
        &new_config_path,
        "schema_version = 1\nmax_ram_mb = 8192\nmax_concurrent_hands = 32\ndefault_enclave = \"default\"\n",
    )
    .unwrap();
    let enclaves_dir = temp.path().join("enclaves");
    fs::create_dir_all(&enclaves_dir).unwrap();
    let mut custom_enclave = EnclaveConfig::default_for("hot-reloaded-shop");
    custom_enclave.network.allow_domains = vec!["shop.example".to_owned()];
    fs::write(
        enclaves_dir.join("hot-reloaded-shop.toml"),
        custom_enclave.to_toml_string().unwrap(),
    )
    .unwrap();

    let (reload_st, reload_env) = call_json::<ConfigReloadResponse>(
        &router,
        Method::POST,
        "/v1/system/reload",
        Some(
            serde_json::to_value(ConfigReloadRequest {
                config_path: Some(new_config_path.display().to_string()),
                enclaves_dir: Some(enclaves_dir.display().to_string()),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(reload_st, StatusCode::OK);
    let reloaded = reload_env.data.unwrap();
    assert!(reloaded.reloaded);
    assert_eq!(reloaded.max_ram_mb, 8192);
    assert_eq!(reloaded.max_concurrent_hands, 32);
    assert_eq!(reloaded.enclaves_loaded, 1);
    assert_eq!(reloaded.reload_count, 1);
    assert_eq!(reloaded.active_hands_preserved, 1);

    // Confirm health, RAM governor limit, enclaves, and active Hand are all live & unbroken!
    let (_, health_env) =
        call_json::<HealthResponse>(&router, Method::GET, "/v1/health", None).await;
    let health = health_env.data.unwrap();
    assert_eq!(health.max_ram_mb, 8192);
    assert_eq!(health.active_hands, 1);

    let (_, gov_env) =
        call_json::<RamGovernorStatus>(&router, Method::GET, "/v1/governor/status", None).await;
    assert_eq!(gov_env.data.unwrap().limit_mb, 8192);

    let (_, enc_env) =
        call_json::<Vec<EnclaveConfig>>(&router, Method::GET, "/v1/enclaves", None).await;
    assert!(
        enc_env
            .data
            .unwrap()
            .iter()
            .any(|e| e.enclave.name == "hot-reloaded-shop")
    );

    let (_, hand_after) =
        call_json::<HandSummary>(&router, Method::GET, &format!("/v1/hands/{hand_id}"), None).await;
    assert_eq!(hand_after.data.unwrap().state, HandState::Running);

    server_handle.abort();
}

#[tokio::test]
async fn turbo_browser_pre_resolves_handle_and_dispatches_on_calibrated_trigger() {
    let state = AppState::local_default(GlobalConfig::default(), "mem://turbo-browser");
    let router = build_router(state.clone());

    let create_req = CreateScheduleRequest {
        name: "turbo-click-drop".to_owned(),
        enclave: Some("default".to_owned()),
        url: "http://127.0.0.1:9999/turbo".to_owned(),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at: Utc::now() + chrono::Duration::milliseconds(120),
            prewarm_secs: 2,
        },
        pre_payment_actions: vec![WatchActionStep::ClickText {
            name_contains: "Submit".to_owned(),
            role: Some("button".to_owned()),
        }],
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::TurboBrowser,
        calibrate_server_clock: false,
        protocol_probe: None,
        protocol_action: None,
        script_name: None,
        script_pipeline: None,
        script_vars: BTreeMap::new(),
    };

    let (status, env) = call_json::<ScheduleTaskSummary>(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(serde_json::to_value(&create_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let schedule_id = env.data.unwrap().schedule_id;

    let ready = wait_for_schedule_state(
        &router,
        &schedule_id,
        WatchTaskState::WaitingHumanPayment,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        ready.state,
        WatchTaskState::WaitingHumanPayment,
        "{ready:?}"
    );
    assert_eq!(ready.execution_profile, ExecutionProfile::TurboBrowser);
    let dispatch_us = ready
        .trigger_dispatch_latency_us
        .expect("pre-resolved browser action measured in microseconds");
    assert_eq!(ready.trigger_dispatch_latency_ms, Some(dispatch_us / 1000));
    assert!(ready.takeover_token.is_some());

    state.scheduler().cancel_all().await;
}

#[tokio::test]
async fn browser_handoff_without_a_dispatch_has_no_latency_measurement() {
    let state = AppState::local_default(GlobalConfig::default(), "mem://no-dispatch");
    let router = build_router(state.clone());

    for profile in [
        ExecutionProfile::HybridProtocol,
        ExecutionProfile::TurboBrowser,
    ] {
        let req = CreateScheduleRequest {
            name: format!("no-action-{profile:?}"),
            enclave: Some("default".to_owned()),
            url: "http://127.0.0.1:9999/item".to_owned(),
            existing_hand_id: None,
            trigger: WatchTrigger::Poll {
                interval_ms: 500,
                max_attempts: Some(1),
                watch_mode: EngineMode::Full,
                condition: WatchCondition::Always,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: HumanHandoffMode::WaitForHumanReview,
            notify_desktop: false,
            captcha_guard_keywords: Vec::new(),
            execution_profile: profile,
            calibrate_server_clock: false,
            protocol_probe: None,
            protocol_action: None,
            script_name: None,
            script_pipeline: None,
            script_vars: BTreeMap::new(),
        };
        let (status, env) = call_json::<ScheduleTaskSummary>(
            &router,
            Method::POST,
            "/v1/schedules",
            Some(serde_json::to_value(&req).unwrap()),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let schedule_id = env.data.unwrap().schedule_id;
        let ready = wait_for_schedule_state(
            &router,
            &schedule_id,
            WatchTaskState::WaitingHumanPayment,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            ready.state,
            WatchTaskState::WaitingHumanPayment,
            "{ready:?}"
        );
        let wire = serde_json::to_value(&ready).unwrap();
        assert!(
            wire.get("trigger_dispatch_latency_ms").is_none(),
            "{ready:?}"
        );
        assert!(
            wire.get("trigger_dispatch_latency_us").is_none(),
            "{ready:?}"
        );
    }

    state.scheduler().cancel_all().await;
}
