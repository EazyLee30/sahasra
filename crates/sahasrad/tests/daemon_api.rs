//! End-to-end integration tests for `sahasrad`:
//! 1. Full `/v1` REST API via `tower::ServiceExt::oneshot`
//! 2. Real Unix Domain Socket (`0600`) HTTP server lifecycle (`#[cfg(unix)]`)
//! 3. Live RFC 6455 WebSocket `/v1/events` stream over loopback TCP

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use chrono::Utc;
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, AuditRecord, CommercialFeature,
    ConsoleLogResponse, CreateHandRequest, DaemonEvent, Edition, EnclaveConfig, EngineMode,
    EntitlementGate, ErrorCode, GlobalConfig, HandId, HandState, HandSummary, HealthResponse,
    InteractionMode, LicenseClaims, LicenseStatusResponse, NetworkEntry, NetworkLogResponse,
    OverflowMode, PdfExportRequest, PdfExportResponse, RbacRole, ScreenshotRequest,
    ScreenshotResponse, SnapshotMode, SnapshotRequest, SnapshotResponse, SwarmRunRequest,
    SwarmRunStatus, SwarmTaskSpec, SwarmTaskState, TakeoverRequest,
};
use sahasrad::{
    AppState, ControlPlaneBackend, HibernateRequest, HibernateResponse, LocalDaemonBackend,
    MintTokenRequest, NavigateAction, NavigateRequest, NavigateResponse, ResumeRequest,
    ResumeResponse, TakeoverResponse, build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const IO_TIMEOUT: Duration = Duration::from_secs(5);

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}

fn default_test_router() -> Router {
    let state = AppState::local_default(GlobalConfig::default(), "/tmp/sahasrad-test.sock");
    build_router(state)
}

async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Req>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(value) = payload {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(value)?)
    } else {
        Body::empty()
    };

    let request = builder.body(body)?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

async fn send_raw<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    raw_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(text) = raw_body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(text.to_owned())
    } else {
        Body::empty()
    };

    let request = builder.body(body)?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

fn unwrap_ok_data<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<T> {
    if !envelope.ok {
        return Err(fail(format!(
            "{context}: expected ok=true, got error={:?}",
            envelope.error
        )));
    }
    if envelope.error.is_some() {
        return Err(fail(format!("{context}: expected error=None when ok=true")));
    }
    envelope
        .data
        .ok_or_else(|| fail(format!("{context}: expected data=Some(_)")))
}

fn unwrap_err_code<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<(ErrorCode, bool)> {
    if envelope.ok {
        return Err(fail(format!("{context}: expected ok=false")));
    }
    if envelope.data.is_some() {
        return Err(fail(format!("{context}: expected data=None when ok=false")));
    }
    let body = envelope
        .error
        .ok_or_else(|| fail(format!("{context}: expected error=Some(_)")))?;
    Ok((body.code, body.retryable))
}

