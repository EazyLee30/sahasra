//! Comprehensive integration tests for Wave F daemon features:
//! 1. Zero-browser multi-step `ProtocolPipeline` with cookie chaining, CSRF extraction,
//!    pure-Rust RFC 2104 HMAC-SHA256 signing, secret env redaction, anti-bot fail-closed halt,
//!    Enclave `NetPolicyGuard` enforcement, and on-demand Chromium `Takeover` handoff.
//! 2. External Python 3 `ScriptHand` with `0o600` Vault session cookie bridge (auto-deleted on
//!    exit), structured `handoff_payment`, and fail-closed `halt_verification`.
//! 3. `ExecutionProfile::ScriptPipeline` schedule running with 0 Chromium processes during
//!    countdown/waiting until checkout `WaitingHumanPayment` handoff.
//! 4. Script hot-reload (`POST /v1/scripts` + `POST /v1/system/reload`), persistent background
//!    auto-OTA policy (`/v1/system/update/policy`), and idempotent startup hot-upgrade checkpoint
//!    recovery (`OtaManager::recover_from_hot_upgrade_checkpoint` -> `last_recovery`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Query;
use axum::http::header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use ed25519_dalek::{Signer as _, SigningKey};
use http_body_util::BodyExt as _;
use sahasra_core::{
    ApiEnvelope, AuditRecord, CreateHandRequest, EnclaveConfig, EngineMode, GlobalConfig,
    HandState, HandSummary, InteractionMode, sha256_hex,
};
use sahasra_proto::CookieRecord;
use sahasrad::{
    AppState, ConfigReloadRequest, ConfigReloadResponse, ControlPlaneBackend,
    CreateScheduleRequest, DeleteScriptResponse, ExecutionProfile, HumanHandoffMode,
    LocalDaemonBackend, OtaApplyRequest, OtaApplyResponse, OtaAutoPolicy, OtaChannel, OtaManager,
    OtaStageRequest, OtaStageResponse, OtaStatusResponse, ProtocolPipelineSpec,
    ProtocolPipelineStep, ScheduleManager, ScheduleTaskSummary, ScriptHandoffAction, ScriptKind,
    ScriptManager, ScriptRecord, ScriptRunRequest, ScriptRunResult, ScriptSource, ScriptSummary,
    UpsertScriptRequest, WatchTaskState, WatchTrigger, build_router, canonical_ota_signing_message,
    hmac_sha256_hex,
};
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;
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

fn pick_safe_secret_env() -> (&'static str, String) {
    for candidate in ["CARGO_MANIFEST_DIR", "HOME", "PATH"] {
        if let Ok(val) = std::env::var(candidate)
            && val.len() >= 6
        {
            return (candidate, val);
        }
    }
    panic!("expected at least one standard environment variable to be set");
}

