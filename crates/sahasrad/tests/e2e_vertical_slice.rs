//! Full 8-crate vertical-slice end-to-end integration tests for `sahasrad`:
//! 1. Full UDS HTTP/1.1 lifecycle with `sahasra-vault` SQLite WAL, `sahasra-net` domain blocking,
//!    and `sahasra-swarm` bounded-concurrency execution.
//! 2. Fail-Closed L2 `RoutingMode::Proxy` enclave blocking without upstream + SQLite WAL audit.
//! 3. Real `sahasrad` binary + `<SAHASRA_HOME>/enclaves/*.toml` auto-load + `sahasra` CLI &
//!    JSON-RPC 2.0 MCP stdio round-trip.
//! 4. Direct cross-crate integration across `sahasra-core`, `sahasra-proto`, `sahasra-vault`,
//!    `sahasra-net`, `sahasra-runtime`, and `sahasra-swarm`.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use axum::body::Bytes;
#[cfg(unix)]
use axum::http::{Method, Request, StatusCode, header};
#[cfg(unix)]
use http_body_util::{BodyExt as _, Full};
#[cfg(unix)]
use hyper_util::rt::TokioIo;
#[cfg(unix)]
use sahasra_core::ApiEnvelope;
#[cfg(unix)]
use sahasra_core::ApiErrorBody;
#[cfg(unix)]
use sahasra_core::AuditRecord;
use sahasra_core::{
    ActKind, ActRequest, AuditSink as _, AuthContext, CallerSource, CreateHandRequest, Edition,
    EnclaveConfig, EngineMode, EntitlementGate, ErrorCode, GlobalConfig, HandId, HandState,
    InteractionMode, IsolationLevel, RoutingMode, SahasraPaths, SnapshotMode, SnapshotRequest,
    SwarmRunRequest, SwarmTaskSpec, SwarmTaskState,
};
#[cfg(unix)]
use sahasra_core::{
    ActResponse, HandSummary, HealthResponse, LicenseStatusResponse, SnapshotResponse,
    SwarmRunStatus, TakeoverRequest,
};
use sahasra_net::{
    NetworkAuditEvent, NetworkAuditLog, NetworkDecision, NetworkPolicyEvaluator,
    chromium_network_args,
};
use sahasra_proto::{
    BoundingBox, BrowserDriver as _, MockBrowserDriver, MockPage, RawAxNode, SnapshotEngine,
};
use sahasra_runtime::{
    EvictionCandidate, FakeMemorySampler, FakeProcessLauncher, RamGovernor, RamGovernorConfig,
    RamWatermark, RuntimeSupervisor,
};
use sahasra_swarm::{MockHandExecutor, MockTaskBehavior, SwarmOrchestrator, SwarmSchedulerConfig};
use sahasra_vault::VaultStore;
#[cfg(unix)]
use sahasrad::{
    AppState, ListenTarget, LocalDaemonBackend, NavigateAction, NavigateRequest, NavigateResponse,
    ResumeRequest, ResumeResponse, TakeoverResponse, build_router,
};
#[cfg(unix)]
use serde::Serialize;
#[cfg(unix)]
use serde::de::DeserializeOwned;
#[cfg(unix)]
use tokio::io::AsyncWriteExt as _;
#[cfg(unix)]
use tokio::time::{sleep, timeout};
#[cfg(unix)]
use tokio_util::sync::CancellationToken;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[cfg(unix)]
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(unix)]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}

#[cfg(unix)]
struct ChildGuard {
    child: Option<Child>,
}

#[cfg(unix)]
impl ChildGuard {
    const fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(unix)]
async fn send_uds_raw<Resp: DeserializeOwned>(
    socket_path: &Path,
    method: Method,
    uri: &str,
    json_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let stream = timeout(IO_TIMEOUT, tokio::net::UnixStream::connect(socket_path)).await??;
    let (mut sender, conn) = timeout(
        IO_TIMEOUT,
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
    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();

    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode envelope for {uri} (HTTP {status}): {err}; body={}",
            String::from_utf8_lossy(&bytes)
        ))
    })?;
    Ok((status, envelope))
}

#[cfg(unix)]
async fn send_uds_json<Req: Serialize, Resp: DeserializeOwned>(
    socket_path: &Path,
    method: Method,
    uri: &str,
    payload: &Req,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let body = serde_json::to_string(payload)?;
    send_uds_raw(socket_path, method, uri, Some(&body)).await
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
async fn wait_for_uds_health(socket_path: &Path) -> TestResult<HealthResponse> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok((StatusCode::OK, env)) =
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

#[cfg(unix)]
async fn wait_for_child_health(
    socket_path: &Path,
    child: &mut ChildGuard,
    stderr_log: &Path,
) -> TestResult<HealthResponse> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
            return Err(fail(format!(
                "sahasrad exited prematurely with status {status}; stderr:\n{stderr_text}"
            )));
        }
        if let Ok((StatusCode::OK, env)) =
            send_uds_raw::<HealthResponse>(socket_path, Method::GET, "/v1/health", None).await
            && let Ok(health) = require_ok(env, "wait_for_child_health")
        {
            return Ok(health);
        }
        if Instant::now() >= deadline {
            let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
            return Err(fail(format!(
                "timed out waiting for sahasrad binary on `{}`; stderr:\n{stderr_text}",
                socket_path.display()
            )));
        }
        sleep(Duration::from_millis(25)).await;
    }
}

// ============================================================================
// Test 1 — Full UDS Vertical Slice (Vault WAL + NetPolicyGuard + SwarmScheduler)
// ============================================================================

