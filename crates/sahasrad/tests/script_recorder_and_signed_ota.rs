//! End-to-end integration tests for Wave G daemon features:
//! 1. Multi-step `synthesize_pipeline_from_exchanges` dynamic variable auto-wiring, static-asset
//!    filtering, Bearer secret templating, checkout/order handoff detection, and TOML round-trip.
//! 2. Live HTTP/TCP control-plane test of `POST /v1/hands/{id}/record/start`,
//!    `GET /v1/hands/{id}/record/status`, `POST /v1/hands/{id}/record/stop` (`save_script: true`,
//!    `save_cookies_to_vault: true`), Hand deletion, and zero-browser `POST /v1/hands/script/run`
//!    replay proving Vault cookies & dynamic variables are sent with 0 browsers.
//! 3. Real Chrome CDP E2E test: live Full Chromium Hand visits a local mock shop -> clicks
//!    button firing static CSS + step 1 token API + step 2 order API -> `record/stop` synthesizes
//!    a 2-step `ProtocolPipeline` and persists auth cookies to the Enclave Vault -> Hand deleted
//!    -> `POST /v1/hands/script/run` replays in milliseconds with `browser_launched == false`.
//! 4. Official embedded Ed25519 OTA public key defaults, strict signature verification over
//!    `sahasra-ota-v1:1.3.0:<sha256>`, unsigned dev mode, and fail-closed tamper rejection.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Query;
use axum::http::header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use ed25519_dalek::{Signer as _, SigningKey};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, CreateHandRequest, EngineMode, GlobalConfig,
    HandSummary, InteractionMode, SnapshotMode, SnapshotRequest, SnapshotResponse, sha256_hex,
};
use sahasra_proto::CookieRecord;
use sahasra_runtime::discover_chromium;
use sahasrad::{
    AppState, ControlPlaneBackend, ListenTarget, LiveChromiumBackend, LocalDaemonBackend,
    OFFICIAL_OTA_PUBLIC_KEY_B64, OtaAutoPolicy, OtaChannel, OtaManager, OtaStageRequest,
    ProtocolPipelineSpec, RecordedHttpExchange, ScheduleManager, ScriptHandoffAction,
    ScriptRecordingStatus, ScriptRunRequest, ScriptRunResult, StartScriptRecordingRequest,
    StopScriptRecordingRequest, StopScriptRecordingResponse, build_router,
    canonical_ota_signing_message, synthesize_pipeline_from_exchanges,
    verify_ota_ed25519_signature,
};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tokio::sync::Mutex as TokioMutex;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

async fn call_router_json<Resp: DeserializeOwned>(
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
    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "failed to decode ApiEnvelope from {uri} (HTTP {status}): {err}; raw={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, env)
}

async fn call_tcp_json<Resp: DeserializeOwned>(
    base_url: &str,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, ApiEnvelope<Resp>) {
    let client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();
    let uri = format!("{base_url}{path}");
    let mut builder = Request::builder().method(method).uri(&uri);
    let payload = if let Some(val) = body {
        builder = builder.header("content-type", "application/json");
        Bytes::from(serde_json::to_vec(&val).unwrap())
    } else {
        Bytes::new()
    };
    let req = builder.body(Full::new(payload)).unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "failed to decode TCP ApiEnvelope from {uri} (HTTP {status}): {err}; raw={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, env)
}

