//! End-to-end integration tests for `sahasrad` running real `DaemonServer` instances over
//! real Unix Domain Sockets (and optional loopback debug HTTP) backed by `MockDriverFactory`
//! and temporary SQLite WAL `VaultStore` databases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use ed25519_dalek::SigningKey;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, CommercialFeature, CreateHandRequest,
    DaemonEvent, Edition, EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig,
    HandId, HandState, HandSummary, HealthResponse, InteractionMode, LicenseClaims,
    LicenseStatusResponse, SahasraPaths, SignedLicense, SnapshotMode, SnapshotRequest,
    SnapshotResponse, SwarmRunRequest, SwarmRunStatus, SwarmTaskSpec, SwarmTaskState,
    TakeoverRequest,
};
use sahasra_proto::{
    BoundingBox, KeyEventKind, KeyInputEvent, MockPage, MouseButton, NavigationResult,
    PointerEventKind, PointerInputEvent, RawAxNode, ScreencastFrameData,
};
use sahasra_runtime::{BudgetSnapshot, BudgetWatermark, DriverFactory, MockDriverFactory};
use sahasra_swarm::EventEnvelope;
use sahasrad::{
    DaemonConfig, DaemonServer, HEADER_SAHASRA_CALLER, HEADER_SAHASRA_CLIENT, RunningDaemonHandle,
    ShutdownResponse,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::net::{TcpStream, UnixStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

/// Short-path temporary Sahasra home directory guaranteed to stay well within macOS's
/// 104-byte `sun_path` limit for Unix Domain Sockets.
struct TempDaemonHome {
    dir: PathBuf,
    paths: SahasraPaths,
}

impl TempDaemonHome {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = PathBuf::from(format!("/tmp/shd-{pid}-{seq}-{tag}"));
        let paths = SahasraPaths::from_home(dir.clone());
        Self { dir, paths }
    }

    fn paths(&self) -> SahasraPaths {
        self.paths.clone()
    }
}

impl Drop for TempDaemonHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn checkout_mock_page() -> MockPage {
    MockPage::new(
        "https://shop.example.com/checkout",
        "Checkout",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Order Summary".to_owned(),
                backend_dom_node_id: Some(10),
                bounds: Some(BoundingBox {
                    x: 20.0,
                    y: 20.0,
                    width: 300.0,
                    height: 36.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Promo code".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(11),
                bounds: Some(BoundingBox {
                    x: 20.0,
                    y: 80.0,
                    width: 240.0,
                    height: 32.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Apply".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(12),
                bounds: Some(BoundingBox {
                    x: 270.0,
                    y: 80.0,
                    width: 90.0,
                    height: 32.0,
                }),
                ..RawAxNode::default()
            },
        ],
    )
}

async fn uds_request_raw(
    socket_path: &Path,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
    send_json_content_type: bool,
) -> (StatusCode, Vec<u8>) {
    let stream = UnixStream::connect(socket_path).await.unwrap();
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, "localhost")
        .header(ACCEPT, "application/json");
    if send_json_content_type {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    for (k, v) in headers {
        builder = builder.header(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }

    let req = builder
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .unwrap();
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    drop(sender);
    let _ = driver.await;
    (status, bytes)
}

async fn uds_json<T: DeserializeOwned>(
    socket_path: &Path,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, ApiEnvelope<T>) {
    let payload = body.map(|v| serde_json::to_vec(v).unwrap());
    let (status, raw) =
        uds_request_raw(socket_path, method, path, headers, payload, body.is_some()).await;
    let env: ApiEnvelope<T> = serde_json::from_slice(&raw).unwrap_or_else(|err| {
        panic!(
            "failed decoding ApiEnvelope from HTTP {status} body `{}`: {err}",
            String::from_utf8_lossy(&raw)
        )
    });
    (status, env)
}

async fn tcp_json<T: DeserializeOwned>(
    addr: SocketAddr,
    method: Method,
    path: &str,
    auth_header: Option<&str>,
) -> (StatusCode, ApiEnvelope<T>) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, addr.to_string())
        .header(ACCEPT, "application/json");
    if let Some(auth) = auth_header {
        builder = builder.header(AUTHORIZATION, auth);
    }

    let req = builder.body(Full::new(Bytes::new())).unwrap();
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    drop(sender);
    let _ = driver.await;

    let env: ApiEnvelope<T> = serde_json::from_slice(&raw).unwrap_or_else(|err| {
        panic!(
            "failed decoding TCP ApiEnvelope from HTTP {status} body `{}`: {err}",
            String::from_utf8_lossy(&raw)
        )
    });
    (status, env)
}

async fn spawn_test_daemon(
    home: &TempDaemonHome,
    factory: Arc<MockDriverFactory>,
) -> RunningDaemonHandle {
    let cfg = DaemonConfig::new(home.paths(), GlobalConfig::default());
    DaemonServer::bind(cfg, factory).await.unwrap().spawn()
}

// =============================================================================
// 1. Socket permissions (0600), PID lifecycle, stale recovery, live protection
// =============================================================================

#[cfg(unix)]
#[tokio::test]
async fn uds_permissions_pid_stale_socket_recovery_and_live_daemon_protection() {
    use std::os::unix::fs::PermissionsExt as _;

    let home = TempDaemonHome::new("sock");
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = spawn_test_daemon(&home, Arc::clone(&factory)).await;

    // Directory mode 0700, socket mode 0600, PID file mode 0600 containing current PID.
    let dir_mode = std::fs::metadata(&home.paths.home_dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);

    let sock_mode = std::fs::metadata(daemon.socket_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(sock_mode, 0o600);

    let pid_mode = std::fs::metadata(daemon.pid_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(pid_mode, 0o600);

    let pid_text = std::fs::read_to_string(daemon.pid_path()).unwrap();
    assert_eq!(pid_text.trim(), std::process::id().to_string());

    // Refuses to clobber a live daemon socket!
    let second_cfg = DaemonConfig::new(home.paths(), GlobalConfig::default());
    let factory_dyn: Arc<dyn DriverFactory> = Arc::clone(&factory) as Arc<dyn DriverFactory>;
    let err = DaemonServer::bind(second_cfg, factory_dyn)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("already listening"),
        "expected active socket refusal error, got: {err}"
    );

    // Original daemon must remain completely healthy after the refused second bind.
    let (status, health_env) =
        uds_json::<HealthResponse>(daemon.socket_path(), Method::GET, "/v1/health", &[], None)
            .await;
    assert_eq!(status, StatusCode::OK);
    assert!(health_env.ok);
    assert_eq!(health_env.data.unwrap().pid, std::process::id());

    // Graceful shutdown cleans up socket & PID files.
    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
    assert!(!home.paths.socket_path.exists());
    assert!(!home.paths.pid_path.exists());

    // Create a stale socket file (bound and immediately dropped, leaving a dead inode).
    {
        let stale_listener =
            std::os::unix::net::UnixListener::bind(&home.paths.socket_path).unwrap();
        drop(stale_listener);
    }
    assert!(home.paths.socket_path.exists());

    // Fresh DaemonServer automatically detects and replaces the stale socket.
    let recovered = spawn_test_daemon(&home, factory).await;
    let recovered_mode = std::fs::metadata(recovered.socket_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(recovered_mode, 0o600);

    let (status, health_env) = uds_json::<HealthResponse>(
        recovered.socket_path(),
        Method::GET,
        "/v1/health",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(health_env.ok);

    recovered.trigger_shutdown();
    recovered.wait().await.unwrap();
    assert!(!home.paths.socket_path.exists());
    assert!(!home.paths.pid_path.exists());
}

// =============================================================================
// 2. Full REST lifecycle over UDS (hands, nav, snapshot, act, batch, takeover,
//    pause, resume, hibernate, Session Resume, delete)
// =============================================================================

#[tokio::test]
async fn full_rest_lifecycle_over_uds_including_takeover_and_session_resume() {
    let home = TempDaemonHome::new("rest");
    let factory = Arc::new(MockDriverFactory::new().with_page(checkout_mock_page()));
    let daemon = spawn_test_daemon(&home, Arc::clone(&factory)).await;
    let sock = daemon.socket_path().to_path_buf();

    // Health, budget, license
    let (status, health) =
        uds_json::<HealthResponse>(&sock, Method::GET, "/v1/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let h = health.data.unwrap();
    assert_eq!(h.status, "ok");
    assert_eq!(h.edition, Edition::Community);
    assert_eq!(h.active_hands, 0);

    let (status, budget) =
        uds_json::<BudgetSnapshot>(&sock, Method::GET, "/v1/metrics/budget", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let b = budget.data.unwrap();
    assert_eq!(b.active_hands, 0);
    assert_eq!(b.watermark, BudgetWatermark::Normal);

    let (status, license) =
        uds_json::<LicenseStatusResponse>(&sock, Method::GET, "/v1/license", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let lic = license.data.unwrap();
    assert_eq!(lic.edition, Edition::Community);
    assert!(lic.valid);
    assert_eq!(lic.enabled_features.len(), 5);

    // Enclaves list & register
    let (status, enclaves) =
        uds_json::<Vec<EnclaveConfig>>(&sock, Method::GET, "/v1/enclaves", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        enclaves
            .data
            .unwrap()
            .iter()
            .any(|e| e.enclave.name == "default")
    );

    let work_cfg = EnclaveConfig::default_for("work");
    let (status, created_enclave) = uds_json::<EnclaveConfig>(
        &sock,
        Method::POST,
        "/v1/enclaves",
        &[],
        Some(&serde_json::to_value(&work_cfg).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created_enclave.data.unwrap().enclave.name, "work");

    // Create Hand -> 201 Created
    let create_req = CreateHandRequest {
        name: "checkout-bot".to_owned(),
        enclave: "work".to_owned(),
        url: Some("https://shop.example.com/checkout".to_owned()),
        engine_mode: EngineMode::Full,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, created) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(&serde_json::to_value(&create_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let hand = created.data.unwrap();
    assert_eq!(hand.hand_id, HandId::new("h1"));
    assert_eq!(hand.state, HandState::Running);
    assert_eq!(
        hand.url.as_deref(),
        Some("https://shop.example.com/checkout")
    );

    // List hands with query filters & inspect by ID and by name
    let (status, listed) = uds_json::<Vec<HandSummary>>(
        &sock,
        Method::GET,
        "/v1/hands?state=running&enclave=work",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed.data.unwrap().len(), 1);

    let (status, by_name) =
        uds_json::<HandSummary>(&sock, Method::GET, "/v1/hands/checkout-bot", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_name.data.unwrap().hand_id, HandId::new("h1"));

    // Navigate (goto + reload)
    let (status, nav) = uds_json::<NavigationResult>(
        &sock,
        Method::POST,
        "/v1/hands/h1/navigate",
        &[],
        Some(&json!({ "url": "https://example.com/docs" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(nav.data.unwrap().url, "https://example.com/docs");

    let (status, nav_back) = uds_json::<NavigationResult>(
        &sock,
        Method::POST,
        "/v1/hands/h1/navigate",
        &[],
        Some(&json!({ "action": "goto", "url": "https://shop.example.com/checkout" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        nav_back.data.unwrap().url,
        "https://shop.example.com/checkout"
    );

    let (status, reload_nav) = uds_json::<NavigationResult>(
        &sock,
        Method::POST,
        "/v1/hands/h1/navigate",
        &[],
        Some(&json!({ "action": "reload" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        reload_nav.data.unwrap().url,
        "https://shop.example.com/checkout"
    );

    // Snapshot full -> diff (unchanged) -> act -> diff (changed)
    let (status, full_snap) = uds_json::<SnapshotResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &[],
        Some(&serde_json::to_value(SnapshotRequest::default()).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let snap1 = full_snap.data.unwrap();
    assert_eq!(snap1.mode, SnapshotMode::Full);
    assert!(snap1.changed);
    let promo_handle = snap1
        .nodes
        .iter()
        .find(|n| n.role == "textbox")
        .unwrap()
        .handle
        .clone();
    let apply_handle = snap1
        .nodes
        .iter()
        .find(|n| n.role == "button")
        .unwrap()
        .handle
        .clone();

    let (status, diff_same) = uds_json::<SnapshotResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &[],
        Some(
            &serde_json::to_value(SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(snap1.rev),
                max_nodes: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!diff_same.data.unwrap().changed);

    // Act (Type)
    let act_req = ActRequest {
        actions: vec![ActKind::Type {
            handle: promo_handle,
            text: "SAVE10".to_owned(),
            submit: false,
        }],
    };
    let (status, act_resp) = uds_json::<ActResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/act",
        &[],
        Some(&serde_json::to_value(&act_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(act_resp.data.unwrap().applied, 1);

    let (status, diff_changed) = uds_json::<SnapshotResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &[],
        Some(
            &serde_json::to_value(SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(snap1.rev),
                max_nodes: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let diff2 = diff_changed.data.unwrap();
    assert!(diff2.changed);
    assert!(diff2.text.contains("SAVE10"));

    // Batch actions
    let batch_req = ActRequest {
        actions: vec![
            ActKind::Click {
                handle: apply_handle,
            },
            ActKind::WaitMs { ms: 5 },
            ActKind::Eval {
                expression: "document.title".to_owned(),
            },
        ],
    };
    let (status, batch_resp) = uds_json::<ActResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/batch",
        &[],
        Some(&serde_json::to_value(&batch_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(batch_resp.data.unwrap().applied, 3);

    // PATCH interaction-mode -> observe
    let (status, patched) = uds_json::<HandSummary>(
        &sock,
        Method::PATCH,
        "/v1/hands/h1/interaction-mode",
        &[],
        Some(&json!({ "interaction_mode": "observe" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        patched.data.unwrap().interaction_mode,
        InteractionMode::Observe
    );

    // Pause -> Resume
    let (status, paused) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands/h1/pause",
        &[],
        Some(&json!({ "reason": "operator review" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused.data.unwrap().state, HandState::Paused);

    let (status, resumed_pause) =
        uds_json::<HandSummary>(&sock, Method::POST, "/v1/hands/h1/resume", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resumed_pause.data.unwrap().state, HandState::Running);

    // Zero-restart Takeover blocks MCP act with 403 PolicyDenied
    let (status, taken) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands/h1/takeover",
        &[],
        Some(
            &serde_json::to_value(TakeoverRequest {
                reason: Some("solve 2FA challenge".to_owned()),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let taken_hand = taken.data.unwrap();
    assert_eq!(taken_hand.state, HandState::Paused);
    assert_eq!(taken_hand.interaction_mode, InteractionMode::Takeover);
    assert_eq!(factory.launch_count(), 1);

    let mcp_headers = [
        (HEADER_SAHASRA_CALLER, "mcp"),
        (HEADER_SAHASRA_CLIENT, "claude-code"),
    ];
    let (status, blocked_act) = uds_json::<Value>(
        &sock,
        Method::POST,
        "/v1/hands/h1/act",
        &mcp_headers,
        Some(
            &serde_json::to_value(ActRequest {
                actions: vec![ActKind::Key {
                    key: "Enter".to_owned(),
                }],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!blocked_act.ok);
    let err_body = blocked_act.error.unwrap();
    assert_eq!(err_body.code, ErrorCode::PolicyDenied);
    assert!(err_body.message.contains("HAND_IN_TAKEOVER"));

    // MCP cannot steal back a human takeover lock via /resume either
    let (status, blocked_resume) = uds_json::<Value>(
        &sock,
        Method::POST,
        "/v1/hands/h1/resume",
        &mcp_headers,
        Some(&json!({ "snapshot": true })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!blocked_resume.ok);

    // Human local operator resumes from takeover (with both `note` and `human_note` like sahasra-desk!)
    let (status, resumed) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands/h1/resume",
        &[],
        Some(&json!({
            "snapshot": true,
            "note": "2FA complete",
            "human_note": "2FA complete"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resumed_hand = resumed.data.unwrap();
    assert_eq!(resumed_hand.state, HandState::Running);
    assert_eq!(resumed_hand.interaction_mode, InteractionMode::Observe);
    assert_eq!(factory.launch_count(), 1); // Zero-restart confirmed!

    // MCP act succeeds again now that takeover is released
    let (status, mcp_ok) = uds_json::<ActResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/act",
        &mcp_headers,
        Some(
            &serde_json::to_value(ActRequest {
                actions: vec![ActKind::Key {
                    key: "Tab".to_owned(),
                }],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mcp_ok.data.unwrap().applied, 1);

    // Hibernate with empty body + Content-Type: application/json (matching sahasra-desk UdsClient!)
    let (status, raw_hib) = uds_request_raw(
        &sock,
        Method::POST,
        "/v1/hands/h1/hibernate",
        &[],
        None,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let hib_env: ApiEnvelope<HandSummary> = serde_json::from_slice(&raw_hib).unwrap();
    let hib_hand = hib_env.data.unwrap();
    assert_eq!(hib_hand.state, HandState::Hibernated);
    assert_eq!(hib_hand.rss_mb, 0);

    let (_, budget_after_hib) =
        uds_json::<BudgetSnapshot>(&sock, Method::GET, "/v1/metrics/budget", &[], None).await;
    assert_eq!(budget_after_hib.data.unwrap().active_hands, 0);

    // Session Resume from Hibernated -> relaunches driver & restores URL from SQLite checkpoint!
    let (status, woken) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands/h1/resume",
        &[],
        Some(&json!({ "snapshot": true, "note": "waking from hibernate" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let woken_hand = woken.data.unwrap();
    assert_eq!(woken_hand.state, HandState::Running);
    assert_eq!(
        woken_hand.url.as_deref(),
        Some("https://shop.example.com/checkout")
    );
    assert!(woken_hand.rss_mb > 0);
    assert_eq!(factory.launch_count(), 2);

    // Delete (close) Hand
    let (status, closed) =
        uds_json::<HandSummary>(&sock, Method::DELETE, "/v1/hands/h1", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(closed.data.unwrap().state, HandState::Closed);

    // Nonexistent Hand returns 404 HandNotFound
    let (status, missing) =
        uds_json::<Value>(&sock, Method::GET, "/v1/hands/h999", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing.error.unwrap().code, ErrorCode::HandNotFound);

    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 3. `human_only` enclave invisibility & policy enforcement for MCP callers
// =============================================================================

#[tokio::test]
async fn human_only_enclave_is_invisible_and_forbidden_for_mcp_callers() {
    let home = TempDaemonHome::new("humanonly");
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = spawn_test_daemon(&home, factory).await;
    let sock = daemon.socket_path().to_path_buf();

    // Human registers `personal-bank` as human_only and launches hands in both enclaves.
    let mut bank_enclave = EnclaveConfig::default_for("personal-bank");
    bank_enclave.policy.mode = EnclavePolicyMode::HumanOnly;
    let (status, _) = uds_json::<EnclaveConfig>(
        &sock,
        Method::POST,
        "/v1/enclaves",
        &[],
        Some(&serde_json::to_value(&bank_enclave).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, bank_hand_env) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "bank-session".to_owned(),
                enclave: "personal-bank".to_owned(),
                url: Some("https://bank.example.com".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let bank_hand_id = bank_hand_env.data.unwrap().hand_id;

    let (status, pub_hand_env) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "docs-session".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://docs.rs".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pub_hand_id = pub_hand_env.data.unwrap().hand_id;

    // Human local operator sees both enclaves and both hands.
    let (_, human_enclaves) =
        uds_json::<Vec<EnclaveConfig>>(&sock, Method::GET, "/v1/enclaves", &[], None).await;
    assert_eq!(human_enclaves.data.unwrap().len(), 2);
    let (_, human_hands) =
        uds_json::<Vec<HandSummary>>(&sock, Method::GET, "/v1/hands", &[], None).await;
    assert_eq!(human_hands.data.unwrap().len(), 2);

    // Test both `mcp` and `mcp_agent` (sent by `sahasra mcp`) caller header values!
    for caller_val in ["mcp", "mcp_agent"] {
        let mcp_headers = [
            (HEADER_SAHASRA_CALLER, caller_val),
            (HEADER_SAHASRA_CLIENT, "claude-code"),
        ];

        let (status, mcp_enclaves) =
            uds_json::<Vec<EnclaveConfig>>(&sock, Method::GET, "/v1/enclaves", &mcp_headers, None)
                .await;
        assert_eq!(status, StatusCode::OK);
        let enclaves = mcp_enclaves.data.unwrap();
        assert_eq!(enclaves.len(), 1);
        assert_eq!(enclaves[0].enclave.name, "default");

        let (status, mcp_hands) =
            uds_json::<Vec<HandSummary>>(&sock, Method::GET, "/v1/hands", &mcp_headers, None).await;
        assert_eq!(status, StatusCode::OK);
        let hands = mcp_hands.data.unwrap();
        assert_eq!(hands.len(), 1);
        assert_eq!(hands[0].hand_id, pub_hand_id);

        // Direct ID access returns 403 PolicyDenied
        let (status, direct_get) = uds_json::<Value>(
            &sock,
            Method::GET,
            &format!("/v1/hands/{bank_hand_id}"),
            &mcp_headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(direct_get.error.unwrap().code, ErrorCode::PolicyDenied);

        // Direct delete, snapshot, and create into human_only enclave all return 403 PolicyDenied
        let (status, direct_del) = uds_json::<Value>(
            &sock,
            Method::DELETE,
            &format!("/v1/hands/{bank_hand_id}"),
            &mcp_headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(direct_del.error.unwrap().code, ErrorCode::PolicyDenied);

        let (status, create_denied) = uds_json::<Value>(
            &sock,
            Method::POST,
            "/v1/hands",
            &mcp_headers,
            Some(
                &serde_json::to_value(CreateHandRequest {
                    name: "sneaky".to_owned(),
                    enclave: "personal-bank".to_owned(),
                    url: None,
                    engine_mode: EngineMode::Full,
                    interaction_mode: InteractionMode::Headless,
                })
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(create_denied.error.unwrap().code, ErrorCode::PolicyDenied);

        let (status, swarm_denied) = uds_json::<Value>(
            &sock,
            Method::POST,
            "/v1/swarms",
            &mcp_headers,
            Some(
                &serde_json::to_value(SwarmRunRequest {
                    concurrency: 1,
                    enclave: "personal-bank".to_owned(),
                    tasks: vec![SwarmTaskSpec {
                        id: "t1".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://bank.example.com".to_owned(),
                        actions: Vec::new(),
                        timeout_secs: Some(10),
                    }],
                })
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(swarm_denied.error.unwrap().code, ErrorCode::PolicyDenied);
    }

    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 4. Swarm run end-to-end (POST /v1/swarms -> poll GET /v1/swarms/{id} -> list)
// =============================================================================

#[tokio::test]
async fn swarm_run_polls_to_completion_over_uds() {
    let home = TempDaemonHome::new("swarm");
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = spawn_test_daemon(&home, factory).await;
    let sock = daemon.socket_path().to_path_buf();

    let swarm_req = SwarmRunRequest {
        concurrency: 2,
        enclave: "default".to_owned(),
        tasks: vec![
            SwarmTaskSpec {
                id: "vendor-a".to_owned(),
                name: Some("vendor-a".to_owned()),
                enclave: None,
                url: "https://vendor-a.example.com/pricing".to_owned(),
                actions: vec![ActKind::WaitMs { ms: 5 }],
                timeout_secs: Some(15),
            },
            SwarmTaskSpec {
                id: "vendor-b".to_owned(),
                name: Some("vendor-b".to_owned()),
                enclave: None,
                url: "https://vendor-b.example.com/pricing".to_owned(),
                actions: vec![ActKind::WaitMs { ms: 5 }],
                timeout_secs: Some(15),
            },
            SwarmTaskSpec {
                id: "vendor-c".to_owned(),
                name: Some("vendor-c".to_owned()),
                enclave: None,
                url: "https://vendor-c.example.com/pricing".to_owned(),
                actions: Vec::new(),
                timeout_secs: Some(15),
            },
        ],
    };

    let (status, submitted) = uds_json::<SwarmRunStatus>(
        &sock,
        Method::POST,
        "/v1/swarms",
        &[],
        Some(&serde_json::to_value(&swarm_req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let initial = submitted.data.unwrap();
    assert!(initial.swarm_id.starts_with("sw_"));
    assert_eq!(initial.total, 3);

    // Poll GET /v1/swarms/{id} until all 3 tasks complete.
    let swarm_path = format!("/v1/swarms/{}", initial.swarm_id);
    let mut final_status = initial;
    for _ in 0..100 {
        let (poll_code, poll_env) =
            uds_json::<SwarmRunStatus>(&sock, Method::GET, &swarm_path, &[], None).await;
        assert_eq!(poll_code, StatusCode::OK);
        final_status = poll_env.data.unwrap();
        if final_status.completed + final_status.failed >= final_status.total
            && final_status.running == 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(final_status.completed, 3);
    assert_eq!(final_status.failed, 0);
    assert_eq!(final_status.running, 0);
    assert!(
        final_status
            .results
            .iter()
            .all(|r| r.state == SwarmTaskState::Succeeded && r.output.is_some())
    );

    let (list_code, list_env) =
        uds_json::<Vec<SwarmRunStatus>>(&sock, Method::GET, "/v1/swarms", &[], None).await;
    assert_eq!(list_code, StatusCode::OK);
    assert!(
        list_env
            .data
            .unwrap()
            .iter()
            .any(|s| s.swarm_id == final_status.swarm_id)
    );

    let (cancel_code, cancel_env) = uds_json::<SwarmRunStatus>(
        &sock,
        Method::POST,
        &format!("/v1/swarms/{}/cancel", final_status.swarm_id),
        &[],
        None,
    )
    .await;
    assert_eq!(cancel_code, StatusCode::OK);
    assert_eq!(cancel_env.data.unwrap().swarm_id, final_status.swarm_id);

    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 5. Optional debug loopback HTTP listener: Bearer auth & non-loopback rejection
// =============================================================================

#[tokio::test]
async fn debug_loopback_http_enforces_bearer_auth_and_rejects_non_loopback() {
    let factory = Arc::new(MockDriverFactory::new());

    // Rejects non-loopback 0.0.0.0 BEFORE binding any socket or PID file!
    let bad_home = TempDaemonHome::new("nonloop");
    let bad_cfg = DaemonConfig::new(bad_home.paths(), GlobalConfig::default())
        .with_debug_http(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0));
    let factory_dyn: Arc<dyn DriverFactory> = Arc::clone(&factory) as Arc<dyn DriverFactory>;
    let err = DaemonServer::bind(bad_cfg, factory_dyn).await.unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidConfig);
    assert!(!bad_home.paths.socket_path.exists());
    assert!(!bad_home.paths.pid_path.exists());

    // Accepts loopback 127.0.0.1:0 with auto-generated Bearer token
    let home = TempDaemonHome::new("dbghttp");
    let cfg = DaemonConfig::new(home.paths(), GlobalConfig::default())
        .with_debug_http(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    let daemon = DaemonServer::bind(cfg, factory).await.unwrap().spawn();

    let addr = daemon.debug_http_addr().unwrap();
    assert!(addr.ip().is_loopback());
    let token = daemon.debug_bearer_token().unwrap().to_owned();
    assert!(token.len() >= 64);

    // Missing Authorization header -> 401
    let (status, env) = tcp_json::<Value>(addr, Method::GET, "/v1/health", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!env.ok);

    // Wrong Bearer token -> 401
    let (status, env) =
        tcp_json::<Value>(addr, Method::GET, "/v1/health", Some("Bearer wrong-secret")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!env.ok);

    // Wrong auth scheme -> 401
    let (status, env) = tcp_json::<Value>(
        addr,
        Method::GET,
        "/v1/health",
        Some(&format!("Basic {token}")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!env.ok);

    // Valid Bearer token -> 200 OK
    let (status, env) = tcp_json::<HealthResponse>(
        addr,
        Method::GET,
        "/v1/health",
        Some(&format!("Bearer {token}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(env.ok);
    assert_eq!(env.data.unwrap().status, "ok");

    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 6. WebSockets over UDS: `/v1/events` filter updates & `/v1/hands/{id}/stream`
//    backpressure (`max_in_flight = 2`) + Takeover pointer/key forwarding
// =============================================================================

#[tokio::test]
async fn websocket_events_and_screencast_stream_backpressure_and_input_passthrough() {
    let home = TempDaemonHome::new("ws");
    let factory = Arc::new(MockDriverFactory::new().with_page(checkout_mock_page()));
    let daemon = spawn_test_daemon(&home, Arc::clone(&factory)).await;
    let sock = daemon.socket_path().to_path_buf();

    // 1. Connect to `/v1/events` over UDS and subscribe only to `cursor` events for `h1`.
    let events_stream = UnixStream::connect(&sock).await.unwrap();
    let events_req = "ws://localhost/v1/events".into_client_request().unwrap();
    let (mut events_ws, _) = tokio_tungstenite::client_async(events_req, events_stream)
        .await
        .unwrap();

    events_ws
        .send(WsMessage::Text(
            json!({
                "type": "subscribe",
                "topics": ["cursor"],
                "hand_ids": ["h1"]
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    // Give the server a moment to apply the updated EventFilter.
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Create Hand h1 and run an action (generates HandStateChanged + AuditLogged + CursorMoved).
    let (status, _) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "ws-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://shop.example.com/checkout".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Observe,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = uds_json::<ActResponse>(
        &sock,
        Method::POST,
        "/v1/hands/h1/act",
        &[(HEADER_SAHASRA_CLIENT, "claude-code")],
        Some(
            &serde_json::to_value(ActRequest {
                actions: vec![ActKind::Key {
                    key: "Tab".to_owned(),
                }],
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The very first event received on `/v1/events` must be CursorMoved for h1!
    let msg = tokio::time::timeout(Duration::from_secs(2), events_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(txt) = msg else {
        panic!("expected text WebSocket frame on /v1/events, got {msg:?}");
    };
    let envelope: EventEnvelope = serde_json::from_str(txt.as_str()).unwrap();
    assert!(envelope.seq >= 1);
    match envelope.event {
        DaemonEvent::CursorMoved { hand_id, actor, .. } => {
            assert_eq!(hand_id, HandId::new("h1"));
            assert_eq!(actor, "claude-code");
        }
        other => panic!("expected filtered CursorMoved event, got {other:?}"),
    }

    // 2. Connect to `/v1/hands/h1/stream?profile=focus` and test max_in_flight = 2 backpressure.
    let stream_conn = UnixStream::connect(&sock).await.unwrap();
    let stream_req = "ws://localhost/v1/hands/h1/stream?profile=focus"
        .into_client_request()
        .unwrap();
    let (mut stream_ws, _) = tokio_tungstenite::client_async(stream_req, stream_conn)
        .await
        .unwrap();

    // Frame #1 is emitted immediately by MockBrowserDriver::start_screencast.
    let frame1_msg = tokio::time::timeout(Duration::from_secs(2), stream_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(f1_text) = frame1_msg else {
        panic!("expected text frame #1");
    };
    let f1_val: Value = serde_json::from_str(f1_text.as_str()).unwrap();
    assert_eq!(f1_val["type"], "screencast.frame");
    let f1: ScreencastFrameData = serde_json::from_str(f1_text.as_str()).unwrap();
    assert_eq!(f1.frame_id, 1);

    let mock_driver = factory.driver_for(&HandId::new("h1")).await.unwrap();

    // Emit frame #2 -> fills max_in_flight = 2; emit #3 -> dropped while un-ACKed!
    mock_driver.emit_screencast_frame("FRAME_2").await.unwrap();
    let frame2_msg = tokio::time::timeout(Duration::from_secs(2), stream_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(f2_text) = frame2_msg else {
        panic!("expected text frame #2");
    };
    let f2: ScreencastFrameData = serde_json::from_str(f2_text.as_str()).unwrap();
    assert_eq!(f2.frame_id, 2);

    mock_driver
        .emit_screencast_frame("FRAME_3_DROPPED")
        .await
        .unwrap();
    let dropped_wait = tokio::time::timeout(Duration::from_millis(120), stream_ws.next()).await;
    assert!(
        dropped_wait.is_err(),
        "frame #3 should be dropped while 2 frames are unacknowledged in flight"
    );

    // ACK frame #1 -> frees a slot; emit frame #4 -> delivered immediately!
    stream_ws
        .send(WsMessage::Text(
            json!({ "type": "screencast.ack", "frame_id": 1 })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;

    mock_driver
        .emit_screencast_frame("FRAME_4_OK")
        .await
        .unwrap();
    let frame4_msg = tokio::time::timeout(Duration::from_secs(2), stream_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(f4_text) = frame4_msg else {
        panic!("expected text frame #4");
    };
    let f4: ScreencastFrameData = serde_json::from_str(f4_text.as_str()).unwrap();
    assert_eq!(f4.frame_id, 4);
    assert_eq!(f4.data_b64, "FRAME_4_OK");

    // 3. Put h1 into Takeover and verify PointerInputEvent & KeyInputEvent forwarding over WS.
    let (status, _) =
        uds_json::<HandSummary>(&sock, Method::POST, "/v1/hands/h1/takeover", &[], None).await;
    assert_eq!(status, StatusCode::OK);

    let pointer = PointerInputEvent::down(320.0, 240.0, MouseButton::Left);
    let key = KeyInputEvent::key_down("Enter");
    stream_ws
        .send(WsMessage::Text(
            json!({ "type": "input.mouse", "event": pointer })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    stream_ws
        .send(WsMessage::Text(
            json!({ "type": "input.keyboard", "event": key })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

    // Wait briefly for server task to dispatch both events into MockBrowserDriver.
    for _ in 0..40 {
        let ptrs = mock_driver.recorded_pointer_events().await;
        let keys = mock_driver.recorded_key_events().await;
        if !ptrs.is_empty() && !keys.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let recorded_ptrs = mock_driver.recorded_pointer_events().await;
    assert_eq!(recorded_ptrs.len(), 1);
    assert_eq!(recorded_ptrs[0].kind, PointerEventKind::Down);
    assert_eq!(recorded_ptrs[0].button, MouseButton::Left);

    let recorded_keys = mock_driver.recorded_key_events().await;
    assert!(
        recorded_keys
            .iter()
            .any(|k| k.kind == KeyEventKind::Down && k.key == "Enter")
    );

    let _ = events_ws.close(None).await;
    let _ = stream_ws.close(None).await;
    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 7. POST /v1/daemon/shutdown closes active hands & removes socket + PID files
// =============================================================================

#[tokio::test]
async fn http_shutdown_gracefully_closes_active_hands_and_removes_runtime_files() {
    let home = TempDaemonHome::new("shutdown");
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = spawn_test_daemon(&home, Arc::clone(&factory)).await;
    let sock = daemon.socket_path().to_path_buf();
    let pid_file = daemon.pid_path().to_path_buf();

    for name in ["worker-1", "worker-2"] {
        let (status, _) = uds_json::<HandSummary>(
            &sock,
            Method::POST,
            "/v1/hands",
            &[],
            Some(
                &serde_json::to_value(CreateHandRequest {
                    name: name.to_owned(),
                    enclave: "default".to_owned(),
                    url: Some("https://example.com".to_owned()),
                    engine_mode: EngineMode::Full,
                    interaction_mode: InteractionMode::Headless,
                })
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let d1 = factory.driver_for(&HandId::new("h1")).await.unwrap();
    let d2 = factory.driver_for(&HandId::new("h2")).await.unwrap();
    assert!(!d1.is_closed().await);
    assert!(!d2.is_closed().await);
    assert!(sock.exists());
    assert!(pid_file.exists());

    // Trigger graceful shutdown via REST API -> 202 Accepted
    let (status, resp) = uds_json::<ShutdownResponse>(
        &sock,
        Method::POST,
        "/v1/daemon/shutdown",
        &[],
        Some(&json!({ "force": false })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(resp.ok);
    let body = resp.data.unwrap();
    assert!(body.shutting_down);
    assert!(!body.force);

    // Wait for daemon task to finish cleanly.
    tokio::time::timeout(Duration::from_secs(5), daemon.wait())
        .await
        .expect("daemon did not shut down within 5s")
        .unwrap();

    // All active mock browser drivers closed and socket + PID files cleaned up!
    assert!(d1.is_closed().await);
    assert!(d2.is_closed().await);
    assert!(
        !sock.exists(),
        "socket file should be removed after shutdown"
    );
    assert!(
        !pid_file.exists(),
        "PID file should be removed after shutdown"
    );
}

// =============================================================================
// 8. Verified offline Ed25519 license, supervised auto-takeover & error envelopes
// =============================================================================

#[tokio::test]
async fn verified_offline_license_supervised_takeover_and_error_envelopes() {
    let home = TempDaemonHome::new("prosup");
    std::fs::create_dir_all(&home.paths.home_dir).unwrap();

    // Write a signed Pro license to `paths.license_path`.
    let sk = SigningKey::from_bytes(&[77_u8; 32]);
    let vk = sk.verifying_key();
    let claims = LicenseClaims {
        license_id: "lic_e2e_pro_01".to_owned(),
        edition: Edition::Pro,
        holder: "operator@example.com".to_owned(),
        seats: 2,
        issued_at: Utc::now() - ChronoDuration::minutes(2),
        expires_at: Some(Utc::now() + ChronoDuration::days(90)),
        allowed_features: Vec::new(),
        major_version_cap: Some(1),
    };
    let signed = SignedLicense::sign_with_key(&claims, &sk, "prod-e2e-v1").unwrap();
    std::fs::write(&home.paths.license_path, signed.to_license_text()).unwrap();

    let cfg =
        DaemonConfig::new(home.paths(), GlobalConfig::default()).with_license_verifying_key(vk);
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = DaemonServer::bind(cfg, factory).await.unwrap().spawn();
    let sock = daemon.socket_path().to_path_buf();

    // /v1/health & /v1/license reflect verified Pro edition
    let (status, health_env) =
        uds_json::<HealthResponse>(&sock, Method::GET, "/v1/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health_env.data.unwrap().edition, Edition::Pro);

    let (status, lic_env) =
        uds_json::<LicenseStatusResponse>(&sock, Method::GET, "/v1/license", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let lic = lic_env.data.unwrap();
    assert_eq!(lic.edition, Edition::Pro);
    assert!(lic.valid);
    assert_eq!(lic.license_id.as_deref(), Some("lic_e2e_pro_01"));
    assert_eq!(lic.holder.as_deref(), Some("operator@example.com"));
    assert!(
        lic.enabled_features
            .contains(&CommercialFeature::DeskAdvancedSwarmGrid)
    );

    // Unknown route -> 404 structured JSON envelope
    let (status, raw_404) =
        uds_request_raw(&sock, Method::GET, "/v1/no-such-route", &[], None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let val_404: Value = serde_json::from_slice(&raw_404).unwrap();
    assert_eq!(val_404["ok"], false);
    assert_eq!(val_404["error"]["code"], "ROUTE_NOT_FOUND");

    // Malformed JSON -> 400 structured ApiEnvelope (INVALID_CONFIG)
    let (status, raw_400) = uds_request_raw(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(b"{not valid json".to_vec()),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let bad_env: ApiEnvelope<Value> = serde_json::from_slice(&raw_400).unwrap();
    assert!(!bad_env.ok);
    assert_eq!(bad_env.error.unwrap().code, ErrorCode::InvalidConfig);

    // Eco engine rejected in MVP with 400 ENGINE_NOT_ENABLED_IN_MVP
    let (status, eco_env) = uds_json::<Value>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "eco-test".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        eco_env
            .error
            .unwrap()
            .message
            .contains("ENGINE_NOT_ENABLED_IN_MVP")
    );

    // Register supervised enclave pausing MCP navigation on `*://*/billing*`
    let mut sup_enclave = EnclaveConfig::default_for("billing-ops");
    sup_enclave.policy.mode = EnclavePolicyMode::Supervised;
    sup_enclave.policy.pause_on_urls = vec!["*://*/billing*".to_owned()];
    let (status, _) = uds_json::<EnclaveConfig>(
        &sock,
        Method::POST,
        "/v1/enclaves",
        &[],
        Some(&serde_json::to_value(&sup_enclave).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Subscribe to takeover events over /v1/events
    let ws_stream = UnixStream::connect(&sock).await.unwrap();
    let ws_req = "ws://localhost/v1/events".into_client_request().unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_stream)
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        json!({ "type": "subscribe", "topics": ["takeover"], "hand_ids": ["*"] })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;

    let mcp_headers = [
        (HEADER_SAHASRA_CALLER, "mcp"),
        (HEADER_SAHASRA_CLIENT, "codex"),
    ];
    let (status, created) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &mcp_headers,
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "sup-worker".to_owned(),
                enclave: "billing-ops".to_owned(),
                url: Some("https://app.example.com/docs".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let hid = created.data.unwrap().hand_id;

    // MCP tries to navigate into supervised billing URL -> 403 POLICY_TAKEOVER_REQUIRED + auto-pause!
    let (status, nav_denied) = uds_json::<Value>(
        &sock,
        Method::POST,
        &format!("/v1/hands/{hid}/navigate"),
        &mcp_headers,
        Some(&json!({ "url": "https://app.example.com/billing/pay" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        nav_denied
            .error
            .unwrap()
            .message
            .contains("POLICY_TAKEOVER_REQUIRED")
    );

    let (_, hand_now) =
        uds_json::<HandSummary>(&sock, Method::GET, &format!("/v1/hands/{hid}"), &[], None).await;
    let hand_now = hand_now.data.unwrap();
    assert_eq!(hand_now.state, HandState::Paused);
    assert_eq!(hand_now.interaction_mode, InteractionMode::Takeover);

    // `/v1/events` receives TakeoverRequested for `hid`
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(txt) = msg else {
        panic!("expected text frame on /v1/events");
    };
    let env: EventEnvelope = serde_json::from_str(txt.as_str()).unwrap();
    assert!(matches!(
        env.event,
        DaemonEvent::TakeoverRequested { hand_id, .. } if hand_id == hid
    ));

    let _ = ws.close(None).await;
    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}

// =============================================================================
// 9. `/v1/events` WebSocket omits `human_only` enclave events for MCP callers
// =============================================================================

#[tokio::test]
async fn events_ws_omits_human_only_enclave_events_for_mcp_subscribers() {
    let home = TempDaemonHome::new("wshuman");
    let factory = Arc::new(MockDriverFactory::new());
    let daemon = spawn_test_daemon(&home, factory).await;
    let sock = daemon.socket_path().to_path_buf();

    let mut secret_enclave = EnclaveConfig::default_for("secret-vault");
    secret_enclave.policy.mode = EnclavePolicyMode::HumanOnly;
    let (status, _) = uds_json::<EnclaveConfig>(
        &sock,
        Method::POST,
        "/v1/enclaves",
        &[],
        Some(&serde_json::to_value(&secret_enclave).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Connect `/v1/events` as an MCP subscriber.
    let ws_stream = UnixStream::connect(&sock).await.unwrap();
    let mut ws_req = "ws://localhost/v1/events".into_client_request().unwrap();
    ws_req.headers_mut().insert(
        HeaderName::from_static(HEADER_SAHASRA_CALLER),
        HeaderValue::from_static("mcp"),
    );
    let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_stream)
        .await
        .unwrap();

    // Human creates h1 in `secret-vault` (human_only), then h2 in `default`.
    let (status, _) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "private-hand".to_owned(),
                enclave: "secret-vault".to_owned(),
                url: Some("https://private.example.com".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = uds_json::<HandSummary>(
        &sock,
        Method::POST,
        "/v1/hands",
        &[],
        Some(
            &serde_json::to_value(CreateHandRequest {
                name: "public-hand".to_owned(),
                enclave: "default".to_owned(),
                url: Some("https://public.example.com".to_owned()),
                engine_mode: EngineMode::Full,
                interaction_mode: InteractionMode::Headless,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Every event delivered to the MCP subscriber must belong to h2 / `default`, never h1 / `secret-vault`.
    let mut saw_h2 = false;
    for _ in 0..10 {
        let Ok(Some(Ok(WsMessage::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(250), ws.next()).await
        else {
            break;
        };
        let env: EventEnvelope = serde_json::from_str(txt.as_str()).unwrap();
        assert_ne!(
            env.hand_id(),
            Some(&HandId::new("h1")),
            "MCP subscriber must never receive events for human_only hand h1: {env:?}"
        );
        if let DaemonEvent::AuditLogged { record } = &env.event {
            assert_ne!(record.enclave, "secret-vault");
        }
        if env.hand_id() == Some(&HandId::new("h2")) {
            saw_h2 = true;
        }
    }
    assert!(
        saw_h2,
        "MCP subscriber should still receive events for visible hand h2"
    );

    let _ = ws.close(None).await;
    daemon.trigger_shutdown();
    daemon.wait().await.unwrap();
}
