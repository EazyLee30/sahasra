//! Integration tests for Phase 4–6 control-plane APIs in `sahasrad`:
//! 1. Hand Hibernation & Wake (`POST /v1/hands/{id}/hibernate` -> `POST /v1/hands/{id}/resume`)
//!    with SQLite WAL vault checkpoint persistence.
//! 2. Cross-Engine Migration (`POST /v1/hands/{id}/migrate`) between `Eco` and `Full`.
//! 3. Workflow DAG orchestration (`POST/GET /v1/dags/runs`, `GET /v1/dags/runs/{id}`,
//!    `POST /v1/dags/runs/{id}/approve`) covering cycle detection, browser + CLI + approval pause,
//!    approval completion, and rejection.
//! 4. Multi-Cursor sync groups (`POST/GET /v1/multicursor/groups`,
//!    `POST /v1/multicursor/groups/{id}/broadcast`) with secret redaction and enclave policy checks.
//! 5. Enclave loopback proxies (`POST /v1/enclaves/{name}/proxy/start`, `GET .../status`,
//!    `POST .../stop`) verified with real TCP connections (fail-closed `502`, policy `403`,
//!    allowed `200`, and listener shutdown).
//! 6. Real Unix Domain Socket (`0600`) Phase 4–6 round-trip and graceful `POST /v1/shutdown`.
//! 7. Live Chromium `Eco <-> Full` migration and `hibernate -> resume` E2E proving real cookies
//!    and `localStorage` survive engine switch and full browser process termination.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use sahasra_core::{
    ActKind, ActRequest, ApiEnvelope, ApiErrorBody, BrowserEngine, CreateHandRequest,
    EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig, HandId, HandState,
    HandSummary, HealthResponse, InteractionMode, IsolationLevel, RoutingMode,
};
use sahasra_swarm::{DagNodeStatus, FollowerDeliveryStatus, SemanticAction, SemanticTarget};
use sahasra_vault::VaultStore;
use sahasrad::{
    AppState, CreateMultiCursorGroupRequest, DagApproveRequest, DagNodeSpecDto, DagRunRequest,
    DagRunSummary, EnclaveProxyStatus, HibernateRequest, HibernateResponse, LocalDaemonBackend,
    MigrateRequest, MigrationReport, MultiCursorBroadcastRequest, MultiCursorBroadcastSummary,
    MultiCursorFollowerSpec, MultiCursorGroupInfo, ResumeRequest, ResumeResponse,
    StartProxyRequest, build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const IO_TIMEOUT: Duration = Duration::from_secs(10);

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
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
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode ApiEnvelope for {uri} (HTTP {status}): {err}; body={}",
            String::from_utf8_lossy(&bytes)
        ))
    })?;
    Ok((status, envelope))
}

async fn send_raw<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    raw_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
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
    let raw_text = String::from_utf8_lossy(&bytes).into_owned();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode ApiEnvelope for {uri} (HTTP {status}): {err}; body={raw_text}"
        ))
    })?;
    Ok((status, envelope, raw_text))
}

fn require_ok<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<T> {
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

fn require_err<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<ApiErrorBody> {
    if envelope.ok {
        return Err(fail(format!("{context}: expected ok=false")));
    }
    if envelope.data.is_some() {
        return Err(fail(format!("{context}: expected data=None when ok=false")));
    }
    envelope
        .error
        .ok_or_else(|| fail(format!("{context}: expected error=Some(_)")))
}

fn portable_echo_command(token: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/C".to_owned(), format!("echo {token}")]
    } else {
        vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            format!("printf '%s' '{token}'"),
        ]
    }
}

fn dag_browser_node(id: &str, url: &str, depends_on: Vec<&str>) -> DagNodeSpecDto {
    DagNodeSpecDto {
        id: id.to_owned(),
        name: None,
        kind: "browser".to_owned(),
        enclave: None,
        url: Some(url.to_owned()),
        actions: vec![ActKind::WaitMs { ms: 1 }],
        command: Vec::new(),
        env: BTreeMap::new(),
        prompt: None,
        required_reviewers: 0,
        depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
        timeout_ms: Some(10_000),
        retry_max: 0,
    }
}

fn dag_cli_node(id: &str, command: Vec<String>, depends_on: Vec<&str>) -> DagNodeSpecDto {
    DagNodeSpecDto {
        id: id.to_owned(),
        name: None,
        kind: "cli".to_owned(),
        enclave: None,
        url: None,
        actions: Vec::new(),
        command,
        env: BTreeMap::new(),
        prompt: None,
        required_reviewers: 0,
        depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
        timeout_ms: Some(10_000),
        retry_max: 0,
    }
}

fn dag_approval_node(id: &str, prompt: &str, depends_on: Vec<&str>) -> DagNodeSpecDto {
    DagNodeSpecDto {
        id: id.to_owned(),
        name: None,
        kind: "approval".to_owned(),
        enclave: None,
        url: None,
        actions: Vec::new(),
        command: Vec::new(),
        env: BTreeMap::new(),
        prompt: Some(prompt.to_owned()),
        required_reviewers: 1,
        depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
        timeout_ms: None,
        retry_max: 0,
    }
}

async fn send_proxy_http_request(proxy_addr: &str, raw_request: &str) -> TestResult<String> {
    let mut stream = timeout(IO_TIMEOUT, TcpStream::connect(proxy_addr)).await??;
    timeout(IO_TIMEOUT, stream.write_all(raw_request.as_bytes())).await??;
    let mut response = Vec::new();
    let _ = timeout(IO_TIMEOUT, stream.read_to_end(&mut response)).await??;
    Ok(String::from_utf8_lossy(&response).into_owned())
}