#[cfg(unix)]
async fn exercise_hand_create_and_network_nav(socket_path: &Path) -> TestResult {
    // d) Create hand in "strict-enclave" -> 201 Created (h1)
    let create_req = CreateHandRequest {
        name: "vertical-slice-hand".to_owned(),
        enclave: "strict-enclave".to_owned(),
        url: None,
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, create_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_uds_json(socket_path, Method::POST, "/v1/hands", &create_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let hand = require_ok(create_env, "POST /v1/hands")?;
    assert_eq!(hand.hand_id, HandId::new("h1"));
    assert_eq!(hand.enclave, "strict-enclave");
    assert_eq!(hand.state, HandState::Running);

    // e) Navigate to allowed URL -> 200 OK
    let allowed_nav = NavigateRequest {
        url: Some("https://allowed.example.com/dashboard".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, nav_env): (StatusCode, ApiEnvelope<NavigateResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/navigate",
        &allowed_nav,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let nav_resp = require_ok(nav_env, "allowed navigate")?;
    assert_eq!(nav_resp.url, "https://allowed.example.com/dashboard");

    // f) Navigate to exact denied URL -> 403 NetworkBlocked
    let denied_exact = NavigateRequest {
        url: Some("https://blocked.evil.test/exfil".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, denied_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/navigate",
        &denied_exact,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let denied_err = require_err(denied_env, "exact deny navigate")?;
    assert_eq!(denied_err.code, ErrorCode::NetworkBlocked);

    // g) Navigate to wildcard denied URL -> 403 NetworkBlocked
    let denied_wildcard = NavigateRequest {
        url: Some("https://pixel.tracker.test/track".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, wildcard_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/navigate",
        &denied_wildcard,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let wildcard_err = require_err(wildcard_env, "wildcard deny navigate")?;
    assert_eq!(wildcard_err.code, ErrorCode::NetworkBlocked);

    Ok(())
}

#[cfg(unix)]
fn select_type_and_click_handles(full_snap: &SnapshotResponse) -> TestResult<(String, String)> {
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
    Ok((type_handle, click_handle))
}

#[cfg(unix)]
async fn exercise_snapshot_and_act(socket_path: &Path) -> TestResult {
    // h) Full snapshot (@h1:e* handles) + immediate unchanged Diff snapshot
    let full_req = SnapshotRequest {
        mode: SnapshotMode::Full,
        since_rev: None,
        max_nodes: None,
        include_text: false,
        selector: None,
        include_iframes: false,
    };
    let (status, full_env): (StatusCode, ApiEnvelope<SnapshotResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &full_req,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let full_snap = require_ok(full_env, "full snapshot")?;
    assert_eq!(full_snap.mode, SnapshotMode::Full);
    assert!(!full_snap.nodes.is_empty());
    assert!(
        full_snap
            .nodes
            .iter()
            .all(|node| node.handle.starts_with("@h1:e"))
    );

    let diff_req = SnapshotRequest {
        mode: SnapshotMode::Diff,
        since_rev: None,
        max_nodes: None,
        include_text: false,
        selector: None,
        include_iframes: false,
    };
    let (status, same_diff_env): (StatusCode, ApiEnvelope<SnapshotResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &diff_req,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let same_diff = require_ok(same_diff_env, "unchanged diff snapshot")?;
    assert_eq!(same_diff.mode, SnapshotMode::Diff);
    assert!(!same_diff.changed);

    // i) Act (Type + Click + Eval) -> 200 OK, incremented snapshot_rev, Diff reports changed
    let (type_handle, click_handle) = select_type_and_click_handles(&full_snap)?;

    let act_req = ActRequest {
        actions: vec![
            ActKind::Type {
                handle: type_handle,
                text: "sahasra-e2e".to_owned(),
                submit: false,
            },
            ActKind::Click {
                handle: click_handle,
            },
            ActKind::Eval {
                expression: "document.title".to_owned(),
            },
        ],
    };
    let (status, act_env): (StatusCode, ApiEnvelope<ActResponse>) =
        send_uds_json(socket_path, Method::POST, "/v1/hands/h1/act", &act_req).await?;
    assert_eq!(status, StatusCode::OK);
    let act_resp = require_ok(act_env, "POST /v1/hands/h1/act")?;
    assert_eq!(act_resp.applied, 3);
    assert!(act_resp.snapshot_rev > full_snap.rev);

    let (status, changed_diff_env): (StatusCode, ApiEnvelope<SnapshotResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/snapshot",
        &diff_req,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let changed_diff = require_ok(changed_diff_env, "changed diff snapshot after act")?;
    assert!(changed_diff.changed);

    // Act with ActKind::Navigate to denied domain -> 403 NetworkBlocked
    let blocked_act_nav = ActRequest {
        actions: vec![ActKind::Navigate {
            url: "https://blocked.evil.test/via-act".to_owned(),
        }],
    };
    let (status, blocked_act_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/act",
        &blocked_act_nav,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let blocked_act_err = require_err(blocked_act_env, "blocked ActKind::Navigate")?;
    assert_eq!(blocked_act_err.code, ErrorCode::NetworkBlocked);

    Ok(())
}

#[cfg(unix)]
async fn exercise_takeover_and_resume(socket_path: &Path) -> TestResult {
    // j) Zero-restart takeover -> 200 OK
    let takeover_req = TakeoverRequest {
        reason: Some("2FA verification required".to_owned()),
    };
    let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/takeover",
        &takeover_req,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let takeover = require_ok(takeover_env, "POST /v1/hands/h1/takeover")?;
    assert!(takeover.zero_restart);
    assert!(takeover.agent_queue_frozen);
    assert_eq!(takeover.state, HandState::Paused);

    // k) Duplicate takeover & act while paused -> 409 InvalidStateTransition
    let (status, dup_takeover_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/takeover",
        &takeover_req,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        require_err(dup_takeover_env, "duplicate takeover")?.code,
        ErrorCode::InvalidStateTransition
    );

    let paused_act = ActRequest {
        actions: vec![ActKind::Key {
            key: "Enter".to_owned(),
        }],
    };
    let (status, paused_act_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_uds_json(socket_path, Method::POST, "/v1/hands/h1/act", &paused_act).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        require_err(paused_act_env, "act while paused")?.code,
        ErrorCode::InvalidStateTransition
    );

    // l) Resume with human_note -> 200 OK
    let resume_req = ResumeRequest {
        human_note: Some("human solved 2FA".to_owned()),
        snapshot: true,
    };
    let (status, resume_env): (StatusCode, ApiEnvelope<ResumeResponse>) = send_uds_json(
        socket_path,
        Method::POST,
        "/v1/hands/h1/resume",
        &resume_req,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let resumed = require_ok(resume_env, "POST /v1/hands/h1/resume")?;
    assert_eq!(resumed.state, HandState::Running);
    assert!(!resumed.agent_queue_frozen);
    assert_eq!(resumed.human_note.as_deref(), Some("human solved 2FA"));

    Ok(())
}

#[cfg(unix)]
async fn exercise_swarm_and_audit(socket_path: &Path) -> TestResult<String> {
    // m) Swarm run via real sahasra-swarm SwarmScheduler (2 allowed + 1 blocked)
    let swarm_req = SwarmRunRequest {
        concurrency: 2,
        enclave: "strict-enclave".to_owned(),
        tasks: vec![
            SwarmTaskSpec {
                id: "ok-1".to_owned(),
                name: Some("allowed-one".to_owned()),
                enclave: None,
                url: "https://allowed.example.com/page-1".to_owned(),
                actions: vec![ActKind::WaitMs { ms: 1 }],
                timeout_secs: Some(15),
            },
            SwarmTaskSpec {
                id: "ok-2".to_owned(),
                name: Some("allowed-two".to_owned()),
                enclave: None,
                url: "https://allowed.example.com/page-2".to_owned(),
                actions: vec![ActKind::Eval {
                    expression: "document.title".to_owned(),
                }],
                timeout_secs: Some(15),
            },
            SwarmTaskSpec {
                id: "blocked-1".to_owned(),
                name: Some("denied-exfil".to_owned()),
                enclave: None,
                url: "https://blocked.evil.test/swarm".to_owned(),
                actions: Vec::new(),
                timeout_secs: Some(15),
            },
        ],
    };
    let (status, swarm_env): (StatusCode, ApiEnvelope<SwarmRunStatus>) =
        send_uds_json(socket_path, Method::POST, "/v1/swarm/runs", &swarm_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let swarm_status = require_ok(swarm_env, "POST /v1/swarm/runs")?;
    assert_eq!(swarm_status.total, 3);
    assert_eq!(swarm_status.completed, 2);
    assert_eq!(swarm_status.failed, 1);
    assert_eq!(swarm_status.running, 0);

    let swarm_uri = format!("/v1/swarm/runs/{}", swarm_status.swarm_id);
    let (status, fetched_env): (StatusCode, ApiEnvelope<SwarmRunStatus>) =
        send_uds_raw(socket_path, Method::GET, &swarm_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    let fetched_swarm = require_ok(fetched_env, "GET /v1/swarm/runs/{id}")?;
    assert_eq!(fetched_swarm, swarm_status);

    // n) Verify sahasra-cli compatibility alias GET /v1/swarms/{id}
    let cli_alias_uri = format!("/v1/swarms/{}", swarm_status.swarm_id);
    let (status, alias_env): (StatusCode, ApiEnvelope<SwarmRunStatus>) =
        send_uds_raw(socket_path, Method::GET, &cli_alias_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    let alias_swarm = require_ok(alias_env, "GET /v1/swarms/{id}")?;
    assert_eq!(alias_swarm, swarm_status);

    // o) Verify GET /v1/audit contains all expected actions & block outcome
    let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_uds_raw(socket_path, Method::GET, "/v1/audit?limit=100", None).await?;
    assert_eq!(status, StatusCode::OK);
    let audit_records = require_ok(audit_env, "GET /v1/audit")?;
    for required_action in [
        "hand.create",
        "hand.navigate",
        "hand.act",
        "hand.takeover",
        "hand.resume",
        "swarm.run",
    ] {
        assert!(
            audit_records
                .iter()
                .any(|rec| rec.action == required_action),
            "expected audit action `{required_action}` in GET /v1/audit"
        );
    }
    assert!(
        audit_records
            .iter()
            .any(|rec| rec.action.starts_with("network.") && rec.outcome == "block"),
        "expected blocked network.* audit record in GET /v1/audit"
    );

    Ok(swarm_status.swarm_id)
}

#[cfg(unix)]
async fn verify_vault_wal_persistence(vault_path: &Path, swarm_id: &str) -> TestResult {
    let vault = VaultStore::open(vault_path).await?;
    let journal_mode = vault.journal_mode().await?;
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let persisted_hand = vault
        .get_hand(&HandId::new("h1"))
        .await?
        .ok_or_else(|| fail("expected h1 persisted in VaultStore"))?;
    assert_eq!(
        persisted_hand.url.as_deref(),
        Some("https://allowed.example.com/dashboard")
    );
    assert_eq!(persisted_hand.state, HandState::Running);

    let checkpoint = vault
        .load_checkpoint(&HandId::new("h1"))
        .await?
        .ok_or_else(|| fail("expected h1 SessionCheckpoint persisted in VaultStore"))?;
    assert_eq!(checkpoint.enclave, "strict-enclave");
    assert!(
        checkpoint.metadata.to_string().contains("human solved 2FA"),
        "expected checkpoint metadata to contain `human solved 2FA`, got {}",
        checkpoint.metadata
    );

    let swarm_statuses = vault.list_swarm_statuses(10).await?;
    let persisted_swarm = swarm_statuses
        .iter()
        .find(|item| item.swarm_id == swarm_id)
        .ok_or_else(|| fail(format!("expected swarm `{swarm_id}` in VaultStore")))?;
    assert_eq!(persisted_swarm.completed, 2);
    assert_eq!(persisted_swarm.failed, 1);

    let persisted_audits = vault
        .list_audit_records(Some("strict-enclave"), 100)
        .await?;
    assert!(
        persisted_audits.iter().any(|rec| rec.outcome == "block"),
        "expected at least one persisted `block` audit record for `strict-enclave`"
    );

    vault.close().await;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn e2e_uds_full_vertical_slice_with_vault_net_and_swarm() -> TestResult {
    let dir = tempfile::tempdir()?;
    let vault_path = dir.path().join("vault.db");
    let socket_path = dir.path().join("sahasrad.sock");

    let backend = LocalDaemonBackend::open_with_vault(
        GlobalConfig::default(),
        socket_path.display().to_string(),
        &vault_path,
    )
    .await?;

    let mut strict_enclave = EnclaveConfig::default_for("strict-enclave");
    strict_enclave.network.routing_mode = RoutingMode::Direct;
    strict_enclave.network.deny_domains =
        vec!["blocked.evil.test".to_owned(), "*.tracker.test".to_owned()];
    backend.register_enclave(strict_enclave).await?;

    let router = build_router(AppState::from_local(backend));
    let shutdown = CancellationToken::new();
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

    // Verify strict 0o600 UDS file permissions
    let mode = fs::metadata(&socket_path)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // a) GET /v1/health
    let (status, health_env): (StatusCode, ApiEnvelope<HealthResponse>) =
        send_uds_raw(&socket_path, Method::GET, "/v1/health", None).await?;
    assert_eq!(status, StatusCode::OK);
    let health = require_ok(health_env, "GET /v1/health")?;
    assert_eq!(health.status, "ok");
    assert_eq!(health.edition, Edition::Community);
    assert_eq!(health.active_hands, 0);

    // b) GET /v1/license
    let (status, license_env): (StatusCode, ApiEnvelope<LicenseStatusResponse>) =
        send_uds_raw(&socket_path, Method::GET, "/v1/license", None).await?;
    assert_eq!(status, StatusCode::OK);
    let license = require_ok(license_env, "GET /v1/license")?;
    assert_eq!(license.edition, Edition::Community);

    // c) GET /v1/enclaves includes "strict-enclave"
    let (status, enclaves_env): (StatusCode, ApiEnvelope<Vec<EnclaveConfig>>) =
        send_uds_raw(&socket_path, Method::GET, "/v1/enclaves", None).await?;
    assert_eq!(status, StatusCode::OK);
    let enclaves = require_ok(enclaves_env, "GET /v1/enclaves")?;
    assert!(
        enclaves
            .iter()
            .any(|cfg| cfg.enclave.name == "strict-enclave"),
        "expected `strict-enclave` in GET /v1/enclaves"
    );

    // d..i) Hand lifecycle, domain blocking, snapshot full/diff, act
    exercise_hand_create_and_network_nav(&socket_path).await?;
    exercise_snapshot_and_act(&socket_path).await?;

    // j..o) Takeover, conflict guards, resume, swarm run + CLI alias, audit check
    exercise_takeover_and_resume(&socket_path).await?;
    let swarm_id = exercise_swarm_and_audit(&socket_path).await?;

    // Graceful shutdown & verify socket removal
    shutdown.cancel();
    timeout(IO_TIMEOUT, server_task).await???;
    assert!(
        !socket_path.exists(),
        "expected UDS socket `{}` to be removed on graceful shutdown",
        socket_path.display()
    );

    // Independent SQLite WAL persistence check from disk
    verify_vault_wal_persistence(&vault_path, &swarm_id).await?;
    Ok(())
}

// ============================================================================
// Test 2 — Fail-Closed L2 Proxy Enclave Without Upstream + WAL Audit
// ============================================================================

#[cfg(unix)]
#[tokio::test]
async fn e2e_fail_closed_proxy_enclave_blocks_navigation_and_audits() -> TestResult {
    let dir = tempfile::tempdir()?;
    let vault_path = dir.path().join("fail-closed-vault.db");
    let socket_path = dir.path().join("fail-closed.sock");

    let backend = LocalDaemonBackend::open_with_vault(
        GlobalConfig::default(),
        socket_path.display().to_string(),
        &vault_path,
    )
    .await?;

    let mut proxy_enclave = EnclaveConfig::default_for("proxy-fail-closed");
    proxy_enclave.network.isolation_level = IsolationLevel::L2;
    proxy_enclave.network.routing_mode = RoutingMode::Proxy;
    proxy_enclave.network.upstream_proxy_ref = None;
    backend
        .net_guard()
        .insert_enclave_unchecked(proxy_enclave)
        .await;

    let router = build_router(AppState::from_local(backend));
    let shutdown = CancellationToken::new();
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

    let create_req = CreateHandRequest {
        name: "fail-closed-hand".to_owned(),
        enclave: "proxy-fail-closed".to_owned(),
        url: None,
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, create_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_uds_json(&socket_path, Method::POST, "/v1/hands", &create_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let created = require_ok(create_env, "create fail-closed hand")?;
    assert_eq!(created.hand_id, HandId::new("h1"));

    let nav_req = NavigateRequest {
        url: Some("https://example.com".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, nav_env): (StatusCode, ApiEnvelope<serde_json::Value>) = send_uds_json(
        &socket_path,
        Method::POST,
        "/v1/hands/h1/navigate",
        &nav_req,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err = require_err(nav_env, "fail-closed proxy navigate")?;
    assert_eq!(err.code, ErrorCode::NetworkBlocked);
    assert!(
        err.message.to_ascii_lowercase().contains("fail-closed"),
        "expected `fail-closed` in error message, got: {}",
        err.message
    );

    shutdown.cancel();
    timeout(IO_TIMEOUT, server_task).await???;

    let vault = VaultStore::open(&vault_path).await?;
    assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");
    let audits = vault
        .list_audit_records(Some("proxy-fail-closed"), 50)
        .await?;
    assert!(
        audits.iter().any(|rec| {
            rec.outcome == "block"
                && rec.action.starts_with("network.")
                && rec
                    .metadata
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("fail-closed")
        }),
        "expected persisted Fail-Closed `block` audit record in SQLite WAL, got: {audits:?}"
    );
    vault.close().await;

    Ok(())
}

// ============================================================================
// Test 3 — Real `sahasrad` Binary + `sahasra` CLI + MCP JSON-RPC 2.0 Stdio
// ============================================================================

#[cfg(unix)]
fn run_sahasra_cli_json(
    cli_bin: &Path,
    socket_path: &Path,
    home_dir: &Path,
    args: &[&str],
) -> TestResult<serde_json::Value> {
    let output = Command::new(cli_bin)
        .env("SAHASRA_HOME", home_dir)
        .arg("--socket")
        .arg(socket_path)
        .arg("--json")
        .args(args)
        .output()?;

    if !output.status.success() {
        return Err(fail(format!(
            "`sahasra {}` failed with status {:?}; stdout={}; stderr={}",
            args.join(" "),
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    Ok(parsed)
}

#[cfg(unix)]
fn verify_cli_json_commands(
    cli_bin: &Path,
    socket_path: &Path,
    home_dir: &Path,
    expected_hand_id: &str,
) -> TestResult {
    // 1. sahasra --socket <sock> --json status
    let status_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["status"])?;
    assert_eq!(status_json["ok"], serde_json::json!(true));
    assert_eq!(status_json["data"]["status"], serde_json::json!("ok"));
    assert_eq!(
        status_json["data"]["edition"],
        serde_json::json!("community")
    );

    // 2. sahasra --socket <sock> --json hand list
    let hands_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["hand", "list"])?;
    assert_eq!(hands_json["ok"], serde_json::json!(true));
    let hands_arr = hands_json["data"]
        .as_array()
        .ok_or_else(|| fail("expected `data` array from `sahasra hand list`"))?;
    assert!(
        hands_arr
            .iter()
            .any(|item| item["hand_id"].as_str() == Some(expected_hand_id)),
        "expected hand `{expected_hand_id}` in `sahasra hand list`: {hands_json}"
    );

    // 3. sahasra --socket <sock> --json enclave list
    let enclaves_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["enclave", "list"])?;
    assert_eq!(enclaves_json["ok"], serde_json::json!(true));
    let enclaves_arr = enclaves_json["data"]
        .as_array()
        .ok_or_else(|| fail("expected `data` array from `sahasra enclave list`"))?;
    assert!(
        enclaves_arr
            .iter()
            .any(|item| item["name"].as_str() == Some("strict")),
        "expected `strict` enclave in `sahasra enclave list`: {enclaves_json}"
    );

    // 4. sahasra --socket <sock> --json update status (real cross-binary OTA parity)
    let ota_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["update", "status"])?;
    assert_eq!(ota_json["ok"], serde_json::json!(true));
    assert_eq!(ota_json["data"]["state"], serde_json::json!("idle"));
    assert_eq!(ota_json["data"]["channel"], serde_json::json!("stable"));

    // 5. sahasra --socket <sock> --json reload (zero-downtime config & scripts reload preserving active Hand)
    let reload_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["reload"])?;
    assert_eq!(reload_json["ok"], serde_json::json!(true));
    assert_eq!(reload_json["data"]["reloaded"], serde_json::json!(true));
    assert!(
        reload_json["data"]["active_hands_preserved"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "expected active hand to be preserved across hot-reload: {reload_json}"
    );
    assert!(
        reload_json["data"]["scripts_loaded"].as_u64().unwrap_or(0) >= 3,
        "expected >= 3 built-in scripts loaded on hot-reload: {reload_json}"
    );

    // 6. sahasra --socket <sock> --json script list (real cross-binary Script Engine parity)
    let scripts_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["script", "list"])?;
    assert_eq!(scripts_json["ok"], serde_json::json!(true));
    let scripts_arr = scripts_json["data"]
        .as_array()
        .ok_or_else(|| fail("expected `data` array from `sahasra script list`"))?;
    assert!(
        scripts_arr.len() >= 3
            && scripts_arr
                .iter()
                .any(|item| item["name"].as_str() == Some("builtin-order-pipeline")),
        "expected built-in scripts in `sahasra script list`: {scripts_json}"
    );

    // 7. sahasra --socket <sock> --json update policy (real cross-binary Auto-OTA Policy parity)
    let policy_json = run_sahasra_cli_json(cli_bin, socket_path, home_dir, &["update", "policy"])?;
    assert_eq!(policy_json["ok"], serde_json::json!(true));
    assert_eq!(
        policy_json["data"]["require_ed25519_signature"],
        serde_json::json!(true)
    );

    // 8. sahasra --socket <sock> --json script record start/status/stop (real cross-binary Recorder parity)
    let rec_start = run_sahasra_cli_json(
        cli_bin,
        socket_path,
        home_dir,
        &["script", "record", "start", expected_hand_id],
    )?;
    assert_eq!(rec_start["ok"], serde_json::json!(true));
    assert_eq!(rec_start["data"]["recording"], serde_json::json!(true));

    let rec_status = run_sahasra_cli_json(
        cli_bin,
        socket_path,
        home_dir,
        &["script", "record", "status", expected_hand_id],
    )?;
    assert_eq!(rec_status["ok"], serde_json::json!(true));
    assert_eq!(rec_status["data"]["recording"], serde_json::json!(true));

    let rec_stop = run_sahasra_cli_json(
        cli_bin,
        socket_path,
        home_dir,
        &["script", "record", "stop", expected_hand_id],
    )?;
    assert_eq!(rec_stop["ok"], serde_json::json!(true));
    assert_eq!(
        rec_stop["data"]["hand_id"],
        serde_json::json!(expected_hand_id)
    );

    Ok(())
}

#[cfg(unix)]
async fn verify_mcp_stdio_roundtrip(
    cli_bin: &Path,
    socket_path: &Path,
    home_dir: &Path,
    expected_hand_id: &str,
) -> TestResult {
    // 4. sahasra --socket <sock> mcp JSON-RPC 2.0 stdio round-trip
    let mut mcp_child = tokio::process::Command::new(cli_bin)
        .env("SAHASRA_HOME", home_dir)
        .arg("--socket")
        .arg(socket_path)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;

    let mut stdin = mcp_child
        .stdin
        .take()
        .ok_or_else(|| fail("failed to open MCP child stdin"))?;

    let frames = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"e2e-test","version":"0.1.0"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"hand_list","arguments":{}}}"#,
        "\n"
    );
    timeout(IO_TIMEOUT, stdin.write_all(frames.as_bytes())).await??;
    timeout(IO_TIMEOUT, stdin.flush()).await??;
    drop(stdin);

    let mcp_output = timeout(IO_TIMEOUT, mcp_child.wait_with_output()).await??;
    if !mcp_output.status.success() {
        return Err(fail(format!(
            "sahasra mcp exited with status {:?}",
            mcp_output.status.code()
        )));
    }

    let stdout_str = String::from_utf8(mcp_output.stdout)?;
    let mut responses: BTreeMap<u64, serde_json::Value> = BTreeMap::new();
    for line in stdout_str.lines().filter(|line| !line.trim().is_empty()) {
        let parsed: serde_json::Value = serde_json::from_str(line)?;
        if let Some(id) = parsed.get("id").and_then(serde_json::Value::as_u64) {
            responses.insert(id, parsed);
        }
    }

    let init_resp = responses
        .get(&1)
        .ok_or_else(|| fail("missing JSON-RPC response id=1 (initialize)"))?;
    assert_eq!(
        init_resp["result"]["protocolVersion"],
        serde_json::json!("2024-11-05")
    );

    let list_resp = responses
        .get(&2)
        .ok_or_else(|| fail("missing JSON-RPC response id=2 (tools/list)"))?;
    let tools = list_resp["result"]["tools"]
        .as_array()
        .ok_or_else(|| fail("expected `result.tools` array in tools/list response"))?;
    assert_eq!(tools.len(), 25);
    for required_tool in [
        "hand_create",
        "hand_list",
        "hand_inspect",
        "swarm_run",
        "sahasra_engines_matrix",
        "sahasra_audit_export",
        "sahasra_api_invoke",
        "sahasra_fleet_status",
        "sahasra_schedule_watch",
        "sahasra_system_update",
        "sahasra_system_reload",
        "sahasra_script_run",
        "sahasra_script_manage",
        "sahasra_script_record",
    ] {
        assert!(
            tools
                .iter()
                .any(|tool| tool["name"].as_str() == Some(required_tool)),
            "expected MCP tool `{required_tool}` in tools/list"
        );
    }

    let call_resp = responses
        .get(&3)
        .ok_or_else(|| fail("missing JSON-RPC response id=3 (tools/call hand_list)"))?;
    assert_ne!(call_resp["result"]["isError"], serde_json::json!(true));
    let content_text = call_resp["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| fail("expected text content in hand_list tools/call response"))?;
    let hand_list_payload: serde_json::Value = serde_json::from_str(content_text)?;
    let mcp_hands = hand_list_payload["hands"]
        .as_array()
        .ok_or_else(|| fail("expected `hands` array inside MCP hand_list payload"))?;
    assert!(
        mcp_hands
            .iter()
            .any(|item| item["hand_id"].as_str() == Some(expected_hand_id)),
        "expected live hand `{expected_hand_id}` in MCP hand_list payload: {hand_list_payload}"
    );

    Ok(())
}

#[cfg(unix)]
async fn verify_cli_and_mcp_roundtrip(
    cli_bin: &Path,
    socket_path: &Path,
    home_dir: &Path,
    expected_hand_id: &str,
) -> TestResult {
    verify_cli_json_commands(cli_bin, socket_path, home_dir, expected_hand_id)?;
    verify_mcp_stdio_roundtrip(cli_bin, socket_path, home_dir, expected_hand_id).await?;
    println!(
        "verified sahasra CLI + MCP stdio round-trip via {}",
        cli_bin.display()
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn e2e_real_daemon_binary_cli_and_mcp_stdio_roundtrip() -> TestResult {
    let tmp_home = tempfile::tempdir()?;
    let enclaves_dir = tmp_home.path().join("enclaves");
    fs::create_dir_all(&enclaves_dir)?;

    let mut strict_enclave = EnclaveConfig::default_for("strict");
    strict_enclave.network.routing_mode = RoutingMode::Direct;
    strict_enclave.network.deny_domains = vec!["denied.binary.test".to_owned()];
    fs::write(
        enclaves_dir.join("strict.toml"),
        strict_enclave.to_toml_string()?,
    )?;

    let socket_path = tmp_home.path().join("sahasrad.sock");
    let stderr_log = tmp_home.path().join("sahasrad.stderr.log");
    let stderr_file = fs::File::create(&stderr_log)?;

    let daemon_bin = PathBuf::from(env!("CARGO_BIN_EXE_sahasrad"));
    let child = Command::new(&daemon_bin)
        .env("SAHASRA_HOME", tmp_home.path())
        .arg("--driver")
        .arg("simulated")
        .arg("--socket")
        .arg(&socket_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file))
        .spawn()?;
    let mut daemon_guard = ChildGuard::new(child);

    let health = wait_for_child_health(&socket_path, &mut daemon_guard, &stderr_log).await?;
    assert_eq!(health.status, "ok");
    assert_eq!(health.edition, Edition::Community);
    assert_eq!(health.driver.as_deref(), Some("simulated"));

    // Create hand in auto-loaded "strict" enclave and verify denied.binary.test is blocked
    let create_req = CreateHandRequest {
        name: "binary-e2e-hand".to_owned(),
        enclave: "strict".to_owned(),
        url: None,
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, create_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_uds_json(&socket_path, Method::POST, "/v1/hands", &create_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let created_hand = require_ok(create_env, "binary daemon create hand")?;

    let nav_uri = format!("/v1/hands/{}/navigate", created_hand.hand_id);
    let blocked_nav = NavigateRequest {
        url: Some("https://denied.binary.test/secret".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, nav_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_uds_json(&socket_path, Method::POST, &nav_uri, &blocked_nav).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let nav_err = require_err(nav_env, "binary daemon blocked navigate")?;
    assert_eq!(nav_err.code, ErrorCode::NetworkBlocked);

    // Verify <SAHASRA_HOME>/state.db exists and opens as SQLite WAL with persisted audit rows
    let db_path = tmp_home.path().join("state.db");
    assert!(
        db_path.is_file(),
        "expected SQLite vault at `{}`",
        db_path.display()
    );
    let vault = VaultStore::open(&db_path).await?;
    assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");
    let strict_audits = vault.list_audit_records(Some("strict"), 50).await?;
    assert!(
        strict_audits.iter().any(|rec| rec.outcome == "block"),
        "expected persisted `block` audit row in state.db for `strict`"
    );
    vault.close().await;

    // Exercise compiled `sahasra` CLI + MCP stdio bridge when binary is present
    let cli_bin = daemon_bin.parent().map(|parent| parent.join("sahasra"));
    if let Some(cli_path) = cli_bin.filter(|path| path.is_file()) {
        verify_cli_and_mcp_roundtrip(
            &cli_path,
            &socket_path,
            tmp_home.path(),
            created_hand.hand_id.as_str(),
        )
        .await?;
    }

    daemon_guard.terminate();
    Ok(())
}

// ============================================================================
// Test 4 — Direct Cross-Crate Integration (Core + Proto + Vault + Net + Runtime + Swarm)
// ============================================================================

fn build_portal_mock_page() -> MockPage {
    MockPage::new(
        "https://portal.example.com/orders",
        "Orders Portal",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Pending Orders".to_owned(),
                backend_dom_node_id: Some(10),
                bounds: Some(BoundingBox {
                    x: 16.0,
                    y: 16.0,
                    width: 320.0,
                    height: 36.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Order filter".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(11),
                bounds: Some(BoundingBox {
                    x: 16.0,
                    y: 72.0,
                    width: 240.0,
                    height: 32.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Apply filter".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(12),
                bounds: Some(BoundingBox {
                    x: 264.0,
                    y: 72.0,
                    width: 110.0,
                    height: 32.0,
                }),
                ..RawAxNode::default()
            },
        ],
    )
}

async fn exercise_proto_and_budget_components(page: &MockPage) -> TestResult {
    // 1. Direct sahasra-proto SnapshotEngine + MockBrowserDriver round-trip
    let mut engine = SnapshotEngine::new();
    let proto_hand = HandId::new("h-proto");
    let snap = engine.capture(
        &proto_hand,
        &page.url,
        &page.title,
        &page.nodes,
        &SnapshotRequest::default(),
    );
    assert_eq!(snap.rev, 1);
    assert_eq!(snap.nodes.len(), 3);
    assert_eq!(snap.nodes[1].handle, "@h-proto:e2");

    let driver = MockBrowserDriver::new().with_page(page.clone());
    let nav = driver.navigate(&page.url).await?;
    assert_eq!(nav.title, "Orders Portal");
    let driver_snap = driver
        .snapshot(&proto_hand, &SnapshotRequest::default())
        .await?;
    assert_eq!(driver_snap.nodes.len(), 3);

    // 2. Direct sahasra-runtime RamGovernor watermarks + LRU eviction
    let sampler = Arc::new(FakeMemorySampler::new());
    let governor = RamGovernor::new(
        RamGovernorConfig {
            max_ram_mb: 512,
            ..RamGovernorConfig::default()
        },
        Arc::clone(&sampler) as Arc<dyn sahasra_runtime::MemorySampler>,
    )?;
    sampler.set_pid_rss(101, 200);
    assert_eq!(
        governor.evaluate(&[101], &[]).watermark,
        RamWatermark::Normal
    );
    sampler.set_pid_rss(101, 390);
    assert_eq!(governor.evaluate(&[101], &[]).watermark, RamWatermark::Warn);
    sampler.set_pid_rss(101, 460);

    let now = chrono::Utc::now();
    let candidates = vec![
        EvictionCandidate {
            hand_id: HandId::new("h-old"),
            state: HandState::Running,
            rss_mb: 192,
            last_active_at: now - chrono::Duration::seconds(600),
            pinned: false,
            in_takeover: false,
        },
        EvictionCandidate {
            hand_id: HandId::new("h-pinned"),
            state: HandState::Running,
            rss_mb: 192,
            last_active_at: now - chrono::Duration::seconds(900),
            pinned: true,
            in_takeover: false,
        },
    ];
    let assessment = governor.evaluate(&[101], &candidates);
    assert_eq!(assessment.watermark, RamWatermark::Critical);
    assert_eq!(assessment.recommended_evictions, vec![HandId::new("h-old")]);

    Ok(())
}

async fn exercise_net_and_swarm_components(
    vault: &VaultStore,
    enclave: &EnclaveConfig,
) -> TestResult {
    // 3. Direct sahasra-net NetworkPolicyEvaluator + NetworkAuditLog -> VaultStore SqliteAuditSink
    let evaluator = NetworkPolicyEvaluator::new(enclave.network.clone());
    assert!(matches!(
        evaluator.evaluate("portal.example.com", 443),
        NetworkDecision::Allow {
            routing: RoutingMode::Direct,
            ..
        }
    ));
    let blocked_decision = evaluator.evaluate("exfil.corp.test", 443);
    assert!(blocked_decision.is_blocked());

    let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41_234);
    let net_args = chromium_network_args(&enclave.network, Some(proxy_addr));
    assert!(
        net_args
            .iter()
            .any(|arg| arg.starts_with("--proxy-server="))
    );
    assert!(
        net_args
            .iter()
            .any(|arg| arg.starts_with("--host-resolver-rules="))
    );

    let net_log = NetworkAuditLog::new(16);
    let net_event = NetworkAuditEvent::blocked(
        &enclave.enclave.name,
        "CONNECT",
        "exfil.corp.test",
        443,
        blocked_decision
            .reason()
            .unwrap_or("blocked by deny_domains"),
        2,
    );
    net_log.record(net_event.clone());
    let sink = vault.audit_sink();
    sink.record(&net_event.to_audit_record(Some(HandId::new("h1")), "cross-crate-test"))
        .await?;

    // 4. Direct sahasra-swarm SwarmOrchestrator + MockHandExecutor -> VaultStore persistence
    let mock_executor = Arc::new(MockHandExecutor::new().with_default_output("done"));
    mock_executor.set_behavior(
        "task-blocked",
        MockTaskBehavior::AlwaysFail {
            error_message: "blocked by enclave network policy".to_owned(),
            retryable: false,
            delay_ms: 1,
        },
    );
    let orchestrator = SwarmOrchestrator::new(
        mock_executor,
        EntitlementGate::community(),
        SwarmSchedulerConfig::default(),
    )?;
    let swarm_status = orchestrator
        .run_swarm(SwarmRunRequest {
            concurrency: 2,
            enclave: enclave.enclave.name.clone(),
            tasks: vec![
                SwarmTaskSpec {
                    id: "task-ok".to_owned(),
                    name: Some("portal-check".to_owned()),
                    enclave: None,
                    url: "https://portal.example.com/orders".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: Some(10),
                },
                SwarmTaskSpec {
                    id: "task-blocked".to_owned(),
                    name: Some("exfil-attempt".to_owned()),
                    enclave: None,
                    url: "https://exfil.corp.test/drop".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: Some(10),
                },
            ],
        })
        .await?;
    assert_eq!(swarm_status.total, 2);
    assert_eq!(swarm_status.completed, 1);
    assert_eq!(swarm_status.failed, 1);
    assert!(
        swarm_status
            .results
            .iter()
            .any(|res| res.task_id == "task-ok" && res.state == SwarmTaskState::Succeeded)
    );
    assert!(
        swarm_status
            .results
            .iter()
            .any(|res| res.task_id == "task-blocked" && res.state == SwarmTaskState::Failed)
    );

    vault.upsert_swarm_status(&swarm_status).await?;
    let reloaded = vault
        .get_swarm_status(&swarm_status.swarm_id)
        .await?
        .ok_or_else(|| fail("expected persisted swarm status in VaultStore"))?;
    assert_eq!(reloaded, swarm_status);

    Ok(())
}

async fn exercise_supervisor_lifecycle(
    supervisor: &RuntimeSupervisor,
    page: &MockPage,
    auth: &AuthContext,
) -> TestResult<HandId> {
    let created = supervisor
        .create_hand(
            auth,
            CallerSource::HumanLocal,
            CreateHandRequest {
                name: "orders-hand".to_owned(),
                enclave: "corp-ops".to_owned(),
                url: Some("https://portal.example.com/orders".to_owned()),
                engine_mode: EngineMode::Full,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            },
        )
        .await?;
    assert_eq!(created.hand_id, HandId::new("h1"));
    assert_eq!(created.state, HandState::Running);

    // Exercise sahasra-proto MockBrowserDriver full + act + diff snapshot loop for h1
    let driver = MockBrowserDriver::new().with_page(page.clone());
    let _ = driver.navigate("https://portal.example.com/orders").await?;
    let full = driver
        .snapshot(&created.hand_id, &SnapshotRequest::default())
        .await?;
    assert_eq!(full.nodes.len(), 3);
    assert_eq!(full.nodes[1].handle, "@h1:e2");

    let act_resp = driver
        .act(
            &created.hand_id,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: "@h1:e2".to_owned(),
                        text: "priority:high".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: "@h1:e3".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act_resp.applied, 2);

    let diff = driver
        .snapshot(
            &created.hand_id,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(full.rev),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(diff.changed);
    assert!(diff.text.contains("priority:high"));

    // Zero-restart Takeover acquire + resume via RuntimeSupervisor
    let (paused, lease) = supervisor
        .acquire_takeover(
            &created.hand_id,
            "e2e-operator",
            Some("2FA check".to_owned()),
            false,
        )
        .await?;
    assert_eq!(paused.state, HandState::Paused);
    let (resumed_takeover, release) = supervisor
        .resume_hand(
            &created.hand_id,
            Some(&lease.token),
            "e2e-operator",
            Some("2FA passed".to_owned()),
            true,
        )
        .await?;
    assert_eq!(resumed_takeover.state, HandState::Running);
    assert!(release.is_some());

    // Hibernate -> persists JSON checkpoint on disk -> Resume brings Hand back Running
    let (hibernated, checkpoint_path) = supervisor
        .hibernate_hand(&created.hand_id, Some("idle eviction test".to_owned()))
        .await?;
    assert_eq!(hibernated.state, HandState::Hibernated);
    assert!(checkpoint_path.exists());

    let (resumed, _) = supervisor
        .resume_hand(
            &created.hand_id,
            None,
            "e2e-operator",
            Some("resumed after hibernation".to_owned()),
            true,
        )
        .await?;
    assert_eq!(resumed.state, HandState::Running);
    Ok(created.hand_id)
}

#[tokio::test]
async fn e2e_runtime_proto_vault_net_swarm_cross_crate_integration() -> TestResult {
    let dir = tempfile::tempdir()?;
    let paths = SahasraPaths::from_home(dir.path().to_path_buf());
    let vault = VaultStore::open(&paths.db_path).await?;
    assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");

    let page = build_portal_mock_page();
    exercise_proto_and_budget_components(&page).await?;

    let mut enclave = EnclaveConfig::default_for("corp-ops");
    enclave.network.isolation_level = IsolationLevel::L2;
    enclave.network.routing_mode = RoutingMode::Direct;
    enclave.network.deny_domains = vec!["exfil.corp.test".to_owned()];

    // RuntimeSupervisor (sahasra-runtime) + VaultStore SqliteAuditSink (sahasra-vault)
    let fake_sampler = Arc::new(FakeMemorySampler::new());
    let supervisor = RuntimeSupervisor::builder(GlobalConfig::default(), paths)
        .with_process_launcher(Arc::new(FakeProcessLauncher::new()))
        .with_memory_sampler(fake_sampler)
        .with_browser_binary_override(dir.path().join("fake-chromium"))
        .with_audit_sink(Arc::new(vault.audit_sink()))
        .build()?;

    let auth = AuthContext::local_community("e2e-operator");
    let hand_id = exercise_supervisor_lifecycle(&supervisor, &page, &auth).await?;

    exercise_net_and_swarm_components(&vault, &enclave).await?;

    let audits = vault.list_audit_records(Some("corp-ops"), 50).await?;
    assert!(audits.iter().any(|rec| rec.action == "hand.create"));
    assert!(
        audits
            .iter()
            .any(|rec| rec.action == "hand.takeover.acquire")
    );
    assert!(audits.iter().any(|rec| rec.action == "hand.hibernate"));
    assert!(
        audits
            .iter()
            .any(|rec| rec.action == "network.connect" && rec.outcome == "block")
    );

    let closed = supervisor
        .close_hand(&hand_id, Some("e2e done".to_owned()))
        .await?;
    assert_eq!(closed.state, HandState::Closed);
    vault.close().await;
    Ok(())
}