#[tokio::test]
async fn zero_browser_multi_step_protocol_pipeline_hmac_cookie_chaining_and_payment_handoff() {
    let (secret_env_name, secret_env_val) = pick_safe_secret_env();
    let expected_sig = hmac_sha256_hex(secret_env_val.as_bytes(), b"csrf-tok-888|sku=GPU-5090");
    let expected_secret_for_route = secret_env_val.clone();
    let expected_sig_for_route = expected_sig.clone();

    let reserve_hits = Arc::new(AtomicUsize::new(0));
    let reserve_hits_route = Arc::clone(&reserve_hits);

    let shop = Router::new()
        .route(
            "/api/session",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(
                    SET_COOKIE,
                    HeaderValue::from_static("sid=abc123; Path=/; HttpOnly"),
                );
                (
                    StatusCode::OK,
                    headers,
                    Json(serde_json::json!({ "csrf": "csrf-tok-888" })),
                )
            }),
        )
        .route(
            "/api/reserve",
            post(
                move |headers: HeaderMap, Query(params): Query<BTreeMap<String, String>>| {
                    let expected_sig = expected_sig_for_route.clone();
                    let expected_secret = expected_secret_for_route.clone();
                    let hits = Arc::clone(&reserve_hits_route);
                    async move {
                        let cookie = headers
                            .get(COOKIE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let csrf = headers
                            .get("x-csrf")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let sig = headers
                            .get("x-signature")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        let api_key = params
                            .get("api_key")
                            .map(String::as_str)
                            .unwrap_or_default();

                        if !cookie.contains("sid=abc123")
                            || csrf != "csrf-tok-888"
                            || sig != expected_sig
                            || api_key != expected_secret
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(serde_json::json!({
                                    "ok": false,
                                    "cookie": cookie,
                                    "csrf": csrf,
                                    "sig_match": sig == expected_sig,
                                    "key_match": api_key == expected_secret
                                })),
                            )
                                .into_response();
                        }
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({ "reserved": true, "token": "resv-42" })),
                        )
                            .into_response()
                    }
                },
            ),
        )
        .route(
            "/api/order",
            post(|headers: HeaderMap| async move {
                let cookie = headers
                    .get(COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if !cookie.contains("sid=abc123") {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(serde_json::json!({ "error": "missing chained session cookie" })),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "data": {
                            "order_id": "ORD-777",
                            "checkout_url": "/pay?id=ORD-777"
                        }
                    })),
                )
                    .into_response()
            }),
        )
        .route(
            "/api/challenge",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("x-captcha", HeaderValue::from_static("required"));
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    headers,
                    "verify you are human",
                )
                    .into_response()
            }),
        )
        .route("/pay", get(|| async { "Checkout Page ORD-777" }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    let local = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://wave-f-pipeline",
    ));
    let mut locked = EnclaveConfig::default_for("strict-enclave");
    locked.network.allow_domains = vec!["only-allowed.invalid".to_owned()];
    local.register_enclave(locked).await.unwrap();

    let state = AppState::new(Arc::clone(&local) as Arc<dyn ControlPlaneBackend>);
    let router = build_router(state.clone());

    let mut s1_extract = BTreeMap::new();
    s1_extract.insert("csrf".to_owned(), "csrf".to_owned());
    let mut s1_cookie = BTreeMap::new();
    s1_cookie.insert("session_id".to_owned(), "sid".to_owned());

    let mut s2_headers = BTreeMap::new();
    s2_headers.insert("X-CSRF".to_owned(), "{{csrf}}".to_owned());
    s2_headers.insert(
        "X-Signature".to_owned(),
        format!("{{{{hmac_sha256:{secret_env_name}:{{{{csrf}}}}|sku={{{{sku}}}}}}}}"),
    );

    let mut s3_extract = BTreeMap::new();
    s3_extract.insert("order_id".to_owned(), "data.order_id".to_owned());
    s3_extract.insert("checkout_url".to_owned(), "data.checkout_url".to_owned());

    let mut vars = BTreeMap::new();
    vars.insert("sku".to_owned(), "GPU-5090".to_owned());

    let base_pipeline = ProtocolPipelineSpec {
        steps: vec![
            ProtocolPipelineStep {
                name: "session".to_owned(),
                method: "GET".to_owned(),
                url: format!("http://{addr}/api/session"),
                headers: BTreeMap::new(),
                body: None,
                extract_json: s1_extract,
                extract_header: BTreeMap::new(),
                extract_cookie: s1_cookie,
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            },
            ProtocolPipelineStep {
                name: "reserve".to_owned(),
                method: "POST".to_owned(),
                url: format!("http://{addr}/api/reserve?api_key={{{{env:{secret_env_name}}}}}"),
                headers: s2_headers,
                body: Some(r#"{"sku":"{{sku}}","nonce":"{{uuid}}"}"#.to_owned()),
                extract_json: BTreeMap::new(),
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            },
            ProtocolPipelineStep {
                name: "order".to_owned(),
                method: "POST".to_owned(),
                url: format!("http://{addr}/api/order"),
                headers: BTreeMap::new(),
                body: Some(r#"{"sku":"{{sku}}"}"#.to_owned()),
                extract_json: s3_extract,
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            },
        ],
        vars,
        handoff_checkout_var: Some("checkout_url".to_owned()),
        handoff_order_id_var: Some("order_id".to_owned()),
        materialize_browser_on_handoff: false,
    };

    // Run 1: Zero-browser mode (`materialize_browser_on_handoff: false`).
    let (status1, env1) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                pipeline: Some(base_pipeline.clone()),
                materialize_browser_on_handoff: Some(false),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status1, StatusCode::OK);
    let run1 = env1.data.expect("run1 result");
    assert!(run1.ok, "run1 failed: {run1:?}");
    assert!(!run1.browser_launched, "expected zero Chromium processes");
    assert!(run1.hand_id.is_none());
    assert!(run1.takeover_token.is_none());
    assert_eq!(run1.handoff_action, ScriptHandoffAction::HandoffPayment);
    assert_eq!(run1.order_id.as_deref(), Some("ORD-777"));
    assert_eq!(
        run1.checkout_url.as_deref(),
        Some(format!("http://{addr}/pay?id=ORD-777").as_str())
    );
    assert_eq!(run1.steps.len(), 3);
    assert_eq!(
        run1.extracted_vars.get("session_id").map(String::as_str),
        Some("abc123")
    );
    assert!(
        run1.total_latency_ms < 50,
        "expected sub-50ms local zero-browser 3-step pipeline latency, got {} ms",
        run1.total_latency_ms
    );
    eprintln!(
        "measured 3-step zero-browser ProtocolPipeline total_latency_ms={}ms",
        run1.total_latency_ms
    );

    // Secret redaction check: secret env value MUST be scrubbed to [REDACTED].
    assert!(
        run1.steps[1].url.contains("[REDACTED]"),
        "expected [REDACTED] in step 2 URL telemetry, got {}",
        run1.steps[1].url
    );
    let serialized_run1 = serde_json::to_string(&run1).unwrap();
    assert!(
        !serialized_run1.contains(&secret_env_val),
        "secret env value leaked into ScriptRunResult diagnostics!"
    );

    // Confirm 0 browser Hands exist in backend after zero-browser run.
    let (_, hands_after_run1) =
        call_json::<Vec<HandSummary>>(&router, Method::GET, "/v1/hands", None).await;
    assert!(hands_after_run1.data.unwrap().is_empty());

    // Run 2: On-demand browser materialization into Takeover (`materialize_browser_on_handoff: true`).
    let (status2, env2) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                pipeline: Some(base_pipeline.clone()),
                materialize_browser_on_handoff: Some(true),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status2, StatusCode::OK);
    let run2 = env2.data.expect("run2 result");
    assert!(run2.ok);
    assert!(run2.browser_launched);
    assert_eq!(run2.handoff_action, ScriptHandoffAction::HandoffPayment);
    assert_eq!(
        run2.checkout_url.as_deref(),
        Some(format!("http://{addr}/pay?id=ORD-777").as_str())
    );
    assert!(run2.takeover_token.is_some());
    let materialized_hand = run2.hand_id.expect("materialized hand_id");

    let (_, hand_env) = call_json::<HandSummary>(
        &router,
        Method::GET,
        &format!("/v1/hands/{materialized_hand}"),
        None,
    )
    .await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);
    assert_eq!(hand.engine_mode, EngineMode::Full);
    assert_eq!(
        hand.url.as_deref(),
        Some(format!("http://{addr}/pay?id=ORD-777").as_str())
    );

    // Chained cookie `sid=abc123` must have been transferred into the materialized Hand.
    let transferred_cookies = local.export_hand_cookies(&materialized_hand).await.unwrap();
    assert!(
        transferred_cookies
            .iter()
            .any(|c| c.name == "sid" && c.value == "abc123"),
        "expected chained cookie `sid=abc123` in materialized Hand, got {transferred_cookies:?}"
    );
    assert_eq!(reserve_hits.load(Ordering::SeqCst), 2);

    // Run 3: Enclave NetPolicyGuard must block disallowed domains fail-closed (HTTP 403).
    let (blocked_st, blocked_env) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                pipeline: Some(base_pipeline),
                enclave: Some("strict-enclave".to_owned()),
                materialize_browser_on_handoff: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(blocked_st, StatusCode::FORBIDDEN);
    assert!(!blocked_env.ok);

    // Run 4: HTTP 429 + x-captcha header halts fail-closed into HaltVerification.
    let challenge_pipeline = ProtocolPipelineSpec {
        steps: vec![ProtocolPipelineStep {
            name: "gated".to_owned(),
            method: "GET".to_owned(),
            url: format!("http://{addr}/api/challenge"),
            headers: BTreeMap::new(),
            body: None,
            extract_json: BTreeMap::new(),
            extract_header: BTreeMap::new(),
            extract_cookie: BTreeMap::new(),
            expect_status_min: 200,
            expect_status_max: 299,
            timeout_ms: Some(5_000),
        }],
        vars: BTreeMap::new(),
        handoff_checkout_var: None,
        handoff_order_id_var: None,
        materialize_browser_on_handoff: false,
    };
    let (chal_st, chal_env) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                pipeline: Some(challenge_pipeline),
                materialize_browser_on_handoff: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(chal_st, StatusCode::OK);
    let chal = chal_env.data.unwrap();
    assert!(!chal.ok);
    assert_eq!(chal.handoff_action, ScriptHandoffAction::HaltVerification);

    server.abort();
}