struct MockHttpTarget {
    addr: SocketAddr,
    shutdown: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl MockHttpTarget {
    async fn start(body: &'static str) -> TestResult<Self> {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
        let addr = listener.local_addr()?;
        let shutdown = CancellationToken::new();
        let loop_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            loop {
                tokio::select! {
                    () = loop_shutdown.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else {
                            break;
                        };
                        let payload = reply.clone();
                        tokio::spawn(async move {
                            let mut req_buf = [0_u8; 4096];
                            let _ = stream.read(&mut req_buf).await;
                            let _ = stream.write_all(payload.as_bytes()).await;
                            let _ = stream.shutdown().await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            addr,
            shutdown,
            task: Some(task),
        })
    }

    async fn stop(mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            let _ = timeout(Duration::from_secs(2), task).await;
        }
    }
}

impl Drop for MockHttpTarget {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ============================================================================
// 1. Hibernate & Wake with SQLite WAL Vault Checkpoint Persistence
// ============================================================================

async fn assert_hibernated_state_and_vault(
    router: &Router,
    vault_path: &Path,
    target_url: &str,
) -> TestResult {
    let (status, get_hib_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_raw(router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let hibernated = require_ok(get_hib_env, "GET hibernated hand")?;
    assert_eq!(hibernated.state, HandState::Hibernated);
    assert_eq!(hibernated.rss_mb, 0);
    assert_eq!(hibernated.pid, None);

    let (status, health_hib_env, _): (StatusCode, ApiEnvelope<HealthResponse>, String) =
        send_raw(router, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    let health_hib = require_ok(health_hib_env, "health while hibernated")?;
    assert_eq!(health_hib.active_hands, 0);
    assert_eq!(health_hib.total_rss_mb, 0);

    let vault = VaultStore::open(vault_path).await?;
    assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");
    let ckpt = vault
        .load_checkpoint(&HandId::new("h1"))
        .await?
        .ok_or_else(|| fail("expected SessionCheckpoint persisted in SQLite WAL vault"))?;
    assert_eq!(ckpt.url, target_url);
    assert!(ckpt.metadata.to_string().contains("hibernate"));
    vault.close().await;

    let act_req = ActRequest {
        actions: vec![ActKind::Key {
            key: "Enter".to_owned(),
        }],
    };
    let (status, blocked_act): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(router, Method::POST, "/v1/hands/h1/act", Some(&act_req)).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        require_err(blocked_act, "act while hibernated")?.code,
        ErrorCode::InvalidStateTransition
    );
    Ok(())
}

#[tokio::test]
async fn rest_hibernate_and_wake_persists_vault_checkpoint() -> TestResult {
    let dir = tempfile::tempdir()?;
    let vault_path = dir.path().join("hibernate-vault.db");
    let backend = LocalDaemonBackend::open_with_vault(
        GlobalConfig::default(),
        "/tmp/sahasrad-hibernate-test.sock",
        &vault_path,
    )
    .await?;
    let router = build_router(AppState::from_local(backend));

    let target_url = "https://app.example.com/session";
    let create_req = CreateHandRequest {
        name: "hibernator".to_owned(),
        enclave: "default".to_owned(),
        url: Some(target_url.to_owned()),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, created_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_json(&router, Method::POST, "/v1/hands", Some(&create_req)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let created = require_ok(created_env, "POST /v1/hands")?;
    assert_eq!(created.hand_id, HandId::new("h1"));
    assert_eq!(created.state, HandState::Running);

    let (status, health_before_env, _): (StatusCode, ApiEnvelope<HealthResponse>, String) =
        send_raw(&router, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        require_ok(health_before_env, "health before hibernate")?.active_hands,
        1
    );

    let hib_req = HibernateRequest {
        reason: Some("idle memory reclaim".to_owned()),
    };
    let (status, hib_env): (StatusCode, ApiEnvelope<HibernateResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/hibernate",
        Some(&hib_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let hib = require_ok(hib_env, "POST /v1/hands/h1/hibernate")?;
    assert_eq!(hib.hand_id, HandId::new("h1"));
    assert_eq!(hib.previous_state, HandState::Running);
    assert_eq!(hib.state, HandState::Hibernated);
    assert_eq!(hib.child_processes, 0);
    assert_eq!(hib.rss_mb, 0);
    assert!(hib.checkpoint_saved);
    assert_eq!(hib.url.as_deref(), Some(target_url));

    assert_hibernated_state_and_vault(&router, &vault_path, target_url).await?;

    let resume_req = ResumeRequest {
        human_note: Some("wake from vault".to_owned()),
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
    let woke = require_ok(resume_env, "POST /v1/hands/h1/resume")?;
    assert_eq!(woke.previous_state, HandState::Hibernated);
    assert_eq!(woke.state, HandState::Running);
    assert!(woke.restored_from_checkpoint);
    assert!(!woke.agent_queue_frozen);
    assert_eq!(woke.human_note.as_deref(), Some("wake from vault"));

    let (status, woke_hand_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let woke_hand = require_ok(woke_hand_env, "GET woken hand")?;
    assert_eq!(woke_hand.state, HandState::Running);
    assert!(woke_hand.pid.is_some());
    assert!(woke_hand.rss_mb > 0);
    assert_eq!(woke_hand.url.as_deref(), Some(target_url));

    let (status, health_after_env, _): (StatusCode, ApiEnvelope<HealthResponse>, String) =
        send_raw(&router, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        require_ok(health_after_env, "health after wake")?.active_hands,
        1
    );

    Ok(())
}

// ============================================================================
// 2. Engine Migration (Eco <-> Full)
// ============================================================================

#[tokio::test]
async fn rest_engine_migration_eco_and_full_roundtrip() -> TestResult {
    let router = build_router(AppState::local_default(
        GlobalConfig::default(),
        "/tmp/sahasrad-migrate-test.sock",
    ));

    let url = "https://migrate.example.com/workspace";
    let create_req = CreateHandRequest {
        name: "migrator".to_owned(),
        enclave: "default".to_owned(),
        url: Some(url.to_owned()),
        engine_mode: EngineMode::Eco,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, created_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_json(&router, Method::POST, "/v1/hands", Some(&create_req)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let created = require_ok(created_env, "create Eco hand")?;
    assert_eq!(created.engine_mode, EngineMode::Eco);
    assert_eq!(created.engine, BrowserEngine::Obscura);

    let to_full_req = MigrateRequest {
        target_mode: EngineMode::Full,
        target_engine: None,
        reason: Some("escalate for interactive takeover".to_owned()),
    };
    let (status, to_full_env): (StatusCode, ApiEnvelope<MigrationReport>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/migrate",
        Some(&to_full_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let to_full = require_ok(to_full_env, "migrate Eco -> Full")?;
    assert_eq!(to_full.hand_id, HandId::new("h1"));
    assert_eq!(to_full.from_mode, EngineMode::Eco);
    assert_eq!(to_full.to_mode, EngineMode::Full);
    assert_eq!(to_full.from_engine, BrowserEngine::Obscura);
    assert_eq!(to_full.to_engine, BrowserEngine::Chromium);
    assert_eq!(to_full.url.as_deref(), Some(url));
    assert!(to_full.url_preserved);
    assert_eq!(to_full.cookies_migrated, to_full.cookies_total);
    assert_eq!(to_full.local_storage_migrated, to_full.local_storage_total);
    assert!(!to_full.dom_state_preserved);
    assert!(to_full.duration_ms < 5_000);

    let (status, after_full_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let after_full = require_ok(after_full_env, "GET after Eco -> Full")?;
    assert_eq!(after_full.engine_mode, EngineMode::Full);
    assert_eq!(after_full.engine, BrowserEngine::Chromium);

    let to_eco_req = MigrateRequest {
        target_mode: EngineMode::Eco,
        target_engine: None,
        reason: Some("reclaim RAM".to_owned()),
    };
    let (status, to_eco_env): (StatusCode, ApiEnvelope<MigrationReport>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/migrate",
        Some(&to_eco_req),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let to_eco = require_ok(to_eco_env, "migrate Full -> Eco")?;
    assert_eq!(to_eco.from_mode, EngineMode::Full);
    assert_eq!(to_eco.to_mode, EngineMode::Eco);
    assert_eq!(to_eco.from_engine, BrowserEngine::Chromium);
    assert_eq!(to_eco.to_engine, BrowserEngine::Obscura);
    assert!(to_eco.url_preserved);

    let (status, after_eco_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_raw(&router, Method::GET, "/v1/hands/h1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let after_eco = require_ok(after_eco_env, "GET after Full -> Eco")?;
    assert_eq!(after_eco.engine_mode, EngineMode::Eco);
    assert_eq!(after_eco.engine, BrowserEngine::Obscura);

    let (status, _): (StatusCode, ApiEnvelope<HibernateResponse>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/hibernate",
        Some(&HibernateRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (status, bad_mig): (StatusCode, ApiEnvelope<serde_json::Value>) = send_json(
        &router,
        Method::POST,
        "/v1/hands/h1/migrate",
        Some(&to_full_req),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        require_err(bad_mig, "migrate while hibernated")?.code,
        ErrorCode::InvalidStateTransition
    );

    Ok(())
}

// ============================================================================
// 3. Workflow DAGs (Cycle Rejection, Browser + CLI + Approval Gate, Rejection)
// ============================================================================

#[tokio::test]
async fn rest_workflow_dag_browser_cli_approval_and_completion() -> TestResult {
    let router = build_router(AppState::local_default(
        GlobalConfig::default(),
        "/tmp/sahasrad-dag-approve-test.sock",
    ));

    let workflow_req = DagRunRequest {
        name: "release-pipeline".to_owned(),
        concurrency: 2,
        enclave: Some("default".to_owned()),
        nodes: vec![
            dag_browser_node("fetch", "https://example.com/build", vec![]),
            dag_cli_node("verify", portable_echo_command("dag-cli-ok"), vec!["fetch"]),
            dag_approval_node("gate", "Approve production publish", vec!["verify"]),
            dag_browser_node("publish", "https://example.com/published", vec!["gate"]),
        ],
    };
    let (status, start_env): (StatusCode, ApiEnvelope<DagRunSummary>) =
        send_json(&router, Method::POST, "/v1/dags/runs", Some(&workflow_req)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let paused = require_ok(start_env, "POST /v1/dags/runs")?;
    assert_eq!(paused.state, "paused_for_approval");
    assert_eq!(paused.pending_gates, vec!["gate".to_owned()]);
    assert_eq!(paused.total_nodes, 4);
    assert_eq!(paused.completed_nodes, 2);

    let cli_node = paused
        .nodes
        .iter()
        .find(|n| n.node_id == "verify")
        .ok_or_else(|| fail("missing verify CLI node in DAG summary"))?;
    assert_eq!(cli_node.status, DagNodeStatus::Succeeded);
    assert!(
        cli_node
            .output
            .as_deref()
            .is_some_and(|out| out.contains("dag-cli-ok")),
        "expected CLI output to contain `dag-cli-ok`, got {:?}",
        cli_node.output
    );

    let (status, list_env, _): (StatusCode, ApiEnvelope<Vec<DagRunSummary>>, String) =
        send_raw(&router, Method::GET, "/v1/dags/runs", None).await?;
    assert_eq!(status, StatusCode::OK);
    let listed = require_ok(list_env, "GET /v1/dags/runs")?;
    assert!(listed.iter().any(|run| run.run_id == paused.run_id));

    let get_uri = format!("/v1/dags/runs/{}", paused.run_id);
    let (status, fetched_env, _): (StatusCode, ApiEnvelope<DagRunSummary>, String) =
        send_raw(&router, Method::GET, &get_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        require_ok(fetched_env, "GET /v1/dags/runs/{id}")?.state,
        "paused_for_approval"
    );

    let approve_uri = format!("/v1/dags/runs/{}/approve", paused.run_id);
    let approve_req = DagApproveRequest {
        node_id: "gate".to_owned(),
        approved: true,
        reviewer: Some("ops-lead".to_owned()),
        note: Some("approved for release".to_owned()),
    };
    let (status, approved_env): (StatusCode, ApiEnvelope<DagRunSummary>) =
        send_json(&router, Method::POST, &approve_uri, Some(&approve_req)).await?;
    assert_eq!(status, StatusCode::OK);
    let completed = require_ok(approved_env, "POST /v1/dags/runs/{id}/approve")?;
    assert_eq!(completed.state, "completed");
    assert!(completed.pending_gates.is_empty());
    assert_eq!(completed.completed_nodes, 4);
    assert!(
        completed
            .nodes
            .iter()
            .all(|node| node.status == DagNodeStatus::Succeeded)
    );

    Ok(())
}

#[tokio::test]
async fn rest_workflow_dag_cycle_and_gate_rejection() -> TestResult {
    let router = build_router(AppState::local_default(
        GlobalConfig::default(),
        "/tmp/sahasrad-dag-reject-test.sock",
    ));

    // Cycle detection -> 400 INVALID_CONFIG
    let cyclic_req = DagRunRequest {
        name: "cyclic-dag".to_owned(),
        concurrency: 2,
        enclave: Some("default".to_owned()),
        nodes: vec![
            dag_browser_node("a", "https://example.com/a", vec!["b"]),
            dag_browser_node("b", "https://example.com/b", vec!["a"]),
        ],
    };
    let (status, cyc_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_json(&router, Method::POST, "/v1/dags/runs", Some(&cyclic_req)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        require_err(cyc_env, "cyclic DAG")?.code,
        ErrorCode::InvalidConfig
    );

    // Rejecting an approval gate transitions run to state == "rejected"
    let reject_dag = DagRunRequest {
        name: "reject-pipeline".to_owned(),
        concurrency: 1,
        enclave: Some("default".to_owned()),
        nodes: vec![
            dag_browser_node("prep", "https://example.com/prep", vec![]),
            dag_approval_node("review", "Approve risky action", vec!["prep"]),
            dag_browser_node("after", "https://example.com/after", vec!["review"]),
        ],
    };
    let (status, rej_start_env): (StatusCode, ApiEnvelope<DagRunSummary>) =
        send_json(&router, Method::POST, "/v1/dags/runs", Some(&reject_dag)).await?;
    assert_eq!(status, StatusCode::CREATED);
    let rej_paused = require_ok(rej_start_env, "start reject DAG")?;
    assert_eq!(rej_paused.state, "paused_for_approval");

    let rej_uri = format!("/v1/dags/runs/{}/approve", rej_paused.run_id);
    let rej_req = DagApproveRequest {
        node_id: "review".to_owned(),
        approved: false,
        reviewer: Some("sec-lead".to_owned()),
        note: Some("policy hold".to_owned()),
    };
    let (status, rejected_env): (StatusCode, ApiEnvelope<DagRunSummary>) =
        send_json(&router, Method::POST, &rej_uri, Some(&rej_req)).await?;
    assert_eq!(status, StatusCode::OK);
    let rejected = require_ok(rejected_env, "reject DAG gate")?;
    assert_eq!(rejected.state, "rejected");
    assert_eq!(rejected.rejected_gate.as_deref(), Some("review"));
    assert!(
        rejected
            .rejection_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("policy hold"))
    );

    Ok(())
}

// ============================================================================
// 4. Multi-Cursor Broadcast, Secret Redaction & Enclave Policy Enforcement
// ============================================================================

async fn build_multicursor_test_router() -> TestResult<Router> {
    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-multicursor-test.sock",
    );

    let mut allowed_enc = EnclaveConfig::default_for("mc-allowed");
    allowed_enc.policy.mode = EnclavePolicyMode::Autonomous;
    allowed_enc.policy.allow_multi_cursor = true;
    backend.register_enclave(allowed_enc).await?;

    let mut human_only_enc = EnclaveConfig::default_for("mc-human-only");
    human_only_enc.policy.mode = EnclavePolicyMode::HumanOnly;
    human_only_enc.policy.allow_multi_cursor = false;
    backend.register_enclave(human_only_enc).await?;

    let mut disabled_enc = EnclaveConfig::default_for("mc-disabled");
    disabled_enc.policy.mode = EnclavePolicyMode::Autonomous;
    disabled_enc.policy.allow_multi_cursor = false;
    backend.register_enclave(disabled_enc).await?;

    Ok(build_router(AppState::from_local(backend)))
}

async fn assert_multicursor_enclave_denials(router: &Router) -> TestResult {
    for denied_enclave in ["mc-human-only", "mc-disabled"] {
        let denied_req = CreateMultiCursorGroupRequest {
            group_id: Some(format!("deny-{denied_enclave}")),
            leader: HandId::new("h1"),
            followers: vec![MultiCursorFollowerSpec {
                hand_id: HandId::new("h4"),
                enclave: Some(denied_enclave.to_owned()),
                vars: BTreeMap::new(),
                secrets: BTreeMap::new(),
            }],
            jitter_min_ms: 0,
            jitter_max_ms: 0,
        };
        let (status, deny_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_json(
            router,
            Method::POST,
            "/v1/multicursor/groups",
            Some(&denied_req),
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            require_err(deny_env, denied_enclave)?.code,
            ErrorCode::PolicyDenied
        );
    }
    Ok(())
}

#[tokio::test]
async fn rest_multicursor_secret_redaction_and_enclave_policy() -> TestResult {
    let router = build_multicursor_test_router().await?;

    let follower_1 = MultiCursorFollowerSpec {
        hand_id: HandId::new("h2"),
        enclave: Some("mc-allowed".to_owned()),
        vars: BTreeMap::from([("email".to_owned(), "alice@example.com".to_owned())]),
        secrets: BTreeMap::from([
            ("totp".to_owned(), "TOTP-441122".to_owned()),
            ("password".to_owned(), "PW-ALICE-SECRET".to_owned()),
        ]),
    };
    let follower_2 = MultiCursorFollowerSpec {
        hand_id: HandId::new("h3"),
        enclave: Some("mc-allowed".to_owned()),
        vars: BTreeMap::from([("email".to_owned(), "bob@example.com".to_owned())]),
        secrets: BTreeMap::from([
            ("totp".to_owned(), "TOTP-778899".to_owned()),
            ("password".to_owned(), "PW-BOB-SECRET".to_owned()),
        ]),
    };
    assert!(!format!("{follower_1:?}").contains("PW-ALICE-SECRET"));
    assert!(!format!("{follower_1:?}").contains("TOTP-441122"));

    let create_req = CreateMultiCursorGroupRequest {
        group_id: Some("sync-login".to_owned()),
        leader: HandId::new("h1"),
        followers: vec![follower_1, follower_2],
        jitter_min_ms: 10,
        jitter_max_ms: 40,
    };
    let (status, grp_env): (StatusCode, ApiEnvelope<MultiCursorGroupInfo>) = send_json(
        &router,
        Method::POST,
        "/v1/multicursor/groups",
        Some(&create_req),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let grp = require_ok(grp_env, "POST /v1/multicursor/groups")?;
    assert_eq!(grp.group_id, "sync-login");
    assert_eq!(grp.leader, HandId::new("h1"));
    assert_eq!(grp.followers.len(), 2);

    let (status, list_env, _): (StatusCode, ApiEnvelope<Vec<MultiCursorGroupInfo>>, String) =
        send_raw(&router, Method::GET, "/v1/multicursor/groups", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        require_ok(list_env, "GET /v1/multicursor/groups")?
            .iter()
            .any(|g| g.group_id == "sync-login")
    );

    let broadcast_req = MultiCursorBroadcastRequest {
        action: SemanticAction::Type {
            target: SemanticTarget::by_role_name("textbox", "Credentials"),
            text_template: "{{email}} / {{totp}} / {{password}} / {{pin}}".to_owned(),
            submit: true,
        },
        extra_vars: BTreeMap::new(),
        extra_secrets: BTreeMap::from([("pin".to_owned(), "PIN-998877".to_owned())]),
    };
    assert!(!format!("{broadcast_req:?}").contains("PIN-998877"));

    let raw_req_json = serde_json::to_string(&broadcast_req)?;
    let (status, bcast_env, raw_resp_json): (
        StatusCode,
        ApiEnvelope<MultiCursorBroadcastSummary>,
        String,
    ) = send_raw(
        &router,
        Method::POST,
        "/v1/multicursor/groups/sync-login/broadcast",
        Some(&raw_req_json),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let summary = require_ok(bcast_env, "POST /v1/multicursor/groups/{id}/broadcast")?;
    assert_eq!(summary.delivered, 2);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.deliveries.len(), 2);

    for secret in [
        "TOTP-441122",
        "PW-ALICE-SECRET",
        "TOTP-778899",
        "PW-BOB-SECRET",
        "PIN-998877",
    ] {
        assert!(
            !raw_resp_json.contains(secret),
            "raw secret `{secret}` leaked in broadcast HTTP response: {raw_resp_json}"
        );
    }

    for delivery in &summary.deliveries {
        assert_eq!(delivery.status, FollowerDeliveryStatus::Delivered);
        let text = delivery
            .redacted_summary
            .as_deref()
            .ok_or_else(|| fail("missing redacted_summary on delivered follower"))?;
        assert!(text.contains("[REDACTED]"));
        assert!((10..=40).contains(&delivery.jitter_ms));
    }

    assert_multicursor_enclave_denials(&router).await?;
    Ok(())
}

// ============================================================================
// 5. Enclave Proxy Live TCP Test (Fail-Closed 502, Deny 403, Allow 200, Stop)
// ============================================================================

async fn exercise_fail_closed_proxy(router: &Router) -> TestResult {
    let (status, start_closed_env): (StatusCode, ApiEnvelope<EnclaveProxyStatus>) = send_json(
        router,
        Method::POST,
        "/v1/enclaves/proxy-closed/proxy/start",
        Some(&StartProxyRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let closed_status = require_ok(start_closed_env, "start proxy-closed")?;
    assert!(closed_status.running);
    assert_eq!(closed_status.routing_mode, RoutingMode::Proxy);
    assert!(closed_status.fail_closed);
    let closed_addr = closed_status
        .listen_addr
        .ok_or_else(|| fail("missing listen_addr for running proxy-closed"))?;

    let resp_502 = send_proxy_http_request(
        &closed_addr,
        "GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert!(
        resp_502.starts_with("HTTP/1.1 502"),
        "expected fail-closed 502 response, got: {resp_502}"
    );

    let (status, closed_stat_env, _): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, String) =
        send_raw(
            router,
            Method::GET,
            "/v1/enclaves/proxy-closed/proxy/status",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let closed_stat = require_ok(closed_stat_env, "status proxy-closed")?;
    assert!(closed_stat.running);
    assert!(closed_stat.requests_blocked >= 1);
    assert!(closed_stat.fail_closed_blocks >= 1);
    assert_eq!(closed_stat.requests_allowed, 0);

    let (status, stop_closed_env, _): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, String) =
        send_raw(
            router,
            Method::POST,
            "/v1/enclaves/proxy-closed/proxy/stop",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let stopped_closed = require_ok(stop_closed_env, "stop proxy-closed")?;
    assert!(!stopped_closed.running);
    assert!(stopped_closed.listen_addr.is_none());
    assert!(TcpStream::connect(&closed_addr).await.is_err());
    Ok(())
}

async fn exercise_direct_proxy_with_target(router: &Router) -> TestResult {
    let target = MockHttpTarget::start("hello-from-local").await?;
    let (status, start_direct_env): (StatusCode, ApiEnvelope<EnclaveProxyStatus>) = send_json(
        router,
        Method::POST,
        "/v1/enclaves/proxy-direct/proxy/start",
        Some(&StartProxyRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let direct_status = require_ok(start_direct_env, "start proxy-direct")?;
    assert!(direct_status.running);
    assert_eq!(direct_status.routing_mode, RoutingMode::Direct);
    let direct_addr = direct_status
        .listen_addr
        .ok_or_else(|| fail("missing listen_addr for running proxy-direct"))?;

    let resp_403 = send_proxy_http_request(
        &direct_addr,
        "GET http://blocked.example.test/exfil HTTP/1.1\r\nHost: blocked.example.test\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert!(
        resp_403.starts_with("HTTP/1.1 403"),
        "expected deny-rule 403 response, got: {resp_403}"
    );

    let ok_req = format!(
        "GET http://{}/ping HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        target.addr, target.addr
    );
    let resp_200 = send_proxy_http_request(&direct_addr, &ok_req).await?;
    assert!(
        resp_200.starts_with("HTTP/1.1 200") && resp_200.contains("hello-from-local"),
        "expected allowed 200 response with local body, got: {resp_200}"
    );

    let (status, direct_stat_env, _): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, String) =
        send_raw(
            router,
            Method::GET,
            "/v1/enclaves/proxy-direct/proxy/status",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let direct_stat = require_ok(direct_stat_env, "status proxy-direct")?;
    assert!(direct_stat.running);
    assert!(direct_stat.requests_blocked >= 1);
    assert!(direct_stat.requests_allowed >= 1);

    let (status, stop_direct_env, _): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, String) =
        send_raw(
            router,
            Method::POST,
            "/v1/enclaves/proxy-direct/proxy/stop",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let stopped_direct = require_ok(stop_direct_env, "stop proxy-direct")?;
    assert!(!stopped_direct.running);
    assert!(stopped_direct.listen_addr.is_none());
    assert!(TcpStream::connect(&direct_addr).await.is_err());

    target.stop().await;
    Ok(())
}

#[tokio::test]
async fn rest_enclave_proxy_live_tcp_block_allow_and_stop() -> TestResult {
    let backend = LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/sahasrad-proxy-test.sock");

    let mut fail_closed_enc = EnclaveConfig::default_for("proxy-closed");
    fail_closed_enc.network.isolation_level = IsolationLevel::L2;
    fail_closed_enc.network.routing_mode = RoutingMode::Proxy;
    fail_closed_enc.network.upstream_proxy_ref = None;
    backend
        .net_guard()
        .insert_enclave_unchecked(fail_closed_enc)
        .await;

    let mut direct_enc = EnclaveConfig::default_for("proxy-direct");
    direct_enc.network.routing_mode = RoutingMode::Direct;
    direct_enc.network.deny_domains = vec!["blocked.example.test".to_owned()];
    backend.register_enclave(direct_enc).await?;

    let router = build_router(AppState::from_local(backend));
    exercise_fail_closed_proxy(&router).await?;
    exercise_direct_proxy_with_target(&router).await?;
    Ok(())
}

// ============================================================================
// 6 & 7. Real Unix Domain Socket Control Plane, Graceful Shutdown & Live Chrome
// ============================================================================

#[cfg(unix)]
mod unix_e2e {
    use std::collections::BTreeMap;
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{Method, Request, StatusCode, header};
    use axum::response::Html;
    use axum::routing::get;
    use http_body_util::{BodyExt as _, Full};
    use hyper_util::rt::TokioIo;
    use sahasra_core::{
        ActKind, ActRequest, ActResponse, ApiEnvelope, BrowserEngine, CreateHandRequest,
        EnclaveConfig, EnclavePolicyMode, EngineMode, GlobalConfig, HandId, HandState, HandSummary,
        HealthResponse, InteractionMode, SnapshotMode, SnapshotRequest, SnapshotResponse,
    };
    use sahasra_runtime::discover_chromium;
    use sahasra_swarm::{FollowerDeliveryStatus, SemanticAction, SemanticTarget};
    use sahasra_vault::VaultStore;
    use sahasrad::{
        AppState, ControlPlaneBackend, CreateMultiCursorGroupRequest, DagApproveRequest,
        DagRunRequest, DagRunSummary, EnclaveProxyStatus, HibernateRequest, HibernateResponse,
        ListenTarget, LiveChromiumBackend, LocalDaemonBackend, MigrateRequest, MigrationReport,
        MultiCursorBroadcastRequest, MultiCursorBroadcastSummary, MultiCursorFollowerSpec,
        MultiCursorGroupInfo, NavigateAction, NavigateRequest, NavigateResponse, ResumeRequest,
        ResumeResponse, ShutdownRequest, ShutdownResponse, StartProxyRequest, build_router,
    };
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use tokio::net::{TcpListener, TcpStream, UnixStream};
    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};
    use tokio_util::sync::CancellationToken;

    use super::{TestResult, dag_approval_node, dag_browser_node, fail, require_ok};

    const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
    const UDS_IO_TIMEOUT: Duration = Duration::from_secs(30);
    const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
    const PROCESS_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

    const STATE_FIXTURE_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Live Phase456 State</title>
</head>
<body>
  <main>
    <h1>Sahasra Phase 4-6 State Fixture</h1>
    <div id="probe" role="status">Clean Page</div>
  </main>
</body>
</html>"#;

    fn chrome_required() -> bool {
        std::env::var(CHROME_REQUIRED_ENV).ok().as_deref() == Some("1")
    }

    fn process_is_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    async fn wait_for_pid_exit(pid: u32, max_wait: Duration) -> bool {
        let deadline = Instant::now() + max_wait;
        loop {
            if !process_is_alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(Duration::from_millis(25)).await;
        }
    }

    async fn send_uds_raw<Resp: DeserializeOwned>(
        socket_path: &Path,
        method: Method,
        uri: &str,
        json_body: Option<&str>,
    ) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
        let stream = timeout(UDS_IO_TIMEOUT, UnixStream::connect(socket_path)).await??;
        let (mut sender, conn) = timeout(
            UDS_IO_TIMEOUT,
            hyper::client::conn::http1::handshake(TokioIo::new(stream)),
        )
        .await??;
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
        let resp = timeout(UDS_IO_TIMEOUT, sender.send_request(req)).await??;
        let status = resp.status();
        let bytes = timeout(UDS_IO_TIMEOUT, resp.into_body().collect())
            .await??
            .to_bytes();

        drop(sender);
        let _ = timeout(UDS_IO_TIMEOUT, conn_task).await;

        let raw_text = String::from_utf8_lossy(&bytes).into_owned();
        let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
            fail(format!(
                "failed to decode UDS ApiEnvelope for {uri} (HTTP {status}): {err}; body={raw_text}"
            ))
        })?;
        Ok((status, envelope, raw_text))
    }

    async fn send_uds_json<Req: Serialize, Resp: DeserializeOwned>(
        socket_path: &Path,
        method: Method,
        uri: &str,
        payload: &Req,
    ) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
        let body = serde_json::to_string(payload)?;
        send_uds_raw(socket_path, method, uri, Some(&body)).await
    }

    async fn wait_for_uds_health(socket_path: &Path) -> TestResult<HealthResponse> {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if let Ok((StatusCode::OK, env, _)) =
                send_uds_raw::<HealthResponse>(socket_path, Method::GET, "/v1/health", None).await
                && let Ok(health) = require_ok(env, "wait_for_uds_health")
            {
                return Ok(health);
            }
            if Instant::now() >= deadline {
                return Err(fail(format!(
                    "timed out waiting for UDS server health on `{}`",
                    socket_path.display()
                )));
            }
            sleep(Duration::from_millis(25)).await;
        }
    }

    struct StateFixtureServer {
        state_url: String,
        shutdown: CancellationToken,
        task: Option<JoinHandle<()>>,
    }

    impl StateFixtureServer {
        async fn start() -> TestResult<Self> {
            let router = Router::new().route("/state", get(|| async { Html(STATE_FIXTURE_HTML) }));
            let listener =
                TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
            let local_addr = listener.local_addr()?;
            let shutdown = CancellationToken::new();
            let server_shutdown = shutdown.clone();
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(server_shutdown.cancelled_owned())
                    .await;
            });
            Ok(Self {
                state_url: format!("http://{local_addr}/state"),
                shutdown,
                task: Some(task),
            })
        }

        async fn stop(mut self) {
            self.shutdown.cancel();
            if let Some(task) = self.task.take() {
                let _ = timeout(Duration::from_secs(2), task).await;
            }
        }
    }

    impl Drop for StateFixtureServer {
        fn drop(&mut self) {
            self.shutdown.cancel();
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    async fn probe_live_cookie_and_storage(
        socket_path: &Path,
        hand_id: &str,
        tag: &str,
    ) -> TestResult<String> {
        let act_uri = format!("/v1/hands/{hand_id}/act");
        let eval_req = ActRequest {
            actions: vec![ActKind::Eval {
                expression: format!(
                    "document.title = '{tag}|CK:' + document.cookie + '|LS:' + (window.localStorage.getItem('sahasra_key') || 'missing')"
                ),
            }],
        };
        let (status, act_env, _): (StatusCode, ApiEnvelope<ActResponse>, String) =
            send_uds_json(socket_path, Method::POST, &act_uri, &eval_req).await?;
        assert_eq!(status, StatusCode::OK);
        let _ = require_ok(act_env, "probe eval act")?;

        let snap_uri = format!("/v1/hands/{hand_id}/snapshot");
        let snap_req = SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        };
        let (status, snap_env, _): (StatusCode, ApiEnvelope<SnapshotResponse>, String) =
            send_uds_json(socket_path, Method::POST, &snap_uri, &snap_req).await?;
        assert_eq!(status, StatusCode::OK);
        let snap = require_ok(snap_env, "probe full snapshot")?;
        Ok(snap.title)
    }

    async fn exercise_uds_migrate_hibernate_wake(socket_path: &Path) -> TestResult {
        let create_req = CreateHandRequest {
            name: "uds-hand".to_owned(),
            enclave: "default".to_owned(),
            url: Some("https://uds.example.com/app".to_owned()),
            engine_mode: EngineMode::Eco,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        };
        let (status, create_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_json(socket_path, Method::POST, "/v1/hands", &create_req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let _ = require_ok(create_env, "UDS create hand")?;

        let mig_req = MigrateRequest {
            target_mode: EngineMode::Full,
            target_engine: None,
            reason: Some("uds upgrade".to_owned()),
        };
        let (status, mig_env, _): (StatusCode, ApiEnvelope<MigrationReport>, String) =
            send_uds_json(socket_path, Method::POST, "/v1/hands/h1/migrate", &mig_req).await?;
        assert_eq!(status, StatusCode::OK);
        let mig = require_ok(mig_env, "UDS migrate hand")?;
        assert_eq!(mig.to_mode, EngineMode::Full);
        assert!(mig.url_preserved);

        let (status, hib_env, _): (StatusCode, ApiEnvelope<HibernateResponse>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                "/v1/hands/h1/hibernate",
                &HibernateRequest::default(),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let hib = require_ok(hib_env, "UDS hibernate hand")?;
        assert_eq!(hib.state, HandState::Hibernated);
        assert!(hib.checkpoint_saved);

        let (status, res_env, _): (StatusCode, ApiEnvelope<ResumeResponse>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                "/v1/hands/h1/resume",
                &ResumeRequest::default(),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let woke = require_ok(res_env, "UDS resume hand")?;
        assert_eq!(woke.state, HandState::Running);
        assert!(woke.restored_from_checkpoint);
        Ok(())
    }

    async fn exercise_uds_dag_multicursor_proxy(socket_path: &Path) -> TestResult<String> {
        let dag_req = DagRunRequest {
            name: "uds-dag".to_owned(),
            concurrency: 2,
            enclave: Some("default".to_owned()),
            nodes: vec![
                dag_browser_node("step1", "https://example.com/uds-1", vec![]),
                dag_approval_node("gate1", "Approve UDS deploy", vec!["step1"]),
                dag_browser_node("step2", "https://example.com/uds-2", vec!["gate1"]),
            ],
        };
        let (status, dag_env, _): (StatusCode, ApiEnvelope<DagRunSummary>, String) =
            send_uds_json(socket_path, Method::POST, "/v1/dags/runs", &dag_req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let dag_run = require_ok(dag_env, "UDS POST /v1/dags/runs")?;
        assert_eq!(dag_run.state, "paused_for_approval");

        let approve_uri = format!("/v1/dags/runs/{}/approve", dag_run.run_id);
        let approve_req = DagApproveRequest {
            node_id: "gate1".to_owned(),
            approved: true,
            reviewer: Some("uds-reviewer".to_owned()),
            note: Some("go".to_owned()),
        };
        let (status, approved_env, _): (StatusCode, ApiEnvelope<DagRunSummary>, String) =
            send_uds_json(socket_path, Method::POST, &approve_uri, &approve_req).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            require_ok(approved_env, "UDS approve DAG")?.state,
            "completed"
        );

        let mc_req = CreateMultiCursorGroupRequest {
            group_id: Some("uds-mc".to_owned()),
            leader: HandId::new("h1"),
            followers: vec![MultiCursorFollowerSpec {
                hand_id: HandId::new("h2"),
                enclave: Some("uds-mc-allowed".to_owned()),
                vars: BTreeMap::from([("email".to_owned(), "uds@example.com".to_owned())]),
                secrets: BTreeMap::from([("totp".to_owned(), "UDS-SECRET-123".to_owned())]),
            }],
            jitter_min_ms: 0,
            jitter_max_ms: 5,
        };
        let (status, mc_env, _): (StatusCode, ApiEnvelope<MultiCursorGroupInfo>, String) =
            send_uds_json(socket_path, Method::POST, "/v1/multicursor/groups", &mc_req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let _ = require_ok(mc_env, "UDS create multicursor")?;

        let bcast_req = MultiCursorBroadcastRequest {
            action: SemanticAction::Type {
                target: SemanticTarget::by_role_name("textbox", "OTP"),
                text_template: "{{email}}:{{totp}}".to_owned(),
                submit: false,
            },
            extra_vars: BTreeMap::new(),
            extra_secrets: BTreeMap::new(),
        };
        let (status, bcast_env, raw_bcast): (
            StatusCode,
            ApiEnvelope<MultiCursorBroadcastSummary>,
            String,
        ) = send_uds_json(
            socket_path,
            Method::POST,
            "/v1/multicursor/groups/uds-mc/broadcast",
            &bcast_req,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let bcast = require_ok(bcast_env, "UDS broadcast multicursor")?;
        assert_eq!(bcast.delivered, 1);
        assert_eq!(
            bcast.deliveries[0].status,
            FollowerDeliveryStatus::Delivered
        );
        assert!(!raw_bcast.contains("UDS-SECRET-123"));
        assert!(raw_bcast.contains("[REDACTED]"));

        let (status, proxy_env, _): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                "/v1/enclaves/default/proxy/start",
                &StartProxyRequest::default(),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let proxy = require_ok(proxy_env, "UDS start proxy")?;
        assert!(proxy.running);
        proxy
            .listen_addr
            .ok_or_else(|| fail("missing listen_addr from UDS start proxy"))
    }

    #[tokio::test]
    async fn uds_phase456_full_control_plane_and_graceful_shutdown() -> TestResult {
        let dir = tempfile::tempdir()?;
        let vault_path = dir.path().join("uds-phase456.db");
        let socket_path = dir.path().join("uds-phase456.sock");

        let backend = LocalDaemonBackend::open_with_vault(
            GlobalConfig::default(),
            socket_path.display().to_string(),
            &vault_path,
        )
        .await?;
        let mut mc_enc = EnclaveConfig::default_for("uds-mc-allowed");
        mc_enc.policy.mode = EnclavePolicyMode::Autonomous;
        mc_enc.policy.allow_multi_cursor = true;
        backend.register_enclave(mc_enc).await?;

        let shutdown = CancellationToken::new();
        let router =
            build_router(AppState::from_local(backend).with_shutdown_token(shutdown.clone()));
        let server_socket = socket_path.clone();
        let server_shutdown = shutdown.clone();
        let server_task = tokio::spawn(async move {
            sahasrad::uds::serve(
                ListenTarget::UnixSocket(server_socket),
                router,
                server_shutdown,
            )
            .await
        });

        let _ = wait_for_uds_health(&socket_path).await?;
        assert_eq!(
            fs::metadata(&socket_path)?.permissions().mode() & 0o777,
            0o600
        );

        exercise_uds_migrate_hibernate_wake(&socket_path).await?;
        let proxy_addr = exercise_uds_dag_multicursor_proxy(&socket_path).await?;

        let (status, shut_env, _): (StatusCode, ApiEnvelope<ShutdownResponse>, String) =
            send_uds_json(
                &socket_path,
                Method::POST,
                "/v1/shutdown",
                &ShutdownRequest {
                    reason: Some("graceful test shutdown".to_owned()),
                    force: false,
                },
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let shut = require_ok(shut_env, "UDS POST /v1/shutdown")?;
        assert!(shut.shutting_down);
        assert!(shut.closed_hands >= 1);
        assert!(shutdown.is_cancelled());

        timeout(UDS_IO_TIMEOUT, server_task).await???;
        assert!(
            !socket_path.exists(),
            "expected UDS socket `{}` to be removed on shutdown",
            socket_path.display()
        );
        assert!(TcpStream::connect(&proxy_addr).await.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn uds_legacy_daemon_shutdown_alias_shuts_down_cleanly() -> TestResult {
        let dir = tempfile::tempdir()?;
        let vault_path = dir.path().join("uds-legacy-shutdown.db");
        let socket_path = dir.path().join("uds-legacy-shutdown.sock");

        let backend = LocalDaemonBackend::open_with_vault(
            GlobalConfig::default(),
            socket_path.display().to_string(),
            &vault_path,
        )
        .await?;

        let shutdown = CancellationToken::new();
        let router =
            build_router(AppState::from_local(backend).with_shutdown_token(shutdown.clone()));
        let server_socket = socket_path.clone();
        let server_shutdown = shutdown.clone();
        let server_task = tokio::spawn(async move {
            sahasrad::uds::serve(
                ListenTarget::UnixSocket(server_socket),
                router,
                server_shutdown,
            )
            .await
        });

        let _ = wait_for_uds_health(&socket_path).await?;

        let (create_status, create_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_json(
                &socket_path,
                Method::POST,
                "/v1/hands",
                &CreateHandRequest {
                    name: "legacy-shutdown-hand".to_owned(),
                    enclave: "default".to_owned(),
                    url: Some("https://example.com".to_owned()),
                    engine_mode: EngineMode::Eco,
                    engine: None,
                    interaction_mode: InteractionMode::Headless,
                },
            )
            .await?;
        assert_eq!(create_status, StatusCode::CREATED);
        let _ = require_ok(create_env, "create hand before legacy shutdown")?;

        let (status, shut_env, _): (StatusCode, ApiEnvelope<ShutdownResponse>, String) =
            send_uds_json(
                &socket_path,
                Method::POST,
                "/v1/daemon/shutdown",
                &ShutdownRequest {
                    reason: Some("legacy cli shutdown".to_owned()),
                    force: true,
                },
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let shut = require_ok(shut_env, "UDS POST /v1/daemon/shutdown")?;
        assert!(shut.shutting_down);
        assert_eq!(shut.closed_hands, 1);
        assert!(shutdown.is_cancelled());

        timeout(UDS_IO_TIMEOUT, server_task).await???;
        assert!(
            !socket_path.exists(),
            "expected UDS socket `{}` to be removed on legacy shutdown",
            socket_path.display()
        );

        Ok(())
    }

    async fn seed_live_eco_hand(socket_path: &Path, state_url: &str) -> TestResult<String> {
        let create_req = CreateHandRequest {
            name: "live-phase456-hand".to_owned(),
            enclave: "default".to_owned(),
            url: None,
            engine_mode: EngineMode::Eco,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        };
        let (status, created_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_json(socket_path, Method::POST, "/v1/hands", &create_req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let created = require_ok(created_env, "create live Eco hand")?;
        let hand_id = created.hand_id.as_str().to_owned();
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(created.engine, BrowserEngine::NativeHttpEco);
        assert_eq!(
            created.pid, None,
            "native pure-Rust Eco hand must spawn zero Chromium processes"
        );
        assert!(created.rss_mb > 0 && created.rss_mb <= 8);

        let nav_uri = format!("/v1/hands/{hand_id}/navigate");
        let nav_req = NavigateRequest {
            url: Some(state_url.to_owned()),
            action: NavigateAction::Goto,
        };
        let (status, nav_env, _): (StatusCode, ApiEnvelope<NavigateResponse>, String) =
            send_uds_json(socket_path, Method::POST, &nav_uri, &nav_req).await?;
        assert_eq!(status, StatusCode::OK);
        let _ = require_ok(nav_env, "navigate to /state")?;

        let act_uri = format!("/v1/hands/{hand_id}/act");
        let seed_req = ActRequest {
            actions: vec![ActKind::Eval {
                expression: "document.cookie = 'sahasra_sess=live_cookie_456; path=/'; window.localStorage.setItem('sahasra_key', 'live_ls_789'); 'seeded'".to_owned(),
            }],
        };
        let (status, seed_env, _): (StatusCode, ApiEnvelope<ActResponse>, String) =
            send_uds_json(socket_path, Method::POST, &act_uri, &seed_req).await?;
        assert_eq!(status, StatusCode::OK);
        let _ = require_ok(seed_env, "seed cookie and localStorage")?;
        Ok(hand_id)
    }

    async fn exercise_live_migrate_eco_to_full(
        socket_path: &Path,
        hand_id: &str,
        state_url: &str,
    ) -> TestResult<u32> {
        let mig_uri = format!("/v1/hands/{hand_id}/migrate");
        let mig_req = MigrateRequest {
            target_mode: EngineMode::Full,
            target_engine: Some(BrowserEngine::Chromium),
            reason: Some("e2e live eco-to-full".to_owned()),
        };
        let (status, mig_env, _): (StatusCode, ApiEnvelope<MigrationReport>, String) =
            send_uds_json(socket_path, Method::POST, &mig_uri, &mig_req).await?;
        assert_eq!(status, StatusCode::OK);
        let report = require_ok(mig_env, "live Eco -> Full migrate")?;
        assert_eq!(report.from_mode, EngineMode::Eco);
        assert_eq!(report.to_mode, EngineMode::Full);
        assert_eq!(report.from_engine, BrowserEngine::NativeHttpEco);
        assert_eq!(report.to_engine, BrowserEngine::Chromium);
        assert!(report.url_preserved);
        assert!(
            report
                .url
                .as_deref()
                .is_some_and(|u| u.starts_with(state_url))
        );
        assert!(report.cookies_migrated >= 1);
        assert!(report.cookies_total >= 1);
        assert!(report.local_storage_migrated >= 1);
        assert!(report.local_storage_total >= 1);
        assert!(!report.dom_state_preserved);
        assert!(report.duration_ms > 0);

        let hand_uri = format!("/v1/hands/{hand_id}");
        let (status, full_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_raw(socket_path, Method::GET, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let full_hand = require_ok(full_env, "GET live migrated hand")?;
        assert_eq!(full_hand.engine_mode, EngineMode::Full);
        assert_eq!(full_hand.engine, BrowserEngine::Chromium);
        let full_pid = full_hand
            .pid
            .ok_or_else(|| fail("missing new Full Chrome PID after migrate"))?;
        assert!(process_is_alive(full_pid));

        let migrated_probe = probe_live_cookie_and_storage(socket_path, hand_id, "MIG").await?;
        assert!(
            migrated_probe.contains("sahasra_sess=live_cookie_456"),
            "cookie did not survive Eco -> Full migration: {migrated_probe}"
        );
        assert!(
            migrated_probe.contains("LS:live_ls_789"),
            "localStorage did not survive Eco -> Full migration: {migrated_probe}"
        );

        Ok(full_pid)
    }

    async fn exercise_live_hibernate_and_wake(
        socket_path: &Path,
        vault_path: &Path,
        hand_id: &str,
        full_pid: u32,
        state_url: &str,
    ) -> TestResult<u32> {
        let hib_uri = format!("/v1/hands/{hand_id}/hibernate");
        let (status, hib_env, _): (StatusCode, ApiEnvelope<HibernateResponse>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                &hib_uri,
                &HibernateRequest {
                    reason: Some("e2e live hibernate".to_owned()),
                },
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let hib = require_ok(hib_env, "live hibernate")?;
        assert_eq!(hib.previous_state, HandState::Running);
        assert_eq!(hib.state, HandState::Hibernated);
        assert_eq!(hib.child_processes, 0);
        assert_eq!(hib.rss_mb, 0);
        assert!(hib.checkpoint_saved);
        assert!(hib.cookies_saved >= 1);
        assert!(hib.local_storage_keys >= 1);
        assert!(hib.url.as_deref().is_some_and(|u| u.starts_with(state_url)));

        assert!(
            wait_for_pid_exit(full_pid, PROCESS_EXIT_TIMEOUT).await,
            "expected Chrome pid={full_pid} to exit after hibernate"
        );

        let hand_uri = format!("/v1/hands/{hand_id}");
        let (status, get_hib_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_raw(socket_path, Method::GET, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let hib_summary = require_ok(get_hib_env, "GET hibernated live hand")?;
        assert_eq!(hib_summary.state, HandState::Hibernated);
        assert_eq!(hib_summary.pid, None);
        assert_eq!(hib_summary.rss_mb, 0);

        let (status, health_env, _): (StatusCode, ApiEnvelope<HealthResponse>, String) =
            send_uds_raw(socket_path, Method::GET, "/v1/health", None).await?;
        assert_eq!(status, StatusCode::OK);
        let health = require_ok(health_env, "health while live hand hibernated")?;
        assert_eq!(health.active_hands, 0);
        assert_eq!(health.total_rss_mb, 0);

        let vault = VaultStore::open(vault_path).await?;
        let ckpt = vault
            .load_checkpoint(&HandId::new(hand_id))
            .await?
            .ok_or_else(|| fail("missing hibernated live Hand checkpoint in VaultStore"))?;
        assert!(ckpt.url.starts_with(state_url));
        vault.close().await;

        let resume_uri = format!("/v1/hands/{hand_id}/resume");
        let (status, res_env, _): (StatusCode, ApiEnvelope<ResumeResponse>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                &resume_uri,
                &ResumeRequest {
                    human_note: Some("e2e live wake".to_owned()),
                    snapshot: true,
                },
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let woke = require_ok(res_env, "live wake resume")?;
        assert_eq!(woke.previous_state, HandState::Hibernated);
        assert_eq!(woke.state, HandState::Running);
        assert!(woke.restored_from_checkpoint);
        assert!(woke.cookies_restored >= 1);
        assert!(woke.local_storage_restored >= 1);

        let (status, woke_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_raw(socket_path, Method::GET, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let woke_hand = require_ok(woke_env, "GET woken live hand")?;
        assert_eq!(woke_hand.state, HandState::Running);
        assert!(woke_hand.rss_mb > 0);
        let woken_pid = woke_hand
            .pid
            .ok_or_else(|| fail("missing woken Chrome PID after resume"))?;
        assert_ne!(woken_pid, full_pid);
        assert!(process_is_alive(woken_pid));

        let woke_probe = probe_live_cookie_and_storage(socket_path, hand_id, "WAKE").await?;
        assert!(
            woke_probe.contains("sahasra_sess=live_cookie_456"),
            "cookie did not survive hibernate -> resume: {woke_probe}"
        );
        assert!(
            woke_probe.contains("LS:live_ls_789"),
            "localStorage did not survive hibernate -> resume: {woke_probe}"
        );

        Ok(woken_pid)
    }

    async fn exercise_live_full_to_eco_and_shutdown(
        socket_path: &Path,
        hand_id: &str,
        woken_pid: u32,
    ) -> TestResult {
        let mig_uri = format!("/v1/hands/{hand_id}/migrate");
        let (status, eco_mig_env, _): (StatusCode, ApiEnvelope<MigrationReport>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                &mig_uri,
                &MigrateRequest {
                    target_mode: EngineMode::Eco,
                    target_engine: None,
                    reason: Some("e2e live full-to-eco".to_owned()),
                },
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let eco_mig = require_ok(eco_mig_env, "live Full -> Eco migrate")?;
        assert_eq!(eco_mig.from_mode, EngineMode::Full);
        assert_eq!(eco_mig.to_mode, EngineMode::Eco);
        assert_eq!(eco_mig.to_engine, BrowserEngine::NativeHttpEco);
        assert_eq!(eco_mig.fallback_reason, None);
        assert!(eco_mig.url_preserved);
        assert!(wait_for_pid_exit(woken_pid, PROCESS_EXIT_TIMEOUT).await);

        let hand_uri = format!("/v1/hands/{hand_id}");
        let (status, final_hand_env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
            send_uds_raw(socket_path, Method::GET, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let final_hand = require_ok(final_hand_env, "GET hand after Full -> Eco")?;
        assert_eq!(final_hand.engine_mode, EngineMode::Eco);
        assert_eq!(final_hand.engine, BrowserEngine::NativeHttpEco);
        assert_eq!(
            final_hand.pid, None,
            "migrated native Eco hand must hold zero Chrome processes"
        );
        assert!(final_hand.rss_mb > 0 && final_hand.rss_mb <= 8);

        let (status, shut_env, _): (StatusCode, ApiEnvelope<ShutdownResponse>, String) =
            send_uds_json(
                socket_path,
                Method::POST,
                "/v1/shutdown",
                &ShutdownRequest::default(),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let shut = require_ok(shut_env, "live POST /v1/shutdown")?;
        assert!(shut.shutting_down);
        assert!(shut.closed_hands >= 1);
        Ok(())
    }

    #[tokio::test]
    async fn live_chromium_migrate_and_hibernate_wake_e2e() -> TestResult {
        let browser = match discover_chromium(None) {
            Ok(found) => found,
            Err(err) => {
                if chrome_required() {
                    return Err(fail(format!(
                        "{CHROME_REQUIRED_ENV}=1 but no Chrome/Chromium binary found: {err}"
                    )));
                }
                eprintln!(
                    "SKIP live_chromium_migrate_and_hibernate_wake_e2e: no Chrome/Chromium binary found ({err})"
                );
                return Ok(());
            }
        };

        let fixture = StateFixtureServer::start().await?;
        let tmp = tempfile::tempdir()?;
        let vault_path = tmp.path().join("live-phase456.db");
        let socket_path = tmp.path().join("live-phase456.sock");

        let config = GlobalConfig {
            chromium_bin: Some(browser.path.display().to_string()),
            ..GlobalConfig::default()
        };
        let live = Arc::new(
            LiveChromiumBackend::open_with_vault(
                config,
                socket_path.display().to_string(),
                &vault_path,
            )
            .await?,
        );
        let shutdown = CancellationToken::new();
        let backend: Arc<dyn ControlPlaneBackend> =
            Arc::clone(&live) as Arc<dyn ControlPlaneBackend>;
        let router = build_router(AppState::new(backend).with_shutdown_token(shutdown.clone()));

        let server_socket = socket_path.clone();
        let server_shutdown = shutdown.clone();
        let server_task = tokio::spawn(async move {
            sahasrad::uds::serve(
                ListenTarget::UnixSocket(server_socket),
                router,
                server_shutdown,
            )
            .await
        });

        let _ = wait_for_uds_health(&socket_path).await?;

        let hand_id = seed_live_eco_hand(&socket_path, &fixture.state_url).await?;
        let full_pid =
            exercise_live_migrate_eco_to_full(&socket_path, &hand_id, &fixture.state_url).await?;
        let woken_pid = exercise_live_hibernate_and_wake(
            &socket_path,
            &vault_path,
            &hand_id,
            full_pid,
            &fixture.state_url,
        )
        .await?;
        exercise_live_full_to_eco_and_shutdown(&socket_path, &hand_id, woken_pid).await?;

        timeout(UDS_IO_TIMEOUT, server_task).await???;
        live.shutdown().await;
        fixture.stop().await;

        println!(
            "live_chromium_migrate_and_hibernate_wake_e2e: hand={hand_id} eco=native_http_eco full_pid={full_pid} woken_pid={woken_pid}"
        );
        Ok(())
    }
}