#[test]
fn synthesize_pipeline_multi_step_autowiring_static_filter_handoff_and_toml_roundtrip() {
    let mut step1_headers = BTreeMap::new();
    step1_headers.insert("Host".to_owned(), "shop.example.com".to_owned());
    step1_headers.insert("Cookie".to_owned(), "sid=ignored-cookie".to_owned());
    step1_headers.insert("Sec-Ch-Ua".to_owned(), "\"Chromium\";v=\"130\"".to_owned());
    step1_headers.insert("Sec-Fetch-Site".to_owned(), "same-origin".to_owned());
    step1_headers.insert("User-Agent".to_owned(), "Mozilla/5.0".to_owned());
    step1_headers.insert("Accept".to_owned(), "application/json".to_owned());
    step1_headers.insert(
        "Authorization".to_owned(),
        "Bearer static-super-secret-token".to_owned(),
    );

    let mut step2_headers = BTreeMap::new();
    step2_headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    step2_headers.insert("X-Csrf-Token".to_owned(), "csrf-step1-998877".to_owned());

    let mut step3_headers = BTreeMap::new();
    step3_headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    step3_headers.insert("X-Csrf-Token".to_owned(), "csrf-step1-998877".to_owned());

    let exchanges = vec![
        RecordedHttpExchange {
            seq: 1,
            method: "OPTIONS".to_owned(),
            url: "https://shop.example.com/api/order".to_owned(),
            request_headers: BTreeMap::new(),
            request_body: None,
            status: Some(204),
            response_headers: BTreeMap::new(),
            response_body: None,
            content_type: None,
            resource_type: Some("Preflight".to_owned()),
            duration_ms: Some(1),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 2,
            method: "GET".to_owned(),
            url: "https://shop.example.com/assets/theme.css?v=42".to_owned(),
            request_headers: BTreeMap::new(),
            request_body: None,
            status: Some(200),
            response_headers: BTreeMap::new(),
            response_body: Some("body { margin: 0; }".to_owned()),
            content_type: Some("text/css".to_owned()),
            resource_type: Some("Stylesheet".to_owned()),
            duration_ms: Some(3),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 3,
            method: "GET".to_owned(),
            url: "https://shop.example.com/assets/hero.png".to_owned(),
            request_headers: BTreeMap::new(),
            request_body: None,
            status: Some(200),
            response_headers: BTreeMap::new(),
            response_body: None,
            content_type: Some("image/png".to_owned()),
            resource_type: Some("Image".to_owned()),
            duration_ms: Some(4),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 4,
            method: "GET".to_owned(),
            url: "https://shop.example.com/api/auth/token".to_owned(),
            request_headers: step1_headers,
            request_body: None,
            status: Some(200),
            response_headers: BTreeMap::new(),
            response_body: Some(
                r#"{"ok":true,"data":{"token":"csrf-step1-998877","session_ref":"sess-alpha-42"}}"#
                    .to_owned(),
            ),
            content_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(10),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 5,
            method: "POST".to_owned(),
            url: "https://shop.example.com/api/reserve".to_owned(),
            request_headers: step2_headers,
            request_body: Some(r#"{"sku":"GPU-5090","ref":"sess-alpha-42"}"#.to_owned()),
            status: Some(200),
            response_headers: BTreeMap::new(),
            response_body: Some(r#"{"reservation_id":"rsv-776655"}"#.to_owned()),
            content_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(14),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 6,
            method: "POST".to_owned(),
            url: "https://shop.example.com/api/order?res=rsv-776655".to_owned(),
            request_headers: step3_headers,
            request_body: Some(r#"{"reservation":"rsv-776655"}"#.to_owned()),
            status: Some(200),
            response_headers: BTreeMap::new(),
            response_body: Some(
                r#"{"result":{"order_no":"ORD-SYN-888","pay_url":"/cashier/ORD-SYN-888"}}"#
                    .to_owned(),
            ),
            content_type: Some("application/json".to_owned()),
            resource_type: Some("XHR".to_owned()),
            duration_ms: Some(18),
            captured_at: Utc::now(),
        },
        RecordedHttpExchange {
            seq: 7,
            method: "GET".to_owned(),
            url: "https://shop.example.com/api/missing".to_owned(),
            request_headers: BTreeMap::new(),
            request_body: None,
            status: Some(404),
            response_headers: BTreeMap::new(),
            response_body: Some(r#"{"error":"not found"}"#.to_owned()),
            content_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(5),
            captured_at: Utc::now(),
        },
    ];

    let out = synthesize_pipeline_from_exchanges(&exchanges, 200, 399).unwrap();
    assert_eq!(out.pipeline.steps.len(), 3);

    // Step 1: hop-by-hop stripped, static Authorization templated, dynamic fields extracted.
    let s1 = &out.pipeline.steps[0];
    assert!(!s1.headers.contains_key("host"));
    assert!(!s1.headers.contains_key("cookie"));
    assert!(!s1.headers.contains_key("sec-ch-ua"));
    assert!(!s1.headers.contains_key("sec-fetch-site"));
    assert!(!s1.headers.contains_key("user-agent"));
    assert_eq!(
        s1.headers.get("authorization").map(String::as_str),
        Some("Bearer {{env:AUTH_TOKEN}}")
    );
    assert!(out.warnings.iter().any(|w| w.contains("AUTH_TOKEN")));
    assert_eq!(
        s1.extract_json.get("step1_token").map(String::as_str),
        Some("data.token")
    );
    assert_eq!(
        s1.extract_json.get("step1_session_ref").map(String::as_str),
        Some("data.session_ref")
    );

    // Step 2: consumes step1_token + step1_session_ref, produces step2_reservation_id.
    let s2 = &out.pipeline.steps[1];
    assert_eq!(
        s2.headers.get("x-csrf-token").map(String::as_str),
        Some("{{step1_token}}")
    );
    assert_eq!(
        s2.body.as_deref(),
        Some(r#"{"sku":"GPU-5090","ref":"{{step1_session_ref}}"}"#)
    );
    assert_eq!(
        s2.extract_json
            .get("step2_reservation_id")
            .map(String::as_str),
        Some("reservation_id")
    );

    // Step 3: consumes step2_reservation_id in query & body + step1_token in header, detects handoff.
    let s3 = &out.pipeline.steps[2];
    assert_eq!(
        s3.url,
        "https://shop.example.com/api/order?res={{step2_reservation_id}}"
    );
    assert_eq!(
        s3.headers.get("x-csrf-token").map(String::as_str),
        Some("{{step1_token}}")
    );
    assert_eq!(
        s3.body.as_deref(),
        Some(r#"{"reservation":"{{step2_reservation_id}}"}"#)
    );
    assert_eq!(
        s3.extract_json.get("order_id").map(String::as_str),
        Some("result.order_no")
    );
    assert_eq!(
        s3.extract_json.get("checkout_url").map(String::as_str),
        Some("result.pay_url")
    );
    assert_eq!(
        out.pipeline.handoff_checkout_var.as_deref(),
        Some("checkout_url")
    );
    assert_eq!(
        out.pipeline.handoff_order_id_var.as_deref(),
        Some("order_id")
    );

    // TOML round-trip guarantee.
    let reparsed: ProtocolPipelineSpec = toml::from_str(&out.pipeline_toml).unwrap();
    assert_eq!(reparsed, out.pipeline);
}

#[tokio::test]
async fn live_http_tcp_record_save_vault_cookies_and_zero_browser_replay() {
    // 1. Local mock shop requiring Vault cookie + dynamically issued token on replay.
    let token_seq = Arc::new(AtomicUsize::new(0));
    let latest_token = Arc::new(TokioMutex::new(String::new()));
    let order_hits = Arc::new(AtomicUsize::new(0));

    let token_seq_r = Arc::clone(&token_seq);
    let latest_token_r1 = Arc::clone(&latest_token);
    let latest_token_r2 = Arc::clone(&latest_token);
    let order_hits_r = Arc::clone(&order_hits);

    let shop = Router::new()
        .route(
            "/api/token",
            get(move |headers: HeaderMap| {
                let seq_counter = Arc::clone(&token_seq_r);
                let latest = Arc::clone(&latest_token_r1);
                async move {
                    let cookie = headers
                        .get(COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if !cookie.contains("auth_session=vault-cookie-xyz") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(serde_json::json!({ "error": "missing vault session cookie" })),
                        )
                            .into_response();
                    }
                    let n = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let tok = format!("replayed-tok-{n:04}");
                    *latest.lock().await = tok.clone();
                    (StatusCode::OK, Json(serde_json::json!({ "token": tok }))).into_response()
                }
            }),
        )
        .route(
            "/api/order",
            post(
                move |headers: HeaderMap,
                      Query(params): Query<BTreeMap<String, String>>,
                      Json(body): Json<serde_json::Value>| {
                    let latest = Arc::clone(&latest_token_r2);
                    let hits = Arc::clone(&order_hits_r);
                    async move {
                        let cookie = headers
                            .get(COOKIE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let expected_tok = latest.lock().await.clone();
                        let hdr_tok = headers
                            .get("x-csrf-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let body_tok = body["csrf"].as_str().unwrap_or_default();
                        let query_tok = params.get("t").map(String::as_str).unwrap_or_default();

                        if !cookie.contains("auth_session=vault-cookie-xyz")
                            || expected_tok.is_empty()
                            || hdr_tok != expected_tok
                            || body_tok != expected_tok
                            || query_tok != expected_tok
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(serde_json::json!({
                                    "error": "cookie or dynamic token mismatch",
                                    "expected_tok": expected_tok,
                                    "hdr_tok": hdr_tok,
                                    "body_tok": body_tok,
                                    "query_tok": query_tok,
                                })),
                            )
                                .into_response();
                        }
                        let hit = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "data": {
                                    "order_id": format!("ORD-TCP-{hit}"),
                                    "checkout_url": format!("/checkout?order=ORD-TCP-{hit}")
                                }
                            })),
                        )
                            .into_response()
                    }
                },
            ),
        );

    let shop_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = shop_listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(shop_listener, shop).await;
    });

    // 2. Serve real sahasrad control plane over loopback TCP with SQLite Vault enabled.
    let local = Arc::new(
        LocalDaemonBackend::in_memory_with_vault(GlobalConfig::default(), "tcp://127.0.0.1")
            .await
            .unwrap(),
    );
    let state = AppState::new(Arc::clone(&local) as Arc<dyn ControlPlaneBackend>);
    let daemon_router = build_router(state);

    let probe_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let daemon_addr = probe_listener.local_addr().unwrap();
    drop(probe_listener);

    let shutdown = CancellationToken::new();
    let daemon_shutdown = shutdown.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = sahasrad::uds::serve(
            ListenTarget::Tcp(daemon_addr),
            daemon_router,
            daemon_shutdown,
        )
        .await;
    });
    let daemon_base = format!("http://{daemon_addr}");

    // Wait briefly for daemon listener bind.
    let ready_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if tokio::net::TcpStream::connect(daemon_addr).await.is_ok() {
            break;
        }
        assert!(Instant::now() < ready_deadline, "daemon TCP bind timed out");
        sleep(Duration::from_millis(15)).await;
    }

    // 3. Missing Hand returns 404 on GET /v1/hands/{id}/record/status.
    let (missing_st, missing_env) = call_tcp_json::<ScriptRecordingStatus>(
        &daemon_base,
        Method::GET,
        "/v1/hands/missing-hand/record/status",
        None,
    )
    .await;
    assert_eq!(missing_st, StatusCode::NOT_FOUND);
    assert!(!missing_env.ok);

    // 4. Create Hand, inject authenticated cookie, verify idle status.
    let (create_st, create_env) = call_tcp_json::<HandSummary>(
        &daemon_base,
        Method::POST,
        "/v1/hands",
        Some(
            serde_json::to_value(CreateHandRequest {
                name: "recorder-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some(format!("http://{shop_addr}/")),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(create_st, StatusCode::CREATED);
    let hand_id = create_env.data.unwrap().hand_id;

    local
        .inject_hand_cookies(
            &hand_id,
            vec![CookieRecord {
                name: "auth_session".to_owned(),
                value: "vault-cookie-xyz".to_owned(),
                domain: "127.0.0.1".to_owned(),
                path: "/".to_owned(),
                secure: false,
                http_only: true,
                same_site: Some("Lax".to_owned()),
                expires: None,
            }],
        )
        .await
        .unwrap();

    let (idle_st, idle_env) = call_tcp_json::<ScriptRecordingStatus>(
        &daemon_base,
        Method::GET,
        &format!("/v1/hands/{hand_id}/record/status"),
        None,
    )
    .await;
    assert_eq!(idle_st, StatusCode::OK);
    let idle = idle_env.data.unwrap();
    assert!(!idle.recording);
    assert!(idle.started_at.is_none());
    assert_eq!(idle.captured_count, 0);

    // 5. Start recording via POST /v1/hands/{id}/record/start.
    let (start_st, start_env) = call_tcp_json::<ScriptRecordingStatus>(
        &daemon_base,
        Method::POST,
        &format!("/v1/hands/{hand_id}/record/start"),
        Some(serde_json::to_value(StartScriptRecordingRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(start_st, StatusCode::OK);
    let started = start_env.data.unwrap();
    assert!(started.recording);
    assert!(started.started_at.is_some());

    // Simulate recorded static asset (ignored) + 2-step API flow (recorded with old token).
    assert!(
        !local
            .push_recorded_exchange(
                &hand_id,
                RecordedHttpExchange {
                    seq: 0,
                    method: "GET".to_owned(),
                    url: format!("http://{shop_addr}/static/bundle.js"),
                    request_headers: BTreeMap::new(),
                    request_body: None,
                    status: Some(200),
                    response_headers: BTreeMap::new(),
                    response_body: Some("console.log(1);".to_owned()),
                    content_type: Some("application/javascript".to_owned()),
                    resource_type: Some("Script".to_owned()),
                    duration_ms: Some(1),
                    captured_at: Utc::now(),
                },
            )
            .await
            .unwrap()
    );
    assert!(
        local
            .push_recorded_exchange(
                &hand_id,
                RecordedHttpExchange {
                    seq: 0,
                    method: "GET".to_owned(),
                    url: format!("http://{shop_addr}/api/token"),
                    request_headers: BTreeMap::new(),
                    request_body: None,
                    status: Some(200),
                    response_headers: BTreeMap::new(),
                    response_body: Some(r#"{"token":"recorded-only-tok-9999"}"#.to_owned()),
                    content_type: Some("application/json".to_owned()),
                    resource_type: Some("Fetch".to_owned()),
                    duration_ms: Some(5),
                    captured_at: Utc::now(),
                },
            )
            .await
            .unwrap()
    );
    let mut order_headers = BTreeMap::new();
    order_headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    order_headers.insert(
        "X-Csrf-Token".to_owned(),
        "recorded-only-tok-9999".to_owned(),
    );
    assert!(
        local
            .push_recorded_exchange(
                &hand_id,
                RecordedHttpExchange {
                    seq: 0,
                    method: "POST".to_owned(),
                    url: format!("http://{shop_addr}/api/order?t=recorded-only-tok-9999"),
                    request_headers: order_headers,
                    request_body: Some(
                        r#"{"sku":"GPU-5090","csrf":"recorded-only-tok-9999"}"#.to_owned(),
                    ),
                    status: Some(200),
                    response_headers: BTreeMap::new(),
                    response_body: Some(
                        r#"{"data":{"order_id":"ORD-OLD","checkout_url":"/checkout?order=ORD-OLD"}}"#
                            .to_owned(),
                    ),
                    content_type: Some("application/json".to_owned()),
                    resource_type: Some("Fetch".to_owned()),
                    duration_ms: Some(8),
                    captured_at: Utc::now(),
                },
            )
            .await
            .unwrap()
    );

    // 6. Poll GET /v1/hands/{id}/record/status.
    let (status_st, status_env) = call_tcp_json::<ScriptRecordingStatus>(
        &daemon_base,
        Method::GET,
        &format!("/v1/hands/{hand_id}/record/status"),
        None,
    )
    .await;
    assert_eq!(status_st, StatusCode::OK);
    let live_status = status_env.data.unwrap();
    assert!(live_status.recording);
    assert_eq!(live_status.captured_count, 2);
    assert_eq!(live_status.ignored_static_count, 1);
    assert_eq!(live_status.captured_requests.len(), 2);

    // 7. Stop recording, save script, and bridge cookies to Vault.
    let (stop_st, stop_env) = call_tcp_json::<StopScriptRecordingResponse>(
        &daemon_base,
        Method::POST,
        &format!("/v1/hands/{hand_id}/record/stop"),
        Some(
            serde_json::to_value(StopScriptRecordingRequest {
                script_name: Some("tcp-recorded-checkout".to_owned()),
                description: Some("Recorded over live HTTP TCP".to_owned()),
                save_script: true,
                save_cookies_to_vault: true,
                vault_session_key: None,
                min_status: None,
                max_status: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(stop_st, StatusCode::OK);
    let stopped = stop_env.data.unwrap();
    assert_eq!(stopped.captured_count, 2);
    assert_eq!(stopped.synthesized_steps, 2);
    assert_eq!(stopped.cookies_captured, 1);
    assert!(stopped.cookies_saved_to_vault);
    assert_eq!(stopped.vault_session_key, "default");
    assert_eq!(
        stopped.saved_script_name.as_deref(),
        Some("tcp-recorded-checkout")
    );
    assert!(
        stopped
            .extracted_variables
            .contains(&"step1_token".to_owned())
    );
    assert!(stopped.extracted_variables.contains(&"order_id".to_owned()));
    assert!(
        stopped
            .extracted_variables
            .contains(&"checkout_url".to_owned())
    );
    let parsed_toml: ProtocolPipelineSpec = toml::from_str(&stopped.pipeline_toml).unwrap();
    assert_eq!(parsed_toml, stopped.pipeline);

    // 8. Delete the Hand so literally 0 browser Hands exist in the daemon!
    let (del_st, _) = call_tcp_json::<HandSummary>(
        &daemon_base,
        Method::DELETE,
        &format!("/v1/hands/{hand_id}"),
        None,
    )
    .await;
    assert_eq!(del_st, StatusCode::OK);

    let (_, hands_empty) =
        call_tcp_json::<Vec<HandSummary>>(&daemon_base, Method::GET, "/v1/hands", None).await;
    assert!(hands_empty.data.unwrap().is_empty());

    // 9. Replay the saved pipeline via POST /v1/hands/script/run with 0 browsers!
    let (run_st, run_env) = call_tcp_json::<ScriptRunResult>(
        &daemon_base,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                script_name: Some("tcp-recorded-checkout".to_owned()),
                materialize_browser_on_handoff: Some(false),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(run_st, StatusCode::OK);
    let run = run_env.data.unwrap();
    assert!(run.ok, "zero-browser replay failed: {run:?}");
    assert!(!run.browser_launched, "expected 0 browsers launched");
    assert!(run.hand_id.is_none());
    assert_eq!(run.handoff_action, ScriptHandoffAction::HandoffPayment);
    assert_eq!(run.order_id.as_deref(), Some("ORD-TCP-1"));
    assert_eq!(
        run.checkout_url.as_deref(),
        Some(format!("http://{shop_addr}/checkout?order=ORD-TCP-1").as_str())
    );
    assert_eq!(order_hits.load(Ordering::SeqCst), 1);

    let (_, hands_still_empty) =
        call_tcp_json::<Vec<HandSummary>>(&daemon_base, Method::GET, "/v1/hands", None).await;
    assert!(hands_still_empty.data.unwrap().is_empty());

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), daemon_task).await;
    shop_handle.abort();
}

#[tokio::test]
async fn real_chrome_cdp_script_recorder_and_zero_browser_millisecond_replay_e2e() {
    let chrome_required = std::env::var("SAHASRA_E2E_CHROME_REQUIRED").ok().as_deref() == Some("1");
    if discover_chromium(None).is_err() {
        assert!(
            !chrome_required,
            "SAHASRA_E2E_CHROME_REQUIRED=1 but Chrome/Chromium binary was not found"
        );
        eprintln!(
            "SKIP real_chrome_cdp_script_recorder_and_zero_browser_millisecond_replay_e2e: Chrome/Chromium binary not found"
        );
        return;
    }

    let token_seq = Arc::new(AtomicUsize::new(0));
    let latest_token = Arc::new(TokioMutex::new(String::new()));
    let order_hits = Arc::new(AtomicUsize::new(0));

    let token_seq_r = Arc::clone(&token_seq);
    let latest_token_r1 = Arc::clone(&latest_token);
    let latest_token_r2 = Arc::clone(&latest_token);
    let order_hits_r = Arc::clone(&order_hits);

    let shop_html = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Recorder Mock Shop</title>
</head>
<body>
  <main>
    <h1>Sahasra Recorder Mock Shop</h1>
    <button id="buy-now" type="button" aria-label="Buy Now">Buy Now</button>
    <div id="status" role="status">Ready</div>
  </main>
  <script>
    document.getElementById('buy-now').addEventListener('click', async () => {
      const statusEl = document.getElementById('status');
      try {
        await fetch('/static/theme.css');
        const r1 = await fetch('/api/token', { credentials: 'include' });
        const d1 = await r1.json();
        const r2 = await fetch('/api/order', {
          method: 'POST',
          credentials: 'include',
          headers: {
            'Content-Type': 'application/json',
            'X-Csrf-Token': d1.token
          },
          body: JSON.stringify({ sku: 'GPU-5090', csrf: d1.token })
        });
        const d2 = await r2.json();
        statusEl.textContent = 'DONE:' + d2.data.order_id;
        document.title = 'DONE:' + d2.data.order_id;
      } catch (err) {
        statusEl.textContent = 'ERR:' + String(err);
      }
    });
  </script>
</body>
</html>"#;

    let shop = Router::new()
        .route(
            "/",
            get(move || async move {
                let mut headers = HeaderMap::new();
                headers.insert(
                    SET_COOKIE,
                    HeaderValue::from_static(
                        "live_shop_sess=chrome-vault-cookie-42; Path=/; HttpOnly; SameSite=Lax",
                    ),
                );
                (StatusCode::OK, headers, Html(shop_html))
            }),
        )
        .route(
            "/static/theme.css",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("content-type", HeaderValue::from_static("text/css"));
                (StatusCode::OK, headers, "body { font-family: sans-serif; }")
            }),
        )
        .route(
            "/api/token",
            get(move |headers: HeaderMap| {
                let seq_counter = Arc::clone(&token_seq_r);
                let latest = Arc::clone(&latest_token_r1);
                async move {
                    let cookie = headers
                        .get(COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if !cookie.contains("live_shop_sess=chrome-vault-cookie-42") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(serde_json::json!({ "error": "missing chrome session cookie" })),
                        )
                            .into_response();
                    }
                    let n = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let tok = format!("chrome-live-tok-{n:04}");
                    *latest.lock().await = tok.clone();
                    (StatusCode::OK, Json(serde_json::json!({ "token": tok }))).into_response()
                }
            }),
        )
        .route(
            "/api/order",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let latest = Arc::clone(&latest_token_r2);
                    let hits = Arc::clone(&order_hits_r);
                    async move {
                        let cookie = headers
                            .get(COOKIE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let expected_tok = latest.lock().await.clone();
                        let hdr_tok = headers
                            .get("x-csrf-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let body_tok = body["csrf"].as_str().unwrap_or_default();
                        if !cookie.contains("live_shop_sess=chrome-vault-cookie-42")
                            || expected_tok.is_empty()
                            || hdr_tok != expected_tok
                            || body_tok != expected_tok
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(serde_json::json!({
                                    "error": "cookie or csrf mismatch",
                                    "expected": expected_tok,
                                    "hdr": hdr_tok,
                                    "body": body_tok,
                                })),
                            )
                                .into_response();
                        }
                        let hit = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "ok": true,
                                "data": {
                                    "order_id": format!("ORD-CHROME-{hit}"),
                                    "checkout_url": format!("/checkout?order=ORD-CHROME-{hit}")
                                }
                            })),
                        )
                            .into_response()
                    }
                },
            ),
        )
        .route(
            "/checkout",
            get(|| async { Html("<h1>Checkout Ready</h1>") }),
        );

    let shop_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shop_addr = shop_listener.local_addr().unwrap();
    let shop_handle = tokio::spawn(async move {
        let _ = axum::serve(shop_listener, shop).await;
    });

    let live = Arc::new(
        LiveChromiumBackend::in_memory_with_vault(GlobalConfig::default(), "mem://chrome-rec-e2e")
            .await
            .unwrap(),
    );
    let state = AppState::new(Arc::clone(&live) as Arc<dyn ControlPlaneBackend>);
    let router = build_router(state);

    // Launch real Full Chromium Hand on mock shop page (receives HttpOnly session cookie).
    let (create_st, create_env) = call_router_json::<HandSummary>(
        &router,
        Method::POST,
        "/v1/hands",
        Some(
            serde_json::to_value(CreateHandRequest {
                name: "chrome-recorder-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some(format!("http://{shop_addr}/")),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(create_st, StatusCode::CREATED, "create_env={create_env:?}");
    let hand_id = create_env.data.unwrap().hand_id;

    // Start live CDP network recording.
    let (start_st, start_env) = call_router_json::<ScriptRecordingStatus>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/record/start"),
        Some(serde_json::to_value(StartScriptRecordingRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(start_st, StatusCode::OK, "start_env={start_env:?}");
    assert!(start_env.data.unwrap().recording);

    // Snapshot DOM & click the real "Buy Now" button in Chrome.
    let (snap_st, snap_env) = call_router_json::<SnapshotResponse>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/snapshot"),
        Some(
            serde_json::to_value(SnapshotRequest {
                mode: SnapshotMode::Full,
                since_rev: None,
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(snap_st, StatusCode::OK);
    let snap = snap_env.data.unwrap();
    let buy_btn = snap
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name.contains("Buy Now"))
        .expect("Buy Now button present in Chrome AXTree")
        .handle
        .clone();

    let (act_st, act_env) = call_router_json::<ActResponse>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/act"),
        Some(
            serde_json::to_value(ActRequest {
                actions: vec![ActKind::Click { handle: buy_btn }],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(act_st, StatusCode::OK, "act_env={act_env:?}");

    // Wait until Chrome finishes both API calls and CDP captures their responses.
    let deadline = Instant::now() + Duration::from_secs(10);
    let ready_status = loop {
        let (_, st_env) = call_router_json::<ScriptRecordingStatus>(
            &router,
            Method::GET,
            &format!("/v1/hands/{hand_id}/record/status"),
            None,
        )
        .await;
        let rec = st_env.data.unwrap();
        if rec.captured_count >= 2
            && rec.captured_requests.iter().all(|r| r.status == Some(200))
            && order_hits.load(Ordering::SeqCst) >= 1
        {
            break rec;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Chrome CDP recorder to capture 2 API calls; last={rec:?}"
        );
        sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(ready_status.captured_count, 2);
    assert!(
        ready_status.ignored_static_count >= 1,
        "expected /static/theme.css to be filtered out, got {ready_status:?}"
    );

    // Stop recording -> synthesize 2-step ProtocolPipeline + save cookies to Vault!
    let (stop_st, stop_env) = call_router_json::<StopScriptRecordingResponse>(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/record/stop"),
        Some(
            serde_json::to_value(StopScriptRecordingRequest {
                script_name: Some("chrome-e2e-shop".to_owned()),
                description: Some("Recorded from live Chrome CDP".to_owned()),
                save_script: true,
                save_cookies_to_vault: true,
                vault_session_key: None,
                min_status: None,
                max_status: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(stop_st, StatusCode::OK, "stop_env={stop_env:?}");
    let stopped = stop_env.data.unwrap();
    assert_eq!(stopped.captured_count, 2);
    assert_eq!(
        stopped.synthesized_steps, 2,
        "pipeline={:?}",
        stopped.pipeline
    );
    assert!(
        stopped
            .extracted_variables
            .contains(&"step1_token".to_owned()),
        "expected step1_token auto-wired, got {:?}",
        stopped.extracted_variables
    );
    assert!(stopped.extracted_variables.contains(&"order_id".to_owned()));
    assert!(
        stopped
            .extracted_variables
            .contains(&"checkout_url".to_owned())
    );
    assert!(
        stopped.cookies_captured >= 1,
        "expected HttpOnly session cookie captured from Chrome"
    );
    assert!(stopped.cookies_saved_to_vault);
    assert_eq!(
        stopped.saved_script_name.as_deref(),
        Some("chrome-e2e-shop")
    );

    let reparsed: ProtocolPipelineSpec = toml::from_str(&stopped.pipeline_toml).unwrap();
    assert_eq!(reparsed, stopped.pipeline);

    // Close the Chrome Hand completely -> 0 browser processes running!
    let (del_st, _) = call_router_json::<HandSummary>(
        &router,
        Method::DELETE,
        &format!("/v1/hands/{hand_id}"),
        None,
    )
    .await;
    assert_eq!(del_st, StatusCode::OK);

    // Replay the synthesized pipeline with 0 browsers in milliseconds!
    let (run_st, run_env) = call_router_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                script_name: Some("chrome-e2e-shop".to_owned()),
                materialize_browser_on_handoff: Some(false),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(run_st, StatusCode::OK, "run_env={run_env:?}");
    let run = run_env.data.unwrap();
    assert!(run.ok, "zero-browser Chrome replay failed: {run:?}");
    assert!(!run.browser_launched, "expected browser_launched == false");
    assert!(run.hand_id.is_none());
    assert_eq!(run.handoff_action, ScriptHandoffAction::HandoffPayment);
    assert_eq!(run.order_id.as_deref(), Some("ORD-CHROME-2"));
    assert_eq!(
        run.checkout_url.as_deref(),
        Some(format!("http://{shop_addr}/checkout?order=ORD-CHROME-2").as_str())
    );
    assert_eq!(order_hits.load(Ordering::SeqCst), 2);
    assert!(
        run.total_latency_ms < 250,
        "expected fast millisecond zero-browser replay, got {}ms",
        run.total_latency_ms
    );
    eprintln!(
        "real_chrome_cdp_script_recorder_e2e: 2-step zero-browser replay completed in {}ms (order_id={:?})",
        run.total_latency_ms, run.order_id
    );

    live.shutdown().await;
    shop_handle.abort();
}

#[tokio::test]
async fn official_embedded_ed25519_ota_key_verification_and_fail_closed_tamper_rejection() {
    assert_eq!(
        OFFICIAL_OTA_PUBLIC_KEY_B64,
        "H7Kpi/8GrvYVfDuJe3LDdeO6HgvxIvW5EIZX2erDlwM="
    );

    let temp = tempfile::tempdir().unwrap();
    let base_dir = temp.path();
    let artifact_bytes = b"sahasrad-v1.3.0-signed-release-binary";
    let artifact_sha = sha256_hex(artifact_bytes);
    let artifact_path = base_dir.join("sahasrad-1.3.0");
    fs::write(&artifact_path, artifact_bytes).unwrap();
    let artifact_url = format!("file://{}", artifact_path.display());

    // Generate a real Ed25519 keypair to sign `sahasra-ota-v1:1.3.0:<sha256>`.
    let signing_key = SigningKey::from_bytes(&[0x3C_u8; 32]);
    let custom_pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let canonical_msg = canonical_ota_signing_message("1.3.0", &artifact_sha);
    assert_eq!(
        canonical_msg,
        format!("sahasra-ota-v1:1.3.0:{artifact_sha}")
    );
    let valid_sig = signing_key.sign(canonical_msg.as_bytes()).to_bytes();
    let valid_sig_b64 = STANDARD.encode(valid_sig);

    // Direct crypto verification passes for matching key and rejects tampered version/sha/sig/key.
    assert!(
        verify_ota_ed25519_signature("1.3.0", &artifact_sha, &valid_sig_b64, &custom_pubkey_b64)
            .is_ok()
    );
    assert!(
        verify_ota_ed25519_signature("1.3.1", &artifact_sha, &valid_sig_b64, &custom_pubkey_b64)
            .is_err()
    );
    assert!(
        verify_ota_ed25519_signature(
            "1.3.0",
            &sha256_hex(b"tampered-artifact"),
            &valid_sig_b64,
            &custom_pubkey_b64,
        )
        .is_err()
    );
    let mut tampered_sig = valid_sig;
    tampered_sig[63] ^= 0x01;
    let tampered_sig_b64 = STANDARD.encode(tampered_sig);
    assert!(
        verify_ota_ed25519_signature(
            "1.3.0",
            &artifact_sha,
            &tampered_sig_b64,
            &custom_pubkey_b64,
        )
        .is_err()
    );
    assert!(
        verify_ota_ed25519_signature(
            "1.3.0",
            &artifact_sha,
            &valid_sig_b64,
            OFFICIAL_OTA_PUBLIC_KEY_B64,
        )
        .is_err()
    );

    let backend: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://ota-official-key",
    ));
    let scheduler = Arc::new(ScheduleManager::new(Arc::clone(&backend)));

    // 1. Default OtaManager embeds OFFICIAL_OTA_PUBLIC_KEY_B64 with zero configuration.
    let default_ota = Arc::new(OtaManager::new(
        Arc::clone(&backend),
        Arc::clone(&scheduler),
        base_dir.join("ota-default"),
    ));
    if std::env::var("SAHASRA_OTA_PUBLIC_KEY_B64").is_err() {
        assert_eq!(
            default_ota.effective_public_key_b64(),
            Some(OFFICIAL_OTA_PUBLIC_KEY_B64)
        );
    }

    // Staging with an untrusted signature against the embedded official key fails closed!
    let forged_err = default_ota
        .stage(OtaStageRequest {
            version: Some("1.3.0".to_owned()),
            artifact_url: Some(artifact_url.clone()),
            sha256: Some(artifact_sha.clone()),
            signature_b64: Some(valid_sig_b64.clone()),
            manifest_url: None,
            public_key_b64: None,
        })
        .await
        .expect_err("signature from untrusted key must fail closed against official key");
    assert!(
        forged_err.to_string().to_lowercase().contains("signature"),
        "expected signature error, got {forged_err}"
    );

    // Auto-OTA tick with require_ed25519_signature=true uses embedded official key out-of-the-box:
    // unsigned manifest fails closed on missing signature (NOT missing key!).
    let unsigned_manifest_path = base_dir.join("manifest-unsigned.json");
    fs::write(
        &unsigned_manifest_path,
        serde_json::to_vec(&serde_json::json!({
            "version": "9.0.0",
            "artifact_url": artifact_url,
            "sha256": artifact_sha,
        }))
        .unwrap(),
    )
    .unwrap();
    default_ota
        .update_policy(OtaAutoPolicy {
            enabled: true,
            check_interval_secs: 300,
            auto_stage: true,
            auto_apply_when_idle: false,
            channel: OtaChannel::Stable,
            manifest_url: Some(format!("file://{}", unsigned_manifest_path.display())),
            require_ed25519_signature: true,
        })
        .await
        .unwrap();
    let auto_missing_sig_err = default_ota
        .run_auto_update_tick()
        .await
        .expect_err("unsigned manifest must fail closed in auto-OTA");
    assert!(
        auto_missing_sig_err
            .to_string()
            .contains("missing required Ed25519 signature"),
        "expected missing signature error (meaning embedded key was active), got {auto_missing_sig_err}"
    );

    // 2. Explicit trusted key override verifies valid 1.3.0 signature and rejects tampering.
    let custom_ota = OtaManager::new(
        Arc::clone(&backend),
        Arc::clone(&scheduler),
        base_dir.join("ota-custom"),
    )
    .with_trusted_public_key_b64(&custom_pubkey_b64);
    assert_eq!(
        custom_ota.effective_public_key_b64(),
        Some(custom_pubkey_b64.as_str())
    );

    let staged = custom_ota
        .stage(OtaStageRequest {
            version: Some("1.3.0".to_owned()),
            artifact_url: Some(artifact_url.clone()),
            sha256: Some(artifact_sha.clone()),
            signature_b64: Some(valid_sig_b64),
            manifest_url: None,
            public_key_b64: None,
        })
        .await
        .expect("valid signed 1.3.0 artifact must stage");
    assert!(staged.signature_verified);
    assert_eq!(staged.staged_version, "1.3.0");

    // Missing signature with explicit trusted key fails closed.
    let missing_sig_err = custom_ota
        .stage(OtaStageRequest {
            version: Some("1.3.0".to_owned()),
            artifact_url: Some(artifact_url.clone()),
            sha256: Some(artifact_sha.clone()),
            signature_b64: None,
            manifest_url: None,
            public_key_b64: None,
        })
        .await
        .expect_err("missing signature must fail closed when trusted key is configured");
    assert!(
        missing_sig_err
            .to_string()
            .to_lowercase()
            .contains("signature")
    );

    // 3. Unsigned dev mode disables embedded official key cleanly for local dev staging.
    let dev_ota = OtaManager::new(
        Arc::clone(&backend),
        Arc::clone(&scheduler),
        base_dir.join("ota-dev"),
    )
    .with_unsigned_dev_mode();
    assert_eq!(dev_ota.effective_public_key_b64(), None);
    let dev_staged = dev_ota
        .stage(OtaStageRequest {
            version: Some("1.3.0".to_owned()),
            artifact_url: Some(artifact_url),
            sha256: Some(artifact_sha),
            signature_b64: None,
            manifest_url: None,
            public_key_b64: None,
        })
        .await
        .expect("unsigned dev staging should succeed when unsigned dev mode is enabled");
    assert!(!dev_staged.signature_verified);
}