#[tokio::test]
async fn python_script_hand_vault_cookie_bridge_handoff_and_captcha_halt() {
    let shop = Router::new().route("/py-checkout", get(|| async { "Python Checkout Ready" }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    let local = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://wave-f-python",
    ));
    let state = AppState::new(Arc::clone(&local) as Arc<dyn ControlPlaneBackend>);
    let router = build_router(state.clone());

    // Create a source Hand and seed Vault session cookies to verify the 0o600 cookie bridge.
    let source = local
        .create_hand(CreateHandRequest {
            name: "vault-source-hand".to_owned(),
            enclave: "default".to_owned(),
            url: Some(format!("http://{addr}/py-checkout")),
            engine_mode: EngineMode::Eco,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        })
        .await
        .unwrap();
    local
        .inject_hand_cookies(
            &source.hand_id,
            vec![CookieRecord {
                name: "vault_sess".to_owned(),
                value: "token-xyz-999".to_owned(),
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

    let py_handoff_script = format!(
        r#"
import json, os, stat, sys

cookie_file = os.environ["SAHASRA_SESSION_COOKIES_FILE"]
mode = stat.S_IMODE(os.stat(cookie_file).st_mode)
assert mode == 0o600, f"expected 0600 permissions, got {{oct(mode)}}"
with open(cookie_file, "r", encoding="utf-8") as fh:
    cookies = json.load(fh)
by_name = {{c["name"]: c["value"] for c in cookies}}
assert by_name.get("vault_sess") == "token-xyz-999", f"missing cookie: {{by_name}}"
vars_in = json.loads(os.environ["SAHASRA_VARS_JSON"])
assert vars_in.get("item") == "limited-drop"
print(cookie_file, file=sys.stderr)
print(json.dumps({{
    "action": "handoff_payment",
    "checkout_url": "http://{addr}/py-checkout",
    "order_id": "PY-101",
    "vars": {{"bridged_cookie": by_name["vault_sess"], "enclave": os.environ["SAHASRA_ENCLAVE"]}}
}}))
"#
    );

    let mut run_vars = BTreeMap::new();
    run_vars.insert("item".to_owned(), "limited-drop".to_owned());

    let (status, env) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                kind: Some(ScriptKind::Python),
                content: Some(py_handoff_script),
                source_hand_id: Some(source.hand_id.clone()),
                vars: run_vars,
                materialize_browser_on_handoff: Some(true),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res = env.data.expect("python handoff result");
    assert!(res.ok, "python script failed: {res:?}");
    assert_eq!(res.kind, ScriptKind::Python);
    assert_eq!(res.exit_code, Some(0));
    assert_eq!(res.handoff_action, ScriptHandoffAction::HandoffPayment);
    assert_eq!(res.order_id.as_deref(), Some("PY-101"));
    assert_eq!(
        res.checkout_url.as_deref(),
        Some(format!("http://{addr}/py-checkout").as_str())
    );
    assert!(res.browser_launched);
    assert_eq!(res.hand_id.as_ref(), Some(&source.hand_id));
    assert!(res.takeover_token.is_some());
    assert_eq!(
        res.extracted_vars.get("bridged_cookie").map(String::as_str),
        Some("token-xyz-999")
    );

    // Temp cookie file MUST be deleted immediately on script exit.
    let temp_cookie_path = PathBuf::from(res.stderr.as_deref().unwrap_or_default().trim());
    assert!(
        !temp_cookie_path.as_os_str().is_empty(),
        "expected script stderr to print temp cookie path"
    );
    assert!(
        !temp_cookie_path.exists(),
        "temp session cookie file `{}` was not cleaned up after script exit!",
        temp_cookie_path.display()
    );

    // Source Hand was upgraded Eco -> Full and placed in Takeover.
    let (_, hand_env) = call_json::<HandSummary>(
        &router,
        Method::GET,
        &format!("/v1/hands/{}", source.hand_id),
        None,
    )
    .await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.engine_mode, EngineMode::Full);
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);

    // Second Python script: structured `halt_verification` proves fail-closed verification halt.
    let py_halt_script = r#"
import json
print(json.dumps({
    "action": "halt_verification",
    "reason": "slider captcha encountered in python script"
}))
"#
    .to_owned();

    let (halt_status, halt_env) = call_json::<ScriptRunResult>(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(
            serde_json::to_value(ScriptRunRequest {
                kind: Some(ScriptKind::Python),
                content: Some(py_halt_script),
                materialize_browser_on_handoff: Some(true),
                notify_desktop: Some(false),
                ..ScriptRunRequest::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(halt_status, StatusCode::OK);
    let halt_res = halt_env.data.expect("halt result");
    assert!(
        !halt_res.ok,
        "halt_verification must be fail-closed (ok=false)"
    );
    assert_eq!(
        halt_res.handoff_action,
        ScriptHandoffAction::HaltVerification
    );
    assert!(halt_res.browser_launched);
    assert!(halt_res.takeover_token.is_some());
    assert!(
        halt_res
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("slider captcha")
    );

    server.abort();
}

#[tokio::test]
async fn script_pipeline_schedule_runs_zero_browser_until_handoff() {
    let shop = Router::new()
        .route(
            "/api/session",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(
                    SET_COOKIE,
                    HeaderValue::from_static("sch_sid=pipe42; Path=/"),
                );
                (
                    StatusCode::OK,
                    headers,
                    Json(serde_json::json!({ "token": "tok-42" })),
                )
            }),
        )
        .route(
            "/api/order",
            post(|headers: HeaderMap| async move {
                let cookie = headers
                    .get(COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                let token = headers
                    .get("x-token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if !cookie.contains("sch_sid=pipe42") || token != "tok-42" {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "data": {
                            "order_id": "ORD-SCH-42",
                            "checkout_url": "/pay?id=ORD-SCH-42"
                        }
                    })),
                )
                    .into_response()
            }),
        )
        .route("/pay", get(|| async { "Scheduled Checkout Ready" }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, shop).await;
    });

    let state = AppState::local_default(GlobalConfig::default(), "mem://wave-f-schedule");
    let router = build_router(state.clone());

    let mut s1_extract = BTreeMap::new();
    s1_extract.insert("token".to_owned(), "token".to_owned());
    let mut s2_headers = BTreeMap::new();
    s2_headers.insert("X-Token".to_owned(), "{{token}}".to_owned());
    let mut s2_extract = BTreeMap::new();
    s2_extract.insert("order_id".to_owned(), "data.order_id".to_owned());
    s2_extract.insert("checkout_url".to_owned(), "data.checkout_url".to_owned());

    let pipeline = ProtocolPipelineSpec {
        steps: vec![
            ProtocolPipelineStep {
                name: "init_session".to_owned(),
                method: "GET".to_owned(),
                url: format!("http://{addr}/api/session"),
                headers: BTreeMap::new(),
                body: None,
                extract_json: s1_extract,
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            },
            ProtocolPipelineStep {
                name: "place_order".to_owned(),
                method: "POST".to_owned(),
                url: format!("http://{addr}/api/order"),
                headers: s2_headers,
                body: Some(r#"{"sku":"{{sku}}"}"#.to_owned()),
                extract_json: s2_extract,
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            },
        ],
        vars: BTreeMap::new(),
        handoff_checkout_var: Some("checkout_url".to_owned()),
        handoff_order_id_var: Some("order_id".to_owned()),
        materialize_browser_on_handoff: true,
    };

    let mut script_vars = BTreeMap::new();
    script_vars.insert("sku".to_owned(), "DROP-42".to_owned());

    let run_at = Utc::now() + chrono::Duration::milliseconds(300);
    let create_req = CreateScheduleRequest {
        name: "zero-browser-drop".to_owned(),
        enclave: Some("default".to_owned()),
        url: format!("http://{addr}/api/session"),
        existing_hand_id: None,
        trigger: WatchTrigger::At {
            run_at,
            prewarm_secs: 10,
        },
        pre_payment_actions: Vec::new(),
        handoff_mode: HumanHandoffMode::WaitForHumanPayment,
        notify_desktop: false,
        captcha_guard_keywords: Vec::new(),
        execution_profile: ExecutionProfile::ScriptPipeline,
        calibrate_server_clock: true,
        protocol_probe: None,
        protocol_action: None,
        script_name: None,
        script_pipeline: Some(pipeline),
        script_vars,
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
    assert_eq!(created.execution_profile, ExecutionProfile::ScriptPipeline);
    assert_eq!(created.state, WatchTaskState::Scheduled);

    // During countdown (even though `prewarm_secs = 10` is already elapsed!), ScriptPipeline MUST
    // maintain 0 browser Hands until the trigger fires and reaches payment handoff.
    sleep(Duration::from_millis(60)).await;
    let (_, hands_during_wait) =
        call_json::<Vec<HandSummary>>(&router, Method::GET, "/v1/hands", None).await;
    assert!(
        hands_during_wait.data.unwrap().is_empty(),
        "ScriptPipeline must NOT spawn Chromium during Scheduled countdown"
    );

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
        "summary={waiting:?}"
    );
    assert_eq!(waiting.order_id.as_deref(), Some("ORD-SCH-42"));
    assert_eq!(
        waiting.checkout_url.as_deref(),
        Some(format!("http://{addr}/pay?id=ORD-SCH-42").as_str())
    );
    let dispatch_us = waiting
        .trigger_dispatch_latency_us
        .expect("script execution measured in microseconds");
    assert_eq!(
        waiting.trigger_dispatch_latency_ms,
        Some(dispatch_us / 1000)
    );
    assert!(waiting.takeover_token.is_some());

    let hand_id = waiting.hand_id.expect("handoff Hand materialized");
    let (_, hand_env) =
        call_json::<HandSummary>(&router, Method::GET, &format!("/v1/hands/{hand_id}"), None).await;
    let hand = hand_env.data.unwrap();
    assert_eq!(hand.state, HandState::Paused);
    assert_eq!(hand.interaction_mode, InteractionMode::Takeover);

    state.scheduler().cancel_all().await;
    server.abort();
}