async fn create_hand(
    router: &Router,
    name: &str,
    enclave: &str,
    url: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<HandSummary>)> {
    let req = CreateHandRequest {
        name: name.to_owned(),
        enclave: enclave.to_owned(),
        url: url.map(ToOwned::to_owned),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    send_json(router, Method::POST, "/v1/hands", Some(&req)).await
}

async fn snapshot_hand(
    router: &Router,
    hand_id: &str,
    req: &SnapshotRequest,
) -> TestResult<SnapshotResponse> {
    let uri = format!("/v1/hands/{hand_id}/snapshot");
    let (status, env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
        send_json(router, Method::POST, &uri, Some(req)).await?;
    assert_eq!(status, StatusCode::OK);
    unwrap_ok_data(env, &uri)
}

async fn navigate_hand(
    router: &Router,
    hand_id: &str,
    action: NavigateAction,
    url: Option<&str>,
) -> TestResult<NavigateResponse> {
    let uri = format!("/v1/hands/{hand_id}/navigate");
    let req = NavigateRequest {
        url: url.map(ToOwned::to_owned),
        action,
    };
    let (status, env): (StatusCode, ApiEnvelope<NavigateResponse>) =
        send_json(router, Method::POST, &uri, Some(&req)).await?;
    assert_eq!(status, StatusCode::OK);
    unwrap_ok_data(env, &uri)
}

// ============================================================================
// Area 1 — Full /v1 REST API via tower::ServiceExt::oneshot
// ============================================================================

#[tokio::test]
async fn rest_health_and_license_community_and_pro() -> TestResult {
    let router = default_test_router();

    let (status, health_env): (StatusCode, ApiEnvelope<HealthResponse>) =
        send_raw(&router, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    let health = unwrap_ok_data(health_env, "GET /v1/health")?;
    assert_eq!(health.status, "ok");
    assert_eq!(health.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(health.edition, Edition::Community);
    assert_eq!(health.active_hands, 0);
    assert_eq!(health.socket_path, "/tmp/sahasrad-test.sock");

    let (status, lic_env): (StatusCode, ApiEnvelope<LicenseStatusResponse>) =
        send_raw(&router, Method::GET, "/v1/license", None).await?;
    assert_eq!(status, StatusCode::OK);
    let lic = unwrap_ok_data(lic_env, "GET /v1/license community")?;
    assert_eq!(lic.edition, Edition::Community);
    assert!(lic.valid);
    assert!(lic.license_id.is_none());
    assert!(
        lic.enabled_features
            .contains(&CommercialFeature::CoreRuntime)
    );
    assert!(
        lic.enabled_features
            .contains(&CommercialFeature::LocalEnclaveAndSwarm)
    );
    assert!(
        !lic.enabled_features
            .contains(&CommercialFeature::DeskAdvancedSwarmGrid)
    );

    // Verified Pro EntitlementGate
    let pro_claims = LicenseClaims {
        license_id: "lic_pro_verify_01".to_owned(),
        edition: Edition::Pro,
        holder: "verifier@sahasra.dev".to_owned(),
        seats: 1,
        issued_at: Utc::now(),
        expires_at: None,
        allowed_features: Vec::new(),
        major_version_cap: Some(1),
    };
    let pro_backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/sahasrad-pro.sock")
        .with_entitlement_gate(EntitlementGate::from_verified_claims(pro_claims))
        .with_license_path(Some("/tmp/sahasra-pro.lic".to_owned()));
    let pro_router = build_router(AppState::from_local(pro_backend));

    let (status, pro_lic_env): (StatusCode, ApiEnvelope<LicenseStatusResponse>) =
        send_raw(&pro_router, Method::GET, "/v1/license", None).await?;
    assert_eq!(status, StatusCode::OK);
    let pro_lic = unwrap_ok_data(pro_lic_env, "GET /v1/license pro")?;
    assert_eq!(pro_lic.edition, Edition::Pro);
    assert!(pro_lic.valid);
    assert_eq!(pro_lic.license_id.as_deref(), Some("lic_pro_verify_01"));
    assert_eq!(pro_lic.holder.as_deref(), Some("verifier@sahasra.dev"));
    assert_eq!(
        pro_lic.license_path.as_deref(),
        Some("/tmp/sahasra-pro.lic")
    );
    assert!(
        pro_lic
            .enabled_features
            .contains(&CommercialFeature::DeskAdvancedSwarmGrid)
    );
    assert!(
        pro_lic
            .enabled_features
            .contains(&CommercialFeature::NetworkAuditReplay)
    );
    assert!(
        !pro_lic
            .enabled_features
            .contains(&CommercialFeature::RbacIsolation)
    );

    let (status, pro_health_env): (StatusCode, ApiEnvelope<HealthResponse>) =
        send_raw(&pro_router, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    let pro_health = unwrap_ok_data(pro_health_env, "GET /v1/health pro")?;
    assert_eq!(pro_health.edition, Edition::Pro);
    Ok(())
}

#[tokio::test]
async fn rest_hand_crud_and_query_filters() -> TestResult {
    let router = default_test_router();

    let (status, env1) =
        create_hand(&router, "alpha", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let h1 = unwrap_ok_data(env1, "create h1")?;
    assert_eq!(h1.hand_id, HandId::new("h1"));
    assert_eq!(h1.name, "alpha");
    assert_eq!(h1.enclave, "default");
    assert_eq!(h1.state, HandState::Running);
    assert_eq!(h1.url.as_deref(), Some("https://example.com"));
    assert!(h1.pid.is_some());

    let (status, env2) = create_hand(&router, "beta", "qa", Some("https://qa.example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let h2 = unwrap_ok_data(env2, "create h2")?;
    assert_eq!(h2.hand_id, HandId::new("h2"));

    let (status, list_env): (StatusCode, ApiEnvelope<Vec<HandSummary>>) =
        send_raw(&router, Method::GET, "/v1/hands", None).await?;
    assert_eq!(status, StatusCode::OK);
    let all = unwrap_ok_data(list_env, "GET /v1/hands")?;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].hand_id, HandId::new("h1"));
    assert_eq!(all[1].hand_id, HandId::new("h2"));

    let (status, qa_env): (StatusCode, ApiEnvelope<Vec<HandSummary>>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands?enclave=qa&state=running",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let qa = unwrap_ok_data(qa_env, "GET /v1/hands?enclave=qa")?;
    assert_eq!(qa.len(), 1);
    assert_eq!(qa[0].hand_id, HandId::new("h2"));

    let (status, get_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let fetched = unwrap_ok_data(get_env, "GET /v1/hands/h1")?;
    assert_eq!(fetched.hand_id, HandId::new("h1"));
    assert_eq!(fetched.name, "alpha");

    let (status, del_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_raw(&router, Method::DELETE, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let closed = unwrap_ok_data(del_env, "DELETE /v1/hands/h1")?;
    assert_eq!(closed.hand_id, HandId::new("h1"));
    assert_eq!(closed.state, HandState::Closed);
    assert_eq!(closed.rss_mb, 0);
    assert_eq!(closed.pid, None);

    let (status, missing_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = unwrap_err_code(missing_env, "GET deleted hand")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    Ok(())
}

#[tokio::test]
async fn rest_budget_limits_and_cloud_overflow_entitlement() -> TestResult {
    // 1. max_concurrent_hands under LocalOnly -> 429 RAM_BUDGET_EXCEEDED
    let limited_hands_cfg = GlobalConfig {
        max_concurrent_hands: 1,
        max_ram_mb: 2048,
        overflow_mode: OverflowMode::LocalOnly,
        ..GlobalConfig::default()
    };
    let limited_router = build_router(AppState::local_default(
        limited_hands_cfg,
        "/tmp/limit-hands.sock",
    ));

    let (status, first) = create_hand(&limited_router, "first", "default", None).await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(first, "first hand within max_concurrent_hands")?;

    let (status, second) = create_hand(&limited_router, "second", "default", None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let (code, retryable) = unwrap_err_code(second, "second hand exceeds max_concurrent_hands")?;
    assert_eq!(code, ErrorCode::RamBudgetExceeded);
    assert!(retryable);

    // 2. Tight max_ram_mb under LocalOnly -> 429 RAM_BUDGET_EXCEEDED
    let tight_ram_cfg = GlobalConfig {
        max_concurrent_hands: 16,
        max_ram_mb: 256,
        overflow_mode: OverflowMode::LocalOnly,
        ..GlobalConfig::default()
    };
    let ram_router = build_router(AppState::local_default(
        tight_ram_cfg,
        "/tmp/limit-ram.sock",
    ));

    let mut hit_ram_limit = false;
    for idx in 0..16 {
        let name = format!("ram-hand-{idx}");
        let (resp_status, resp_env) = create_hand(&ram_router, &name, "default", None).await?;
        if resp_status == StatusCode::TOO_MANY_REQUESTS {
            let (err_code, is_retryable) = unwrap_err_code(resp_env, "RAM limit exceeded")?;
            assert_eq!(err_code, ErrorCode::RamBudgetExceeded);
            assert!(is_retryable);
            hit_ram_limit = true;
            break;
        }
        assert_eq!(resp_status, StatusCode::CREATED);
    }
    assert!(
        hit_ram_limit,
        "expected tight max_ram_mb=256 to trigger 429 RAM_BUDGET_EXCEEDED"
    );

    // 3. CloudOnPressure in Community edition -> 402 LICENSE_REQUIRED
    let cloud_cfg = GlobalConfig {
        max_concurrent_hands: 1,
        max_ram_mb: 2048,
        overflow_mode: OverflowMode::CloudOnPressure,
        ..GlobalConfig::default()
    };
    let cloud_router = build_router(AppState::local_default(
        cloud_cfg,
        "/tmp/cloud-pressure.sock",
    ));

    let (status, c1) = create_hand(&cloud_router, "local-slot", "default", None).await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(c1, "first slot under CloudOnPressure")?;

    let (status, c2) = create_hand(&cloud_router, "burst-slot", "default", None).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    let (code, _) = unwrap_err_code(c2, "burst under CloudOnPressure in Community")?;
    assert_eq!(code, ErrorCode::LicenseRequired);

    Ok(())
}

#[tokio::test]
async fn rest_navigate_history_and_snapshot_diff() -> TestResult {
    let router = default_test_router();

    let (status, created_env) =
        create_hand(&router, "nav", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let created = unwrap_ok_data(created_env, "create hand for navigate")?;

    // Empty body on snapshot defaults to SnapshotMode::Full with @h1:e1 handles
    let (status, default_env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/snapshot", None).await?;
    assert_eq!(status, StatusCode::OK);
    let full = unwrap_ok_data(default_env, "default snapshot")?;
    assert_eq!(full.mode, SnapshotMode::Full);
    assert!(full.nodes.iter().any(|n| n.handle == "@h1:e1"));

    // Navigate Goto updates URL, title, and bumps snapshot_rev
    let goto = navigate_hand(
        &router,
        "h1",
        NavigateAction::Goto,
        Some("https://docs.sahasra.dev/quickstart"),
    )
    .await?;
    assert_eq!(goto.hand_id, HandId::new("h1"));
    assert_eq!(goto.url, "https://docs.sahasra.dev/quickstart");
    assert!(!goto.title.is_empty());
    assert!(goto.snapshot_rev > created.snapshot_rev);

    // Diff snapshot after navigate returns changed == true with delta lines
    let nav_diff = snapshot_hand(
        &router,
        "h1",
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    )
    .await?;
    assert!(nav_diff.changed);
    assert_eq!(nav_diff.url, "https://docs.sahasra.dev/quickstart");
    assert!(
        nav_diff.text.contains('+') || nav_diff.text.contains('~') || nav_diff.text.contains('-'),
        "expected delta markers in diff text, got: {}",
        nav_diff.text
    );

    // Back -> Forward -> Reload
    let back = navigate_hand(&router, "h1", NavigateAction::Back, None).await?;
    assert_eq!(back.url, "https://example.com");
    let fwd = navigate_hand(&router, "h1", NavigateAction::Forward, None).await?;
    assert_eq!(fwd.url, "https://docs.sahasra.dev/quickstart");
    let reloaded = navigate_hand(&router, "h1", NavigateAction::Reload, None).await?;
    assert_eq!(reloaded.url, "https://docs.sahasra.dev/quickstart");
    assert!(reloaded.snapshot_rev > fwd.snapshot_rev);

    Ok(())
}

#[tokio::test]
async fn rest_snapshot_full_diff_and_act() -> TestResult {
    let router = default_test_router();

    let (status, created_env) =
        create_hand(&router, "actor", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for act")?;

    let full_snap = snapshot_hand(
        &router,
        "h1",
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    )
    .await?;
    assert_eq!(full_snap.mode, SnapshotMode::Full);
    assert!(full_snap.changed);
    assert!(full_snap.nodes.iter().any(|n| n.handle == "@h1:e1"));
    assert!(full_snap.text.contains("@h1:e1"));

    // Immediate diff snapshot returns changed == false
    let diff_req = SnapshotRequest {
        mode: SnapshotMode::Diff,
        since_rev: None,
        max_nodes: None,
        include_text: false,
        selector: None,
        include_iframes: false,
    };
    let same_diff = snapshot_hand(&router, "h1", &diff_req).await?;
    assert_eq!(same_diff.mode, SnapshotMode::Diff);
    assert!(!same_diff.changed);

    // Select valid handles from snapshot for Type and Click
    let type_handle = full_snap
        .nodes
        .iter()
        .find(|n| {
            let role = n.role.to_ascii_lowercase();
            role.contains("text") || role.contains("input") || role.contains("search")
        })
        .or_else(|| full_snap.nodes.first())
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("full snapshot returned zero nodes"))?;
    let click_handle = full_snap
        .nodes
        .iter()
        .find(|n| {
            let role = n.role.to_ascii_lowercase();
            role.contains("button") || role.contains("link")
        })
        .or_else(|| full_snap.nodes.last())
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("full snapshot returned zero nodes"))?;

    let act_req = ActRequest {
        actions: vec![
            ActKind::Type {
                handle: type_handle,
                text: "sahasra".to_owned(),
                submit: false,
            },
            ActKind::Click {
                handle: click_handle,
            },
            ActKind::Key {
                key: "Enter".to_owned(),
            },
            ActKind::WaitMs { ms: 1 },
            ActKind::Eval {
                expression: "document.title".to_owned(),
            },
        ],
    };
    let (status, act_env): (StatusCode, ApiEnvelope<ActResponse>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&act_req)).await?;
    assert_eq!(status, StatusCode::OK);
    let act_resp = unwrap_ok_data(act_env, "POST /v1/hands/h1/act")?;
    assert_eq!(act_resp.hand_id, HandId::new("h1"));
    assert_eq!(act_resp.applied, 5);
    assert!(act_resp.snapshot_rev > full_snap.rev);

    // Diff snapshot after act reports changed == true with delta lines
    let act_diff = snapshot_hand(&router, "h1", &diff_req).await?;
    assert_eq!(act_diff.mode, SnapshotMode::Diff);
    assert!(act_diff.changed);
    assert!(act_diff.rev >= act_resp.snapshot_rev);
    assert!(!act_diff.text.trim().is_empty());

    // max_nodes limits returned nodes
    let capped = snapshot_hand(
        &router,
        "h1",
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: Some(1),
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    )
    .await?;
    assert!(capped.nodes.len() <= 1);

    Ok(())
}

async fn assert_paused_mutations_rejected(
    router: &Router,
    takeover_req: &TakeoverRequest,
    act_req: &ActRequest,
) -> TestResult {
    let (status, dup): (StatusCode, ApiEnvelope<serde_json::Value>) = send_json(
        router,
        Method::POST,
        "/v1/hands/h1/takeover",
        Some(takeover_req),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        unwrap_err_code(dup, "duplicate takeover")?.0,
        ErrorCode::InvalidStateTransition
    );

    let (status, blocked_act): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(router, Method::POST, "/v1/hands/h1/act", Some(act_req)).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        unwrap_err_code(blocked_act, "act while paused")?.0,
        ErrorCode::InvalidStateTransition
    );

    let nav_req = NavigateRequest {
        url: Some("https://app.example.com/dashboard".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, blocked_nav): (StatusCode, ApiEnvelope<serde_json::Value>) = send_json(
        router,
        Method::POST,
        "/v1/hands/h1/navigate",
        Some(&nav_req),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        unwrap_err_code(blocked_nav, "navigate while paused")?.0,
        ErrorCode::InvalidStateTransition
    );
    Ok(())
}

#[tokio::test]
async fn rest_zero_restart_takeover_and_resume_lifecycle() -> TestResult {
    let router = default_test_router();

    let (status, created_env) = create_hand(
        &router,
        "auth-flow",
        "default",
        Some("https://app.example.com/2fa"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let hand = unwrap_ok_data(created_env, "create hand for takeover")?;

    // 1. Zero-restart takeover -> 200 OK, preserves PID and freezes agent queue
    let takeover_req = TakeoverRequest {
        reason: Some("MFA challenge".to_owned()),
    };
    let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/takeover",
        Some(&takeover_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let takeover = unwrap_ok_data(takeover_env, "takeover")?;
    assert_eq!(takeover.hand_id, HandId::new("h1"));
    assert_eq!(takeover.state, HandState::Paused);
    assert_eq!(takeover.interaction_mode, InteractionMode::Takeover);
    assert!(takeover.agent_queue_frozen);
    assert!(takeover.zero_restart);
    assert!(!takeover.takeover_token.is_empty());

    let (status, paused_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let paused = unwrap_ok_data(paused_env, "GET paused hand")?;
    assert_eq!(paused.pid, hand.pid);

    // 2. Duplicate takeover, act, and navigate all return 409 Conflict while paused
    let act_req = ActRequest {
        actions: vec![ActKind::Key {
            key: "Tab".to_owned(),
        }],
    };
    assert_paused_mutations_rejected(&router, &takeover_req, &act_req).await?;

    // 3. Resume refreshes snapshot_rev, records human_note, unfreezes queue
    let resume_req = ResumeRequest {
        human_note: Some("MFA solved".to_owned()),
        snapshot: true,
    };
    let (status, resume_env): (StatusCode, ApiEnvelope<ResumeResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/resume",
        Some(&resume_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let resumed = unwrap_ok_data(resume_env, "resume")?;
    assert_eq!(resumed.previous_state, HandState::Paused);
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.human_note.as_deref(), Some("MFA solved"));
    assert!(!resumed.agent_queue_frozen);
    assert!(resumed.snapshot_rev > hand.snapshot_rev);

    // 4. act succeeds after resume; second resume returns 409 Conflict
    let (status, post_act_env): (StatusCode, ApiEnvelope<ActResponse>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&act_req)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unwrap_ok_data(post_act_env, "act after resume")?.applied, 1);

    let (status, dup_resume): (StatusCode, ApiEnvelope<serde_json::Value>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/resume",
        Some(&resume_req),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        unwrap_err_code(dup_resume, "duplicate resume")?.0,
        ErrorCode::InvalidStateTransition
    );

    Ok(())
}

#[tokio::test]
async fn rest_swarm_runs_lifecycle() -> TestResult {
    let router = default_test_router();

    let swarm_req = SwarmRunRequest {
        concurrency: 2,
        enclave: "default".to_owned(),
        tasks: vec![
            SwarmTaskSpec {
                id: "t1".to_owned(),
                name: Some("fetch-1".to_owned()),
                enclave: None,
                url: "https://example.com/1".to_owned(),
                actions: vec![ActKind::WaitMs { ms: 1 }],
                timeout_secs: Some(10),
            },
            SwarmTaskSpec {
                id: "t2".to_owned(),
                name: Some("fetch-2".to_owned()),
                enclave: None,
                url: "https://example.com/2".to_owned(),
                actions: vec![ActKind::Key {
                    key: "Enter".to_owned(),
                }],
                timeout_secs: Some(10),
            },
            SwarmTaskSpec {
                id: "t3".to_owned(),
                name: None,
                enclave: None,
                url: "https://example.com/3".to_owned(),
                actions: Vec::new(),
                timeout_secs: None,
            },
        ],
    };

    let (status, run_env): (StatusCode, ApiEnvelope<SwarmRunStatus>) =
        send_json(&router, Method::POST, "/v1/swarm/runs", Some(&swarm_req)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let run = unwrap_ok_data(run_env, "POST /v1/swarm/runs")?;
    assert!(!run.swarm_id.is_empty());
    assert_eq!(run.total, 3);
    assert_eq!(run.completed, 3);
    assert_eq!(run.failed, 0);
    assert_eq!(run.running, 0);
    assert_eq!(run.results.len(), 3);
    assert!(
        run.results
            .iter()
            .all(|task| task.state == SwarmTaskState::Succeeded)
    );

    let (status, list_env): (StatusCode, ApiEnvelope<Vec<SwarmRunStatus>>) =
        send_raw(&router, Method::GET, "/v1/swarm/runs", None).await?;
    assert_eq!(status, StatusCode::OK);
    let runs = unwrap_ok_data(list_env, "GET /v1/swarm/runs")?;
    assert!(runs.iter().any(|item| item.swarm_id == run.swarm_id));

    let get_uri = format!("/v1/swarm/runs/{}", run.swarm_id);
    let (status, single_env): (StatusCode, ApiEnvelope<SwarmRunStatus>) =
        send_raw(&router, Method::GET, &get_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    let single = unwrap_ok_data(single_env, "GET /v1/swarm/runs/{id}")?;
    assert_eq!(single.swarm_id, run.swarm_id);

    let (status, unknown_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::GET, "/v1/swarm/runs/sw_unknown", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = unwrap_err_code(unknown_env, "unknown swarm id")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    Ok(())
}

#[tokio::test]
async fn rest_audit_records_and_filters() -> TestResult {
    let router = default_test_router();

    let (status, _) =
        create_hand(&router, "audited", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);

    let _ = navigate_hand(
        &router,
        "h1",
        NavigateAction::Goto,
        Some("https://example.com/next"),
    )
    .await?;

    let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_raw(&router, Method::GET, "/v1/audit", None).await?;
    assert_eq!(status, StatusCode::OK);
    let records = unwrap_ok_data(audit_env, "GET /v1/audit")?;
    assert!(records.len() >= 2);
    assert!(records.iter().all(|rec| rec.actor == "local-user"));

    let (status, filtered_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_raw(&router, Method::GET, "/v1/audit?hand_id=h1&limit=1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let filtered = unwrap_ok_data(filtered_env, "GET /v1/audit?hand_id=h1&limit=1")?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].hand_id, Some(HandId::new("h1")));
    assert_eq!(filtered[0].actor, "local-user");

    Ok(())
}

#[tokio::test]
async fn rest_error_envelopes() -> TestResult {
    let router = default_test_router();

    // 400 INVALID_CONFIG on malformed JSON
    let (status, bad_json): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::POST, "/v1/hands", Some("{not valid json")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (code, _) = unwrap_err_code(bad_json, "invalid JSON")?;
    assert_eq!(code, ErrorCode::InvalidConfig);

    // 400 INVALID_CONFIG on empty name
    let (status, empty_name) = create_hand(&router, "   ", "default", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (code, _) = unwrap_err_code(empty_name, "empty hand name")?;
    assert_eq!(code, ErrorCode::InvalidConfig);

    // 404 HAND_NOT_FOUND on missing hand and unknown route
    let (status, missing_hand): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::GET, "/v1/hands/h999", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = unwrap_err_code(missing_hand, "missing hand")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    let (status, unknown_route): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::GET, "/v1/nonexistent", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = unwrap_err_code(unknown_route, "unknown route")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    // 409 INVALID_STATE_TRANSITION on resume of a running hand
    let (status, _) = create_hand(&router, "running", "default", None).await?;
    assert_eq!(status, StatusCode::CREATED);

    let (status, bad_resume): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/resume", Some("{}")).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (code, _) = unwrap_err_code(bad_resume, "resume running hand")?;
    assert_eq!(code, ErrorCode::InvalidStateTransition);

    // 502 PROTOCOL_ERROR on stale/missing handle in act
    let stale_act = ActRequest {
        actions: vec![ActKind::Click {
            handle: "@h1:e9999".to_owned(),
        }],
    };
    let (status, stale_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&stale_act)).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let (code, retryable) = unwrap_err_code(stale_env, "stale handle click")?;
    assert_eq!(code, ErrorCode::ProtocolError);
    assert!(retryable);

    Ok(())
}

// ============================================================================
// Area 2 — Real Unix Domain Socket server test (#[cfg(unix)])
// ============================================================================

#[cfg(unix)]
async fn send_http_over_unix<Resp: DeserializeOwned>(
    socket_path: &std::path::Path,
    method: Method,
    uri: &str,
    json_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let stream = tokio::net::UnixStream::connect(socket_path).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    let body = if let Some(text) = json_body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Full::new(Bytes::from(text.to_owned()))
    } else {
        Full::new(Bytes::new())
    };

    let req = builder.body(body)?;
    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();

    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

#[cfg(unix)]
#[tokio::test]
async fn unix_domain_socket_server_lifecycle_and_permissions() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;

    let temp_dir = tempfile::tempdir()?;
    let socket_path = temp_dir.path().join("sahasrad.sock");

    // 1. Refuse to overwrite a regular file
    let regular_file = temp_dir.path().join("not-a-socket.txt");
    std::fs::write(&regular_file, b"keep-me")?;
    let non_sock_err = sahasrad::uds::bind_unix_listener(&regular_file)
        .err()
        .ok_or_else(|| fail("expected bind_unix_listener to reject regular file"))?;
    assert_eq!(non_sock_err.code(), ErrorCode::InvalidConfig);
    assert!(regular_file.exists());

    // 2. Create a stale socket file on disk and verify bind_unix_listener cleans it up
    let stale_listener = std::os::unix::net::UnixListener::bind(&socket_path)?;
    drop(stale_listener);
    assert!(socket_path.exists());

    let listener = sahasrad::uds::bind_unix_listener(&socket_path)?;

    // Verify strict 0o600 permissions on the bound socket
    let mode = std::fs::metadata(&socket_path)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let socket_display = socket_path.display().to_string();
    let app_state = AppState::local_default(GlobalConfig::default(), socket_display.clone());
    let router = build_router(app_state);
    let shutdown = CancellationToken::new();

    let server_socket = socket_path.clone();
    let server_shutdown = shutdown.clone();
    let server_task = tokio::spawn(async move {
        sahasrad::uds::serve_unix_listener(listener, server_socket, router, server_shutdown).await
    });

    // 3. Send real HTTP GET /v1/health over UDS
    let (status, health_env): (StatusCode, ApiEnvelope<HealthResponse>) =
        send_http_over_unix(&socket_path, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    let health = unwrap_ok_data(health_env, "UDS GET /v1/health")?;
    assert_eq!(health.status, "ok");
    assert_eq!(health.edition, Edition::Community);
    assert_eq!(health.socket_path, socket_display);

    // 4. Send real HTTP POST /v1/hands over UDS
    let payload = serde_json::to_string(&CreateHandRequest {
        name: "uds-hand".to_owned(),
        enclave: "default".to_owned(),
        url: Some("https://uds.example.com".to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    })?;
    let (status, hand_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_http_over_unix(&socket_path, Method::POST, "/v1/hands", Some(&payload)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let hand = unwrap_ok_data(hand_env, "UDS POST /v1/hands")?;
    assert_eq!(hand.hand_id, HandId::new("h1"));
    assert_eq!(hand.name, "uds-hand");

    // 5. Graceful shutdown removes socket file cleanly
    shutdown.cancel();
    let server_res = timeout(IO_TIMEOUT, server_task).await??;
    server_res?;
    assert!(
        !socket_path.exists(),
        "expected socket file to be removed after graceful shutdown"
    );

    Ok(())
}

// ============================================================================
// Area 3 — Live WebSocket /v1/events stream test over TCP loopback
// ============================================================================

async fn send_http_over_tcp<Resp: DeserializeOwned>(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    json_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let stream = TcpStream::connect(addr).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, addr.to_string());
    let body = if let Some(text) = json_body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Full::new(Bytes::from(text.to_owned()))
    } else {
        Full::new(Bytes::new())
    };

    let req = builder.body(body)?;
    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();

    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

struct RawWsClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl RawWsClient {
    async fn connect(addr: SocketAddr, path: &str) -> TestResult<Self> {
        let mut stream = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
        let upgrade_req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        timeout(IO_TIMEOUT, stream.write_all(upgrade_req.as_bytes())).await??;
        timeout(IO_TIMEOUT, stream.flush()).await??;

        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let read_len = timeout(IO_TIMEOUT, stream.read(&mut chunk)).await??;
            if read_len == 0 {
                return Err(fail("EOF while reading WebSocket handshake response"));
            }
            buf.extend_from_slice(&chunk[..read_len]);
        };

        let header_text = std::str::from_utf8(&buf[..header_end])?;
        if !header_text.starts_with("HTTP/1.1 101") {
            return Err(fail(format!(
                "expected HTTP 101 Switching Protocols, got:\n{header_text}"
            )));
        }
        let has_accept = header_text.lines().any(|line| {
            line.to_ascii_lowercase()
                .starts_with("sec-websocket-accept:")
                && line.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        });
        if !has_accept {
            return Err(fail(format!(
                "missing or invalid Sec-WebSocket-Accept header:\n{header_text}"
            )));
        }

        let leftover = buf.split_off(header_end + 4);
        Ok(Self {
            stream,
            buf: leftover,
        })
    }

    async fn read_exact(&mut self, len: usize) -> TestResult<Vec<u8>> {
        let mut chunk = [0u8; 512];
        while self.buf.len() < len {
            let read_len = timeout(IO_TIMEOUT, self.stream.read(&mut chunk)).await??;
            if read_len == 0 {
                return Err(fail("unexpected EOF while reading WebSocket frame"));
            }
            self.buf.extend_from_slice(&chunk[..read_len]);
        }
        Ok(self.buf.drain(..len).collect())
    }

    async fn next_text_frame(&mut self) -> TestResult<String> {
        let mut message_bytes = Vec::new();
        loop {
            let header = self.read_exact(2).await?;
            let fin = (header[0] & 0x80) != 0;
            let opcode = header[0] & 0x0F;
            let masked = (header[1] & 0x80) != 0;
            let len_code = header[1] & 0x7F;

            let payload_len = match len_code {
                0..=125 => usize::from(len_code),
                126 => {
                    let ext = self.read_exact(2).await?;
                    usize::from(u16::from_be_bytes([ext[0], ext[1]]))
                }
                127 => {
                    let ext = self.read_exact(8).await?;
                    let raw = u64::from_be_bytes([
                        ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                    ]);
                    usize::try_from(raw)?
                }
                _ => return Err(fail("invalid WebSocket frame length code")),
            };

            let mask_key = if masked {
                let raw = self.read_exact(4).await?;
                Some([raw[0], raw[1], raw[2], raw[3]])
            } else {
                None
            };

            let mut payload = self.read_exact(payload_len).await?;
            if let Some(mask) = mask_key {
                for (idx, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[idx % 4];
                }
            }

            match opcode {
                0x1 | 0x0 => {
                    message_bytes.extend_from_slice(&payload);
                    if fin {
                        return Ok(String::from_utf8(message_bytes)?);
                    }
                }
                0x9 => self.send_masked_frame(0xA, &payload).await?,
                0xA => {}
                0x8 => return Err(fail("received WebSocket Close frame unexpectedly")),
                other => return Err(fail(format!("unsupported WebSocket opcode {other:#x}"))),
            }
        }
    }

    async fn send_masked_frame(&mut self, opcode: u8, payload: &[u8]) -> TestResult {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(6 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));
        let len_u8 = u8::try_from(payload.len())
            .map_err(|_| fail("control frame payload exceeds 125 bytes"))?;
        if len_u8 > 125 {
            return Err(fail("control frame payload exceeds 125 bytes"));
        }
        frame.push(0x80 | len_u8);
        frame.extend_from_slice(&mask);
        for (idx, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[idx % 4]);
        }
        timeout(IO_TIMEOUT, self.stream.write_all(&frame)).await??;
        timeout(IO_TIMEOUT, self.stream.flush()).await??;
        Ok(())
    }

    async fn close(mut self) {
        let _ = self.send_masked_frame(0x8, &[]).await;
        let _ = self.stream.shutdown().await;
    }
}

async fn assert_live_events_received(
    ws: &mut RawWsClient,
    expected_hand_id: &HandId,
    expected_reason: &str,
) -> TestResult {
    let mut saw_running_state = false;
    let mut saw_paused_state = false;
    let mut saw_takeover_requested = false;

    for _ in 0..16 {
        let frame_text = timeout(IO_TIMEOUT, ws.next_text_frame()).await??;
        let event: DaemonEvent = serde_json::from_str(&frame_text)?;
        match event {
            DaemonEvent::HandStateChanged { hand_id, to, .. } if &hand_id == expected_hand_id => {
                if to == HandState::Running {
                    saw_running_state = true;
                }
                if to == HandState::Paused {
                    saw_paused_state = true;
                }
            }
            DaemonEvent::TakeoverRequested {
                hand_id, reason, ..
            } if &hand_id == expected_hand_id => {
                assert_eq!(reason, expected_reason);
                saw_takeover_requested = true;
            }
            _ => {}
        }

        if saw_running_state && saw_paused_state && saw_takeover_requested {
            return Ok(());
        }
    }

    Err(fail(format!(
        "missing expected WebSocket events (running={saw_running_state}, paused={saw_paused_state}, takeover={saw_takeover_requested})"
    )))
}

#[tokio::test]
async fn websocket_events_stream_live_over_tcp_loopback() -> TestResult {
    // Reject non-loopback TCP bind safely
    let non_loopback = SocketAddr::from(([0, 0, 0, 0], 0));
    let reject_err = sahasrad::uds::bind_tcp_listener(non_loopback)
        .await
        .err()
        .ok_or_else(|| fail("expected bind_tcp_listener to reject 0.0.0.0"))?;
    assert_eq!(reject_err.code(), ErrorCode::InvalidConfig);

    // Bind loopback TCP on ephemeral port 0
    let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
    let (listener, local_addr) = sahasrad::uds::bind_tcp_listener(loopback).await?;

    let state = AppState::local_default(GlobalConfig::default(), format!("http://{local_addr}"));
    let router = build_router(state);
    let shutdown = CancellationToken::new();

    let server_shutdown = shutdown.clone();
    let server_task = tokio::spawn(async move {
        sahasrad::uds::serve_tcp_listener(listener, router, server_shutdown).await
    });

    // Connect WebSocket client to /v1/events before issuing mutations
    let mut ws = RawWsClient::connect(local_addr, "/v1/events").await?;

    let create_payload = serde_json::to_string(&CreateHandRequest {
        name: "ws-live".to_owned(),
        enclave: "default".to_owned(),
        url: Some("https://ws.example.com/2fa".to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    })?;
    let (status, hand_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_http_over_tcp(local_addr, Method::POST, "/v1/hands", Some(&create_payload)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let hand = unwrap_ok_data(hand_env, "TCP POST /v1/hands")?;

    let takeover_payload = serde_json::to_string(&TakeoverRequest {
        reason: Some("live MFA takeover".to_owned()),
    })?;
    let takeover_uri = format!("/v1/hands/{}/takeover", hand.hand_id);
    let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) = send_http_over_tcp(
        local_addr,
        Method::POST,
        &takeover_uri,
        Some(&takeover_payload),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(takeover_env, "TCP POST /v1/hands/{id}/takeover")?;

    assert_live_events_received(&mut ws, &hand.hand_id, "live MFA takeover").await?;

    ws.close().await;
    shutdown.cancel();
    let server_res = timeout(IO_TIMEOUT, server_task).await??;
    server_res?;

    Ok(())
}

#[tokio::test]
async fn create_hand_rejects_duplicate_active_name_and_allows_reuse_after_close() -> TestResult<()>
{
    let router = default_test_router();
    let req_body = CreateHandRequest {
        name: "unique-worker".to_owned(),
        enclave: "default".to_owned(),
        url: Some("https://example.com".to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };

    let (status, first_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_json(&router, Method::POST, "/v1/hands", Some(&req_body)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let first = unwrap_ok_data(first_env, "first POST /v1/hands")?;

    let (dup_status, dup_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(&router, Method::POST, "/v1/hands", Some(&req_body)).await?;
    assert_eq!(dup_status, StatusCode::BAD_REQUEST);
    let err = dup_env
        .error
        .ok_or_else(|| fail("expected error envelope on duplicate active hand name"))?;
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    assert!(
        err.message.contains("already in use"),
        "unexpected duplicate error: {}",
        err.message
    );

    let (del_status, del_env): (StatusCode, ApiEnvelope<HandSummary>) = send_json::<(), _>(
        &router,
        Method::DELETE,
        &format!("/v1/hands/{}", first.hand_id),
        None,
    )
    .await?;
    assert_eq!(del_status, StatusCode::OK);
    let _ = unwrap_ok_data(del_env, "DELETE /v1/hands/{id}")?;

    // Once closed, the name may be reused cleanly.
    let (reuse_status, reuse_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_json(&router, Method::POST, "/v1/hands", Some(&req_body)).await?;
    assert_eq!(reuse_status, StatusCode::CREATED);
    let reused = unwrap_ok_data(reuse_env, "reused POST /v1/hands")?;
    assert_ne!(reused.hand_id, first.hand_id);
    assert_eq!(reused.name, "unique-worker");
    Ok(())
}

async fn send_authed<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    json_body: Option<&str>,
    token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let body = if let Some(text) = json_body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(text.to_owned())
    } else {
        Body::empty()
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

async fn seed_devtools_fixture() -> TestResult<(Router, HandSummary)> {
    let backend = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-devtools.sock",
    ));
    let router = build_router(AppState::new(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>
    ));

    let (status, created_env) = create_hand(
        &router,
        "inspector",
        "default",
        Some("https://example.com/start"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let hand = unwrap_ok_data(created_env, "create inspector hand")?;

    let _ = navigate_hand(
        &router,
        "h1",
        NavigateAction::Goto,
        Some("https://api.example.com/v1/items"),
    )
    .await?;

    let eval_batch = ActRequest {
        actions: vec![
            ActKind::Eval {
                expression: "console.log('boot complete')".to_owned(),
            },
            ActKind::Eval {
                expression: "console.warn('deprecated flag')".to_owned(),
            },
            ActKind::Eval {
                expression: "console.error('unhandled failure')".to_owned(),
            },
        ],
    };
    let (status, act_env): (StatusCode, ApiEnvelope<ActResponse>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&eval_batch)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unwrap_ok_data(act_env, "eval console batch")?.applied, 3);

    backend
        .push_simulated_network_entry(
            &hand.hand_id,
            NetworkEntry {
                request_id: "req-500".to_owned(),
                method: "POST".to_owned(),
                url: "https://api.example.com/v1/checkout".to_owned(),
                status: Some(500),
                mime_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(42),
                failed: false,
                error_text: None,
                timestamp_ms: 1_700_000_000_001,
            },
        )
        .await?;
    backend
        .push_simulated_network_entry(
            &hand.hand_id,
            NetworkEntry {
                request_id: "req-err".to_owned(),
                method: "GET".to_owned(),
                url: "https://cdn.example.com/broken.js".to_owned(),
                status: None,
                mime_type: None,
                resource_type: Some("Script".to_owned()),
                duration_ms: Some(5),
                failed: true,
                error_text: Some("net::ERR_CONNECTION_REFUSED".to_owned()),
                timestamp_ms: 1_700_000_000_002,
            },
        )
        .await?;

    Ok((router, hand))
}

#[tokio::test]
async fn rest_console_logs_filters_and_clear() -> TestResult {
    let (router, _) = seed_devtools_fixture().await?;

    let (status, err_env): (StatusCode, ApiEnvelope<ConsoleLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/inspector/console?level=error",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let err_logs = unwrap_ok_data(err_env, "GET /console?level=error")?;
    assert_eq!(err_logs.hand_id, HandId::new("h1"));
    assert_eq!(err_logs.total_captured, 3);
    assert_eq!(err_logs.entries.len(), 1);
    assert_eq!(err_logs.entries[0].text, "unhandled failure");

    let (status, warn_env): (StatusCode, ApiEnvelope<ConsoleLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/h1/console?level=warn&limit=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let warn_logs = unwrap_ok_data(warn_env, "GET /console?level=warn")?;
    assert_eq!(warn_logs.entries.len(), 1);
    assert_eq!(warn_logs.entries[0].level, "warning");

    let (status, clear_env): (StatusCode, ApiEnvelope<ConsoleLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/h1/console?clear=true",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        unwrap_ok_data(clear_env, "GET /console?clear=true")?
            .entries
            .len(),
        3
    );

    let (status, after_clear_env): (StatusCode, ApiEnvelope<ConsoleLogResponse>) =
        send_raw(&router, Method::GET, "/v1/hands/h1/console", None).await?;
    assert_eq!(status, StatusCode::OK);
    let after_clear = unwrap_ok_data(after_clear_env, "GET /console after clear")?;
    assert!(after_clear.entries.is_empty());
    assert_eq!(after_clear.total_captured, 0);
    Ok(())
}

#[tokio::test]
async fn rest_network_logs_filters_takeover_and_hibernate_guards() -> TestResult {
    let (router, _) = seed_devtools_fixture().await?;

    let (status, api_env): (StatusCode, ApiEnvelope<NetworkLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/h1/network?url_contains=api.example.com&status_min=400",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let api_logs = unwrap_ok_data(api_env, "GET /network status_min=400")?;
    assert_eq!(api_logs.entries.len(), 1);
    assert_eq!(api_logs.entries[0].status, Some(500));

    let (status, failed_env): (StatusCode, ApiEnvelope<NetworkLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/inspector/network?failed_only=true&limit=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let failed_logs = unwrap_ok_data(failed_env, "GET /network failed_only")?;
    assert_eq!(failed_logs.hand_id, HandId::new("h1"));
    assert_eq!(failed_logs.entries.len(), 1);
    assert!(failed_logs.entries[0].failed);

    let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/takeover",
        Some(&TakeoverRequest {
            reason: Some("inspect logs".to_owned()),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(takeover_env, "takeover before inspect")?;

    let (status, paused_net): (StatusCode, ApiEnvelope<NetworkLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/h1/network?clear=true",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(unwrap_ok_data(paused_net, "paused GET /network")?.total_captured >= 3);

    let (status, hib_env): (StatusCode, ApiEnvelope<HibernateResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/hibernate",
        Some(&HibernateRequest {
            reason: Some("sleep".to_owned()),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(hib_env, "hibernate hand")?;

    for (method, uri) in [
        (Method::GET, "/v1/hands/h1/console"),
        (Method::GET, "/v1/hands/h1/network"),
        (Method::POST, "/v1/hands/h1/screenshot"),
    ] {
        let (status, err_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_raw(&router, method, uri, None).await?;
        assert_eq!(status, StatusCode::CONFLICT, "hibernated {uri}");
        assert_eq!(
            unwrap_err_code(err_env, uri)?.0,
            ErrorCode::InvalidStateTransition
        );
    }

    Ok(())
}

#[tokio::test]
async fn rest_capture_screenshot_defaults_formats_audit_and_validation() -> TestResult {
    let router = default_test_router();
    let (status, created_env) =
        create_hand(&router, "shot-hand", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for screenshot")?;

    let (status, png_env): (StatusCode, ApiEnvelope<ScreenshotResponse>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/screenshot", None).await?;
    assert_eq!(status, StatusCode::OK);
    let png = unwrap_ok_data(png_env, "POST /screenshot default")?;
    assert_eq!(png.hand_id, HandId::new("h1"));
    assert_eq!(png.format, "png");
    assert_eq!(png.mime_type, "image/png");
    assert_eq!(png.width, 1);
    assert_eq!(png.height, 1);
    let decoded_png = base64::engine::general_purpose::STANDARD.decode(&png.data_b64)?;
    assert_eq!(decoded_png.len(), png.byte_len);
    assert!(decoded_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let jpeg_req = ScreenshotRequest {
        full_page: true,
        format: "jpeg".to_owned(),
        quality: Some(80),
        selector: Some("#main".to_owned()),
    };
    let (status, jpg_env): (StatusCode, ApiEnvelope<ScreenshotResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/shot-hand/screenshot",
        Some(&jpeg_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let jpg = unwrap_ok_data(jpg_env, "POST /screenshot jpeg")?;
    assert_eq!(jpg.hand_id, HandId::new("h1"));
    assert_eq!(jpg.format, "jpeg");
    assert_eq!(jpg.mime_type, "image/jpeg");
    let decoded_jpg = base64::engine::general_purpose::STANDARD.decode(&jpg.data_b64)?;
    assert_eq!(decoded_jpg.len(), jpg.byte_len);
    assert!(decoded_jpg.starts_with(&[0xFF, 0xD8]));

    let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_raw(&router, Method::GET, "/v1/audit?hand_id=h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let records = unwrap_ok_data(audit_env, "GET /audit after screenshot")?;
    assert!(records.iter().any(|rec| rec.action == "hand.screenshot"));

    for bad_body in [
        r#"{"format":"bmp"}"#,
        r#"{"format":"png","quality":101}"#,
        r#"{"format":"png","selector":"   "}"#,
    ] {
        let (status, err_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_raw(
            &router,
            Method::POST,
            "/v1/hands/h1/screenshot",
            Some(bad_body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "bad screenshot {bad_body}");
        assert_eq!(
            unwrap_err_code(err_env, bad_body)?.0,
            ErrorCode::InvalidConfig
        );
    }

    Ok(())
}

#[tokio::test]
async fn rest_scoped_snapshot_selector_and_validation() -> TestResult {
    let router = default_test_router();
    let (status, created_env) = create_hand(
        &router,
        "scope-hand",
        "default",
        Some("https://example.com"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for scoped snapshot")?;

    let btn_snap = snapshot_hand(
        &router,
        "h1",
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: Some("button".to_owned()),
            include_iframes: false,
        },
    )
    .await?;
    assert_eq!(btn_snap.nodes.len(), 1);
    assert_eq!(btn_snap.nodes[0].role, "button");
    assert_eq!(btn_snap.nodes[0].name, "Submit");
    assert!(btn_snap.text.contains("selector=\"button\""));

    let search_snap = snapshot_hand(
        &router,
        "scope-hand",
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: Some("#search".to_owned()),
            include_iframes: false,
        },
    )
    .await?;
    assert_eq!(search_snap.hand_id, HandId::new("h1"));
    assert_eq!(search_snap.nodes.len(), 1);
    assert_eq!(search_snap.nodes[0].role, "textbox");

    let (status, bad_sel_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_raw(
        &router,
        Method::POST,
        "/v1/hands/h1/snapshot",
        Some(r#"{"selector":"   "}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        unwrap_err_code(bad_sel_env, "empty snapshot selector")?.0,
        ErrorCode::InvalidConfig
    );

    Ok(())
}

#[tokio::test]
async fn rest_new_act_kinds_execution_and_validation() -> TestResult {
    let router = default_test_router();
    let (status, created_env) =
        create_hand(&router, "rich-act", "default", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for rich act")?;

    let valid_batch = ActRequest {
        actions: vec![
            ActKind::Hover {
                handle: "@h1:e3".to_owned(),
            },
            ActKind::Select {
                handle: "@h1:e2".to_owned(),
                value: "pro-plan".to_owned(),
            },
            ActKind::Scroll {
                handle: None,
                delta_x: 0,
                delta_y: 400,
            },
            ActKind::Scroll {
                handle: Some("@h1:e2".to_owned()),
                delta_x: 10,
                delta_y: -50,
            },
            ActKind::WaitForText {
                text: "Confirmed".to_owned(),
                absent: false,
                timeout_ms: 5_000,
            },
            ActKind::WaitForUrl {
                pattern: "example.com".to_owned(),
                timeout_ms: 5_000,
            },
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Attached,
                selector: "#checkout-ready".to_owned(),
                timeout_ms: 5_000,
            },
        ],
    };
    let (status, ok_env): (StatusCode, ApiEnvelope<ActResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/act",
        Some(&valid_batch),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unwrap_ok_data(ok_env, "rich act batch")?.applied, 7);

    let invalid_actions = [
        ActKind::Hover {
            handle: "   ".to_owned(),
        },
        ActKind::Select {
            handle: String::new(),
            value: "opt".to_owned(),
        },
        ActKind::Select {
            handle: "@h1:e2".to_owned(),
            value: "   ".to_owned(),
        },
        ActKind::Scroll {
            handle: Some(" ".to_owned()),
            delta_x: 0,
            delta_y: 10,
        },
        ActKind::WaitForText {
            text: " ".to_owned(),
            absent: false,
            timeout_ms: 1_000,
        },
        ActKind::WaitForUrl {
            pattern: String::new(),
            timeout_ms: 1_000,
        },
        ActKind::WaitForSelector {
            state: sahasra_core::SelectorState::Attached,
            selector: "\n\t".to_owned(),
            timeout_ms: 1_000,
        },
    ];
    for action in invalid_actions {
        let req = ActRequest {
            actions: vec![action],
        };
        let (status, err_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&req)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            unwrap_err_code(err_env, "invalid ActKind")?.0,
            ErrorCode::InvalidConfig
        );
    }

    Ok(())
}

struct DevToolsRbacFixture {
    router: Router,
    viewer_tok: String,
    work_viewer_tok: String,
    work_hand: HandSummary,
    personal_hand: HandSummary,
}

async fn setup_devtools_rbac_fixture() -> TestResult<DevToolsRbacFixture> {
    let backend = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-devtools-rbac.sock",
    ));
    backend
        .register_enclave(EnclaveConfig::default_for("work"))
        .await?;
    backend
        .register_enclave(EnclaveConfig::default_for("personal"))
        .await?;

    let admin_tok = backend
        .mint_rbac_token(MintTokenRequest {
            principal: "admin@test".to_owned(),
            role: RbacRole::Admin,
            allowed_enclaves: Vec::new(),
            ttl_secs: None,
        })
        .await?
        .token;
    let viewer_tok = backend
        .mint_rbac_token(MintTokenRequest {
            principal: "viewer@test".to_owned(),
            role: RbacRole::Viewer,
            allowed_enclaves: Vec::new(),
            ttl_secs: None,
        })
        .await?
        .token;
    let work_viewer_tok = backend
        .mint_rbac_token(MintTokenRequest {
            principal: "work-viewer@test".to_owned(),
            role: RbacRole::Viewer,
            allowed_enclaves: vec!["work".to_owned()],
            ttl_secs: None,
        })
        .await?
        .token;

    backend.phase7().set_require_rbac(true);
    let router = build_router(AppState::new(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>
    ));

    let work_body = serde_json::to_string(&CreateHandRequest {
        name: "work-inspector".to_owned(),
        enclave: "work".to_owned(),
        url: Some("https://work.example.com".to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    })?;
    let (status, work_env): (StatusCode, ApiEnvelope<HandSummary>) = send_authed(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&work_body),
        Some(&admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let work_hand = unwrap_ok_data(work_env, "create work hand")?;

    let personal_body = serde_json::to_string(&CreateHandRequest {
        name: "personal-inspector".to_owned(),
        enclave: "personal".to_owned(),
        url: Some("https://personal.example.com".to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    })?;
    let (status, personal_env): (StatusCode, ApiEnvelope<HandSummary>) = send_authed(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&personal_body),
        Some(&admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let personal_hand = unwrap_ok_data(personal_env, "create personal hand")?;

    Ok(DevToolsRbacFixture {
        router,
        viewer_tok,
        work_viewer_tok,
        work_hand,
        personal_hand,
    })
}

#[tokio::test]
async fn rest_devtools_routes_enforce_rbac_and_enclave_scope() -> TestResult {
    let fx = setup_devtools_rbac_fixture().await?;

    for (method, uri) in [
        (
            Method::GET,
            format!("/v1/hands/{}/console", fx.work_hand.hand_id),
        ),
        (
            Method::GET,
            format!("/v1/hands/{}/network", fx.work_hand.hand_id),
        ),
        (
            Method::POST,
            format!("/v1/hands/{}/screenshot", fx.work_hand.hand_id),
        ),
    ] {
        let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_authed(&fx.router, method, &uri, None, None).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "unauth {uri}");
        assert_eq!(unwrap_err_code(env, &uri)?.0, ErrorCode::PolicyDenied);
    }

    for (method, uri) in [
        (
            Method::GET,
            format!("/v1/hands/{}/console", fx.work_hand.hand_id),
        ),
        (
            Method::GET,
            format!("/v1/hands/{}/network", fx.work_hand.hand_id),
        ),
        (
            Method::POST,
            format!("/v1/hands/{}/screenshot", fx.work_hand.hand_id),
        ),
        (
            Method::POST,
            format!("/v1/hands/{}/snapshot", fx.work_hand.hand_id),
        ),
    ] {
        let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_authed(&fx.router, method, &uri, None, Some(&fx.viewer_tok)).await?;
        assert_eq!(status, StatusCode::OK, "viewer {uri}");
        let _ = unwrap_ok_data(env, &uri)?;
    }

    let act_body = serde_json::to_string(&ActRequest {
        actions: vec![ActKind::Key {
            key: "Enter".to_owned(),
        }],
    })?;
    let (status, denied_act): (StatusCode, ApiEnvelope<serde_json::Value>) = send_authed(
        &fx.router,
        Method::POST,
        &format!("/v1/hands/{}/act", fx.work_hand.hand_id),
        Some(&act_body),
        Some(&fx.viewer_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        unwrap_err_code(denied_act, "viewer act denied")?.0,
        ErrorCode::PolicyDenied
    );

    assert_devtools_enclave_isolation(&fx).await?;
    Ok(())
}

async fn assert_devtools_enclave_isolation(fx: &DevToolsRbacFixture) -> TestResult {
    for (method, uri) in [
        (
            Method::GET,
            format!("/v1/hands/{}/console", fx.work_hand.hand_id),
        ),
        (Method::GET, "/v1/hands/work-inspector/console".to_owned()),
        (Method::GET, "/v1/hands/work-inspector/network".to_owned()),
        (
            Method::POST,
            "/v1/hands/work-inspector/screenshot".to_owned(),
        ),
    ] {
        let (status, _): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_authed(&fx.router, method, &uri, None, Some(&fx.work_viewer_tok)).await?;
        assert_eq!(status, StatusCode::OK, "work viewer {uri}");
    }

    for (method, uri) in [
        (
            Method::GET,
            format!("/v1/hands/{}/console", fx.personal_hand.hand_id),
        ),
        (
            Method::GET,
            "/v1/hands/personal-inspector/console".to_owned(),
        ),
        (
            Method::GET,
            "/v1/hands/personal-inspector/network".to_owned(),
        ),
        (
            Method::POST,
            format!("/v1/hands/{}/screenshot", fx.personal_hand.hand_id),
        ),
        (
            Method::POST,
            "/v1/hands/personal-inspector/screenshot".to_owned(),
        ),
    ] {
        let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_authed(&fx.router, method, &uri, None, Some(&fx.work_viewer_tok)).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "cross-enclave denied {uri}");
        assert_eq!(unwrap_err_code(env, &uri)?.0, ErrorCode::PolicyDenied);
    }

    Ok(())
}

#[tokio::test]
async fn rest_capture_pdf_defaults_options_audit_and_validation() -> TestResult {
    let router = default_test_router();
    let (status, created_env) = create_hand(
        &router,
        "pdf-hand",
        "default",
        Some("https://example.com/report"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for pdf")?;

    // 1. Default empty body returns a valid tiny PDF payload.
    let (status, default_env): (StatusCode, ApiEnvelope<PdfExportResponse>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/pdf", None).await?;
    assert_eq!(status, StatusCode::OK);
    let default_pdf = unwrap_ok_data(default_env, "POST /pdf default")?;
    assert_eq!(default_pdf.hand_id, HandId::new("h1"));
    assert_eq!(default_pdf.mime_type, "application/pdf");
    let decoded = base64::engine::general_purpose::STANDARD.decode(&default_pdf.data_b64)?;
    assert_eq!(decoded.len(), default_pdf.byte_len);
    assert_eq!(decoded, b"%PDF-1.4\n%%EOF\n");

    // 2. Explicit options + unique hand name resolution.
    let explicit_req = PdfExportRequest {
        landscape: true,
        print_background: false,
        scale: Some(1.5),
        page_ranges: Some("1-2".to_owned()),
        prefer_css_page_size: true,
    };
    let (status, named_env): (StatusCode, ApiEnvelope<PdfExportResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/pdf-hand/pdf",
        Some(&explicit_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let named_pdf = unwrap_ok_data(named_env, "POST /pdf by unique name")?;
    assert_eq!(named_pdf.hand_id, HandId::new("h1"));
    assert_eq!(named_pdf.mime_type, "application/pdf");
    assert_eq!(named_pdf.byte_len, decoded.len());

    // 3. Audit log entry recorded with action "hand.pdf".
    let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_raw(&router, Method::GET, "/v1/audit?hand_id=h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let records = unwrap_ok_data(audit_env, "GET /audit after pdf")?;
    let pdf_audits: Vec<&AuditRecord> = records
        .iter()
        .filter(|rec| rec.action == "hand.pdf")
        .collect();
    assert_eq!(pdf_audits.len(), 2);
    assert_eq!(pdf_audits[1].metadata["landscape"], serde_json::json!(true));
    assert_eq!(pdf_audits[1].metadata["scale"], serde_json::json!(1.5));
    assert_eq!(
        pdf_audits[1].metadata["page_ranges"],
        serde_json::json!("1-2")
    );

    // 4. Invalid scales MUST return 400 InvalidConfig.
    for bad_body in [
        r#"{"scale":0.05}"#,
        r#"{"scale":0.0}"#,
        r#"{"scale":-0.5}"#,
        r#"{"scale":2.01}"#,
    ] {
        let (status, err_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_raw(&router, Method::POST, "/v1/hands/h1/pdf", Some(bad_body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "bad pdf {bad_body}");
        assert_eq!(
            unwrap_err_code(err_env, bad_body)?.0,
            ErrorCode::InvalidConfig
        );
    }

    Ok(())
}

#[tokio::test]
async fn rest_capture_pdf_lifecycle_state_guards() -> TestResult {
    let router = default_test_router();
    let (status, created_env) = create_hand(
        &router,
        "pdf-states",
        "default",
        Some("https://example.com/report"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for pdf state guards")?;

    // Paused (takeover) MUST allow PDF export.
    let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/takeover",
        Some(&TakeoverRequest {
            reason: Some("inspect pdf".to_owned()),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(takeover_env, "takeover before pdf")?;

    let (status, paused_env): (StatusCode, ApiEnvelope<PdfExportResponse>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/pdf", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        unwrap_ok_data(paused_env, "paused POST /pdf")?.mime_type,
        "application/pdf"
    );

    // Hibernated MUST reject PDF export with 409 InvalidStateTransition.
    let (status, hib_env): (StatusCode, ApiEnvelope<HibernateResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/hibernate",
        Some(&HibernateRequest {
            reason: Some("sleep before pdf".to_owned()),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(hib_env, "hibernate hand before pdf")?;

    let (status, hib_pdf_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/pdf", None).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        unwrap_err_code(hib_pdf_env, "hibernated pdf")?.0,
        ErrorCode::InvalidStateTransition
    );

    // Deleted/closed hand is removed from the active store and returns 404 HandNotFound.
    let (status, del_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_raw(&router, Method::DELETE, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok_data(del_env, "delete hand before pdf")?;

    let (status, deleted_pdf_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_raw(&router, Method::POST, "/v1/hands/h1/pdf", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        unwrap_err_code(deleted_pdf_env, "deleted pdf")?.0,
        ErrorCode::HandNotFound
    );

    Ok(())
}

#[tokio::test]
async fn rest_pdf_route_enforces_rbac_and_enclave_scope() -> TestResult {
    let fx = setup_devtools_rbac_fixture().await?;
    let work_by_id = format!("/v1/hands/{}/pdf", fx.work_hand.hand_id);
    let personal_by_id = format!("/v1/hands/{}/pdf", fx.personal_hand.hand_id);

    // Unauthenticated request denied with 403 PolicyDenied.
    let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_authed(&fx.router, Method::POST, &work_by_id, None, None).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        unwrap_err_code(env, "unauth pdf")?.0,
        ErrorCode::PolicyDenied
    );

    // Global viewer (ReadHands) allowed.
    let (status, env): (StatusCode, ApiEnvelope<PdfExportResponse>) = send_authed(
        &fx.router,
        Method::POST,
        &work_by_id,
        None,
        Some(&fx.viewer_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        unwrap_ok_data(env, "viewer pdf")?.mime_type,
        "application/pdf"
    );

    // Enclave-scoped viewer allowed on own enclave (by ID & unique name).
    for uri in [&work_by_id, "/v1/hands/work-inspector/pdf"] {
        let (status, env): (StatusCode, ApiEnvelope<PdfExportResponse>) = send_authed(
            &fx.router,
            Method::POST,
            uri,
            None,
            Some(&fx.work_viewer_tok),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "work viewer pdf {uri}");
        assert_eq!(unwrap_ok_data(env, uri)?.hand_id, fx.work_hand.hand_id);
    }

    // Cross-enclave access denied (by ID & unique name).
    for uri in [&personal_by_id, "/v1/hands/personal-inspector/pdf"] {
        let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_authed(
            &fx.router,
            Method::POST,
            uri,
            None,
            Some(&fx.work_viewer_tok),
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "cross-enclave pdf {uri}");
        assert_eq!(unwrap_err_code(env, uri)?.0, ErrorCode::PolicyDenied);
    }

    Ok(())
}

#[tokio::test]
async fn rest_act_upload_execution_and_validation() -> TestResult {
    let router = default_test_router();
    let (status, created_env) = create_hand(
        &router,
        "upload-hand",
        "default",
        Some("https://example.com/upload"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for upload")?;

    // Valid upload targeting existing handle records uploaded filenames in node value & status.
    let upload_req = ActRequest {
        actions: vec![ActKind::Upload {
            handle: "@h1:e2".to_owned(),
            files: vec![
                "/tmp/quarterly-report.pdf".to_owned(),
                "/var/data/summary.csv".to_owned(),
            ],
        }],
    };
    let (status, ok_env): (StatusCode, ApiEnvelope<ActResponse>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&upload_req)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unwrap_ok_data(ok_env, "valid upload act")?.applied, 1);

    let snap = snapshot_hand(&router, "h1", &SnapshotRequest::default()).await?;
    let target_node = snap
        .nodes
        .iter()
        .find(|node| node.handle == "@h1:e2")
        .ok_or_else(|| fail("expected @h1:e2 in snapshot"))?;
    assert_eq!(
        target_node.value.as_deref(),
        Some("quarterly-report.pdf, summary.csv")
    );
    let status_node = snap
        .nodes
        .iter()
        .find(|node| node.role == "status")
        .ok_or_else(|| fail("expected status node in snapshot"))?;
    assert_eq!(
        status_node.value.as_deref(),
        Some("upload:@h1:e2=quarterly-report.pdf, summary.csv")
    );

    // Unknown/stale handle MUST return 502 ProtocolError and log a console error.
    let stale_req = ActRequest {
        actions: vec![ActKind::Upload {
            handle: "@h1:e999".to_owned(),
            files: vec!["/tmp/a.txt".to_owned()],
        }],
    };
    let (status, stale_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&stale_req)).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        unwrap_err_code(stale_env, "stale upload handle")?.0,
        ErrorCode::ProtocolError
    );

    let (status, console_env): (StatusCode, ApiEnvelope<ConsoleLogResponse>) = send_raw(
        &router,
        Method::GET,
        "/v1/hands/h1/console?level=error",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !unwrap_ok_data(console_env, "console after stale upload")?
            .entries
            .is_empty()
    );

    // Invalid Upload inputs MUST fail with 400 InvalidConfig.
    for invalid in [
        ActKind::Upload {
            handle: String::new(),
            files: vec!["/tmp/a.txt".to_owned()],
        },
        ActKind::Upload {
            handle: "   ".to_owned(),
            files: vec!["/tmp/a.txt".to_owned()],
        },
        ActKind::Upload {
            handle: "@h1:e2".to_owned(),
            files: Vec::new(),
        },
        ActKind::Upload {
            handle: "@h1:e2".to_owned(),
            files: vec!["/tmp/a.txt".to_owned(), " \t ".to_owned()],
        },
    ] {
        let req = ActRequest {
            actions: vec![invalid],
        };
        let (status, err_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_json(&router, Method::POST, "/v1/hands/h1/act", Some(&req)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            unwrap_err_code(err_env, "invalid upload act")?.0,
            ErrorCode::InvalidConfig
        );
    }

    Ok(())
}

#[tokio::test]
async fn rest_snapshot_preserves_include_iframes_flag() -> TestResult {
    let router = default_test_router();
    let (status, created_env) = create_hand(
        &router,
        "iframe-hand",
        "default",
        Some("https://example.com/embedded"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let _ = unwrap_ok_data(created_env, "create hand for iframe snapshot")?;

    let iframe_snap = snapshot_hand(
        &router,
        "iframe-hand",
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: true,
        },
    )
    .await?;
    assert_eq!(iframe_snap.hand_id, HandId::new("h1"));
    assert!(iframe_snap.text.contains("iframes=true"));
    assert!(!iframe_snap.nodes.is_empty());

    // Diff snapshot with include_iframes=true also preserves the flag cleanly.
    let diff_snap = snapshot_hand(
        &router,
        "h1",
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(iframe_snap.rev),
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: true,
        },
    )
    .await?;
    assert!(!diff_snap.changed);
    assert!(diff_snap.text.contains("iframes=true"));

    Ok(())
}