#[tokio::test]
async fn hot_upgrade_checkpoint_recovery_auto_ota_policy_and_script_hot_reload() {
    let temp = tempfile::tempdir().unwrap();
    let base_dir = temp.path();
    let ota_dir = base_dir.join("ota");
    let target_bin = base_dir.join("bin").join("sahasrad");
    fs::create_dir_all(target_bin.parent().unwrap()).unwrap();
    fs::write(&target_bin, b"sahasrad-v1.1.0-old").unwrap();

    // Prepare signed v9.9.9 binary artifact on disk (file://).
    let signing_key = SigningKey::from_bytes(&[0x55_u8; 32]);
    let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
    let new_binary_bytes = b"sahasrad-v9.9.9-upgraded";
    let new_sha = sha256_hex(new_binary_bytes);
    let new_sig = signing_key.sign(canonical_ota_signing_message("9.9.9", &new_sha).as_bytes());
    let new_sig_b64 = STANDARD.encode(new_sig.to_bytes());
    let artifact_path = base_dir.join("sahasrad-v9.9.9.bin");
    fs::write(&artifact_path, new_binary_bytes).unwrap();
    let artifact_url = format!("file://{}", artifact_path.display());

    // Instance 1: register script, hot-reload, update auto-OTA policy, create active Hand, apply OTA.
    let backend1: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://wave-f-ota-1",
    ));
    let scripts1 = Arc::new(ScriptManager::new(
        Arc::clone(&backend1),
        base_dir.join("scripts"),
    ));
    let scheduler1 = Arc::new(
        ScheduleManager::with_state_path(
            Arc::clone(&backend1),
            base_dir.join("schedules_state.json"),
        )
        .with_scripts(Arc::clone(&scripts1)),
    );
    let ota1 = Arc::new(
        OtaManager::new(
            Arc::clone(&backend1),
            Arc::clone(&scheduler1),
            ota_dir.clone(),
        )
        .with_scripts(Arc::clone(&scripts1))
        .with_target_binary(target_bin.clone())
        .with_trusted_public_key_b64(&pubkey_b64),
    );
    let state1 = AppState::new(Arc::clone(&backend1))
        .with_scripts(Arc::clone(&scripts1))
        .with_scheduler(Arc::clone(&scheduler1))
        .with_ota_manager(Arc::clone(&ota1));
    let router1 = build_router(state1);

    // 1) Verify 3 built-in script templates exist initially.
    let (list_st, list_env) =
        call_json::<Vec<ScriptSummary>>(&router1, Method::GET, "/v1/scripts", None).await;
    assert_eq!(list_st, StatusCode::OK);
    let builtins = list_env.data.unwrap();
    assert_eq!(builtins.len(), 3);
    assert!(builtins.iter().all(|s| s.source == ScriptSource::Builtin));

    // 2) Save a user script via POST /v1/scripts (HTTP 201) and inspect via GET /v1/scripts/{name}.
    let (upsert_st, upsert_env) = call_json::<ScriptRecord>(
        &router1,
        Method::POST,
        "/v1/scripts",
        Some(
            serde_json::to_value(UpsertScriptRequest {
                name: "custom-restock-check".to_owned(),
                kind: ScriptKind::Shell,
                description: Some("Fast shell health probe".to_owned()),
                content: Some(r#"echo '{"action":"done"}'"#.to_owned()),
                pipeline: None,
                tags: vec!["custom".to_owned()],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(upsert_st, StatusCode::CREATED);
    assert_eq!(upsert_env.data.unwrap().source, ScriptSource::User);

    let (get_st, get_env) = call_json::<ScriptRecord>(
        &router1,
        Method::GET,
        "/v1/scripts/custom-restock-check",
        None,
    )
    .await;
    assert_eq!(get_st, StatusCode::OK);
    assert_eq!(get_env.data.unwrap().name, "custom-restock-check");

    // 3) Hot-reload via POST /v1/system/reload -> scripts_loaded >= 4 & hot_reloaded == true.
    let (reload_st, reload_env) = call_json::<ConfigReloadResponse>(
        &router1,
        Method::POST,
        "/v1/system/reload",
        Some(serde_json::to_value(ConfigReloadRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(reload_st, StatusCode::OK);
    let reload_resp = reload_env.data.unwrap();
    assert!(reload_resp.reloaded);
    assert!(
        reload_resp.scripts_loaded >= 4,
        "expected >= 4 scripts (3 builtins + 1 user), got {}",
        reload_resp.scripts_loaded
    );

    let (_, list_after_reload) =
        call_json::<Vec<ScriptSummary>>(&router1, Method::GET, "/v1/scripts", None).await;
    let custom_summary = list_after_reload
        .data
        .unwrap()
        .into_iter()
        .find(|s| s.name == "custom-restock-check")
        .expect("custom script present after reload");
    assert!(custom_summary.hot_reloaded);

    // 4) Update auto-OTA policy via POST /v1/system/update/policy (verifying >=300s clamp & persistence).
    let (pol_st, pol_env) = call_json::<OtaAutoPolicy>(
        &router1,
        Method::POST,
        "/v1/system/update/policy",
        Some(
            serde_json::to_value(OtaAutoPolicy {
                enabled: true,
                check_interval_secs: 60, // should clamp to >= 300
                auto_stage: true,
                auto_apply_when_idle: false,
                channel: OtaChannel::Beta,
                manifest_url: Some("https://releases.example.invalid/manifest.json".to_owned()),
                require_ed25519_signature: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(pol_st, StatusCode::OK);
    let saved_policy = pol_env.data.unwrap();
    assert!(saved_policy.enabled);
    assert_eq!(saved_policy.check_interval_secs, 300);
    assert_eq!(saved_policy.channel, OtaChannel::Beta);

    // 5) Create an active Hand, stage v9.9.9, and apply OTA -> writes hot_upgrade_checkpoint.json.
    let (hand_st, _) = call_json::<HandSummary>(
        &router1,
        Method::POST,
        "/v1/hands",
        Some(
            serde_json::to_value(CreateHandRequest {
                name: "survivor-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some("http://127.0.0.1/live-session".to_owned()),
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(hand_st, StatusCode::CREATED);

    let (stage_st, stage_env) = call_json::<OtaStageResponse>(
        &router1,
        Method::POST,
        "/v1/system/update/stage",
        Some(
            serde_json::to_value(OtaStageRequest {
                version: Some("9.9.9".to_owned()),
                artifact_url: Some(artifact_url),
                sha256: Some(new_sha),
                signature_b64: Some(new_sig_b64),
                manifest_url: None,
                public_key_b64: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(stage_st, StatusCode::OK);
    assert!(stage_env.data.unwrap().signature_verified);

    let (apply_st, apply_env) = call_json::<OtaApplyResponse>(
        &router1,
        Method::POST,
        "/v1/system/update/apply",
        Some(serde_json::to_value(OtaApplyRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(apply_st, StatusCode::OK);
    assert!(apply_env.data.unwrap().applied);
    assert!(ota_dir.join("hot_upgrade_checkpoint.json").is_file());

    // Delete user script cleanup check works too on instance 1.
    let (del_st, del_env) = call_json::<DeleteScriptResponse>(
        &router1,
        Method::DELETE,
        "/v1/scripts/custom-restock-check",
        None,
    )
    .await;
    assert_eq!(del_st, StatusCode::OK);
    assert!(del_env.data.unwrap().deleted);

    // 6) Simulate fresh daemon startup after binary swap: fresh LocalDaemonBackend + OtaManager on same ota_dir.
    let backend2: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "mem://wave-f-ota-2",
    ));
    let scheduler2 = Arc::new(ScheduleManager::with_state_path(
        Arc::clone(&backend2),
        base_dir.join("schedules_state.json"),
    ));
    let ota2 = Arc::new(
        OtaManager::new(
            Arc::clone(&backend2),
            Arc::clone(&scheduler2),
            ota_dir.clone(),
        )
        .with_target_binary(target_bin)
        .with_trusted_public_key_b64(&pubkey_b64),
    );
    let state2 = AppState::new(Arc::clone(&backend2))
        .with_scheduler(Arc::clone(&scheduler2))
        .with_ota_manager(Arc::clone(&ota2));
    let router2 = build_router(state2);

    // Persisted auto-OTA policy survived daemon restart!
    let (reloaded_policy_status, reloaded_policy_env) =
        call_json::<OtaAutoPolicy>(&router2, Method::GET, "/v1/system/update/policy", None).await;
    assert_eq!(reloaded_policy_status, StatusCode::OK);
    assert_eq!(reloaded_policy_env.data.unwrap(), saved_policy);

    // Startup hot-upgrade checkpoint recovery restores the active Hand and removes checkpoint idempotently.
    let report = ota2
        .recover_from_hot_upgrade_checkpoint()
        .await
        .unwrap()
        .expect("expected recovery report");
    assert!(report.recovered);
    assert_eq!(report.to_version, "9.9.9");
    assert_eq!(report.hands_restored, 1);
    assert_eq!(report.hands_failed, 0);
    assert!(
        !ota_dir.join("hot_upgrade_checkpoint.json").exists(),
        "checkpoint must be removed after recovery for strict idempotency"
    );
    assert!(
        ota2.recover_from_hot_upgrade_checkpoint()
            .await
            .unwrap()
            .is_none(),
        "second recovery call must be a no-op"
    );

    // Restored Hand is live in fresh backend with preserved name, url, enclave, engine_mode.
    let (_, restored_hands_env) =
        call_json::<Vec<HandSummary>>(&router2, Method::GET, "/v1/hands", None).await;
    let restored_hands = restored_hands_env.data.unwrap();
    assert_eq!(restored_hands.len(), 1);
    assert_eq!(restored_hands[0].name, "survivor-hand");
    assert_eq!(
        restored_hands[0].url.as_deref(),
        Some("http://127.0.0.1/live-session")
    );
    assert_eq!(restored_hands[0].engine_mode, EngineMode::Eco);

    // GET /v1/system/update/status exposes last_recovery.hands_restored == 1.
    let (st2, status2_env) =
        call_json::<OtaStatusResponse>(&router2, Method::GET, "/v1/system/update/status", None)
            .await;
    assert_eq!(st2, StatusCode::OK);
    let last_rec = status2_env
        .data
        .unwrap()
        .last_recovery
        .expect("last_recovery populated on OtaStatusResponse");
    assert!(last_rec.recovered);
    assert_eq!(last_rec.hands_restored, 1);

    // Audit trail contains system.ota.recover.
    let (_, audit_env) =
        call_json::<Vec<AuditRecord>>(&router2, Method::GET, "/v1/audit", None).await;
    assert!(
        audit_env
            .data
            .unwrap()
            .iter()
            .any(|rec| rec.action == "system.ota.recover")
    );

    // Verify auto-OTA tick enforces `require_ed25519_signature` fail-closed on unsigned manifest.
    let unsigned_manifest_path = base_dir.join("unsigned_manifest.json");
    fs::write(
        &unsigned_manifest_path,
        serde_json::to_vec(&serde_json::json!({
            "version": "10.0.0",
            "artifact_url": format!("file://{}", artifact_path.display()),
            "sha256": sha256_hex(new_binary_bytes),
        }))
        .unwrap(),
    )
    .unwrap();
    let _ = ota2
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
    let tick_err = ota2
        .run_auto_update_tick()
        .await
        .expect_err("unsigned manifest must fail closed when require_ed25519_signature=true");
    assert!(
        tick_err.to_string().to_lowercase().contains("signature"),
        "expected signature rejection, got {tick_err}"
    );

    // Verify background auto-OTA loop starts & exits cleanly on CancellationToken shutdown.
    let shutdown = CancellationToken::new();
    let loop_handle = ota2.start_auto_update_loop(shutdown.clone());
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), loop_handle)
        .await
        .expect("auto-OTA loop exited cleanly on shutdown")
        .unwrap();
}
