//! Integration tests for Phase 4–7 Ecosystem Control Plane APIs in `sahasrad`:
//! 1. Durable DAG checkpoint persistence & crash/failure resume (`POST /v1/dags/runs/{id}/resume`).
//! 2. Multi-Engine Capability Matrix (`GET /v1/engines`).
//! 3. Honest Enclave L3 Isolation reporting (`GET /v1/enclaves/{name}/isolation`) paired with
//!    a live enclave loopback proxy.
//! 4. Tamper-evident hash-chained Audit Export (`GET /v1/audit/export`) in JSONL and RFC 4180 CSV.
//! 5. Enclave-governed `ApiHand` (`POST /v1/hands/api/invoke`) against a real local TCP HTTP server.
//! 6. Enclave-governed `McpHand` (`POST /v1/hands/mcp/call`) with mock allowlist & policy guards.
//! 7. Supervised `DesktopHand` (`POST /v1/hands/desktop/action`) with approval & fail-closed OS guards.
//! 8. Offline Ed25519 License Verify & Activate (`POST /v1/license/verify`, `POST /v1/license/activate`,
//!    `GET /v1/license`, `GET /v1/health`).
//! 9. Team RBAC bearer-token lifecycle (`GET /v1/rbac/status`, `POST /v1/rbac/tokens`) verifying
//!    SHA-256-only storage and zero secret leakage into audit exports.
//! 10. Cloud Hybrid Fleet registry & entitled placement (`GET/POST /v1/fleet/nodes`,
//!     `DELETE /v1/fleet/nodes/{id}`, `POST /v1/fleet/plan`).
//! 11. `LiveChromiumBackend` control-plane parity smoke test across Phase 7 endpoints.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use sahasra_core::{
    ApiEnvelope, ApiErrorBody, BrowserEngine, CloudNodeHealth, CloudNodeSpec, CreateHandRequest,
    Edition, EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, FleetPlacementDecision,
    FleetSnapshot, GlobalConfig, HandSummary, HealthResponse, InteractionMode,
    LicenseStatusResponse, OverflowMode, OverflowTarget, RbacRole, RoutingMode, load_license_file,
    sha256_hex,
};
use sahasra_net::PreflightCheckStatus;
use sahasra_runtime::{
    ApiHttpMethod, ApiRequestSpec, ApiResponseResult, DesktopAction, DesktopActionResult,
    EngineMatrixReport, McpToolCallResult, NATIVE_HTTP_ECO_ENGINE_ID,
};
use sahasra_swarm::{DagCheckpoint, DagNodeStatus};
use sahasra_vault::{SignedAuditEntry, verify_hash_chain};
use sahasrad::{
    ApiHandInvokeRequest, AppState, AuditExportResponse, ControlPlaneBackend, DagNodeSpecDto,
    DagResumeRequest, DagRunRequest, DagRunSummary, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, EnclaveProxyStatus, FleetPlanRequest,
    LicenseKeyRequest, LicenseVerifyResponse, LiveChromiumBackend, LocalDaemonBackend,
    McpHandCallRequest, MintTokenRequest, MintTokenResponse, RbacStatusResponse,
    RegisterFleetNodeRequest, StartProxyRequest, build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Deterministic RFC 8032 Ed25519 test verifying key (public key for seed `[0x42; 32]`).
const TEST_LICENSE_KEY_ID: &str = "test-ed25519-v1";
const TEST_LICENSE_VK_B64: &str = "IVL40Zt5HSRFMkLhXy6rbLfP-ntqXtMAl5YOBpiB2xI";

/// Real Ed25519-signed `CloudHybrid` license (`lic_test_cloud_002`, 10 seats, expires 2099-12-31).
const TEST_CLOUD_LICENSE_KEY: &str = "SAHASRA-LIC-V1.test-ed25519-v1.eyJsaWNlbnNlX2lkIjoibGljX3Rlc3RfY2xvdWRfMDAyIiwiZWRpdGlvbiI6ImNsb3VkX2h5YnJpZCIsImhvbGRlciI6ImNsb3VkLW9wc0BzYWhhc3JhLmRldiIsInNlYXRzIjoxMCwiaXNzdWVkX2F0IjoiMjAyNi0wMS0wMVQwMDowMDowMFoiLCJleHBpcmVzX2F0IjoiMjA5OS0xMi0zMVQyMzo1OTo1OVoiLCJhbGxvd2VkX2ZlYXR1cmVzIjpbXSwibWFqb3JfdmVyc2lvbl9jYXAiOm51bGx9.4D1OAlPXc077ToNQ3AoToOrmMw1Bg5CfJunPzO2WSoWicwoUi49cbzLvnygoH6rc-VS7EQzZhG-VHsr8OYjvCA";

const EXPECTED_CSV_HEADER: &str = "sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash\r\n";

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}

async fn send_request_raw<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    body_bytes: Option<Vec<u8>>,
    extra_headers: &[(&str, &str)],
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let body = if let Some(bytes) = body_bytes {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(bytes)
    } else {
        Body::empty()
    };

    let request = builder.body(body)?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let raw_value: Value = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode raw JSON for {uri} (HTTP {status}): {err}; body={}",
            String::from_utf8_lossy(&bytes)
        ))
    })?;
    let envelope: ApiEnvelope<Resp> = serde_json::from_value(raw_value.clone()).map_err(|err| {
        fail(format!(
            "failed to decode ApiEnvelope for {uri} (HTTP {status}): {err}; raw={raw_value}"
        ))
    })?;
    Ok((status, envelope, raw_value))
}

async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    payload: &Req,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    let bytes = serde_json::to_vec(payload)?;
    send_request_raw(router, method, uri, Some(bytes), &[]).await
}

async fn send_get<Resp: DeserializeOwned>(
    router: &Router,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    send_request_raw(router, Method::GET, uri, None, &[]).await
}

async fn send_get_with_auth<Resp: DeserializeOwned>(
    router: &Router,
    uri: &str,
    auth_header: &str,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    send_request_raw(
        router,
        Method::GET,
        uri,
        None,
        &[(header::AUTHORIZATION.as_str(), auth_header)],
    )
    .await
}

async fn send_empty_post<Resp: DeserializeOwned>(
    router: &Router,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    send_request_raw(router, Method::POST, uri, None, &[]).await
}

async fn send_delete<Resp: DeserializeOwned>(
    router: &Router,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, Value)> {
    send_request_raw(router, Method::DELETE, uri, None, &[]).await
}

fn require_ok<'a, T>(
    envelope: ApiEnvelope<T>,
    raw_envelope: &'a Value,
    context: &str,
) -> TestResult<(T, &'a Value)> {
    if !envelope.ok {
        return Err(fail(format!(
            "{context}: expected ok=true, got error={:?}",
            envelope.error
        )));
    }
    if envelope.error.is_some() {
        return Err(fail(format!("{context}: expected error=None when ok=true")));
    }
    let typed = envelope
        .data
        .ok_or_else(|| fail(format!("{context}: expected data=Some(_)")))?;
    let raw_data = raw_envelope.get("data").ok_or_else(|| {
        fail(format!(
            "{context}: missing `data` field in raw JSON envelope"
        ))
    })?;
    Ok((typed, raw_data))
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

fn assert_exact_json_keys(value: &Value, expected: &[&str], context: &str) -> TestResult {
    let map = value
        .as_object()
        .ok_or_else(|| fail(format!("{context}: expected JSON object, got {value}")))?;
    let actual: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
    if actual != expected_set {
        return Err(fail(format!(
            "{context}: JSON key mismatch; expected {expected_set:?}, got {actual:?}"
        )));
    }
    Ok(())
}

fn dag_cli_node(
    id: &str,
    command: Vec<String>,
    env: BTreeMap<String, String>,
    depends_on: Vec<&str>,
) -> DagNodeSpecDto {
    DagNodeSpecDto {
        id: id.to_owned(),
        name: None,
        kind: "cli".to_owned(),
        enclave: None,
        url: None,
        actions: Vec::new(),
        command,
        env,
        prompt: None,
        required_reviewers: 0,
        depends_on: depends_on.into_iter().map(ToOwned::to_owned).collect(),
        timeout_ms: Some(10_000),
        retry_max: 0,
    }
}

fn build_gated_dag_request(name: &str, counter_path: &Path, gate_path: &Path) -> DagRunRequest {
    let mut step1_env = BTreeMap::new();
    step1_env.insert(
        "COUNTER_FILE".to_owned(),
        counter_path.to_string_lossy().into_owned(),
    );
    let step1 = dag_cli_node(
        "step1",
        vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "printf x >> \"$COUNTER_FILE\" && printf 'step1-ok'".to_owned(),
        ],
        step1_env,
        vec![],
    );

    let mut step2_env = BTreeMap::new();
    step2_env.insert(
        "GATE_FILE".to_owned(),
        gate_path.to_string_lossy().into_owned(),
    );
    let step2 = dag_cli_node(
        "step2",
        vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "test -f \"$GATE_FILE\" && printf 'step2-ok:{{upstream.step1.output}}'".to_owned(),
        ],
        step2_env,
        vec!["step1"],
    );

    let step3 = dag_cli_node(
        "step3",
        vec![
            "echo".to_owned(),
            "step3-ok:{{upstream.step2.output}}".to_owned(),
        ],
        BTreeMap::new(),
        vec!["step2"],
    );

    DagRunRequest {
        name: name.to_owned(),
        concurrency: 1,
        enclave: Some("default".to_owned()),
        nodes: vec![step1, step2, step3],
    }
}

fn tamper_license_key(valid_key: &str) -> TestResult<String> {
    let mut tampered = valid_key.to_owned();
    let last = tampered
        .pop()
        .ok_or_else(|| fail("license key must not be empty"))?;
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    Ok(tampered)
}

fn fleet_node_request(
    node_id: &str,
    region: &str,
    total_ram_mb: u64,
    used_ram_mb: u64,
    active_hands: u32,
    max_hands: u32,
) -> RegisterFleetNodeRequest {
    RegisterFleetNodeRequest {
        node_id: node_id.to_owned(),
        region: region.to_owned(),
        endpoint_url: format!("https://{node_id}.cloud.sahasra.internal:8443"),
        total_ram_mb,
        used_ram_mb,
        active_hands,
        max_hands,
        supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
        health: CloudNodeHealth::Healthy,
        labels: BTreeMap::from([("tier".to_owned(), "burst".to_owned())]),
    }
}

struct LocalJsonServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    shutdown: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl LocalJsonServer {
    async fn start(json_body: String) -> TestResult<Self> {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
        let addr = listener.local_addr()?;
        let hits = Arc::new(AtomicUsize::new(0));
        let loop_hits = Arc::clone(&hits);
        let shutdown = CancellationToken::new();
        let loop_shutdown = shutdown.clone();

        let task = tokio::spawn(async move {
            let response_bytes = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                json_body.len()
            )
            .into_bytes();

            loop {
                tokio::select! {
                    () = loop_shutdown.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else {
                            break;
                        };
                        loop_hits.fetch_add(1, Ordering::SeqCst);
                        let payload = response_bytes.clone();
                        tokio::spawn(async move {
                            let mut buf = [0_u8; 4096];
                            let _ = stream.read(&mut buf).await;
                            let _ = stream.write_all(&payload).await;
                            let _ = stream.flush().await;
                            let _ = stream.shutdown().await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            hits,
            shutdown,
            task: Some(task),
        })
    }

    fn hit_count(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    async fn stop(mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            let _ = timeout(Duration::from_secs(2), task).await;
        }
    }
}

impl Drop for LocalJsonServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ============================================================================
// 1. DAG Durable Checkpoint & Crash/Failure Resume (POST /v1/dags/runs/{id}/resume)
// ============================================================================

async fn assert_dag_resume_edge_cases(
    router: &Router,
    existing_run_id: &str,
    tmp_dir: &Path,
) -> TestResult {
    // Empty body resume on a second failed run recovers using stored concurrency.
    let counter2 = tmp_dir.join("step1_empty_body.counter");
    let gate2 = tmp_dir.join("step2_empty_body.gate");
    let req2 = build_gated_dag_request("empty-body-resume", &counter2, &gate2);
    let (status, env, _): (StatusCode, ApiEnvelope<DagRunSummary>, Value) =
        send_json(router, Method::POST, "/v1/dags/runs", &req2).await?;
    assert_eq!(status, StatusCode::CREATED);
    let failed2 = env
        .data
        .ok_or_else(|| fail("expected failed DAG summary for empty-body test"))?;
    assert_eq!(failed2.state, "failed");
    assert_eq!(failed2.completed_nodes, 1);

    std::fs::write(&gate2, b"ok")?;
    let resume2_uri = format!("/v1/dags/runs/{}/resume", failed2.run_id);
    let (status, env, raw): (StatusCode, ApiEnvelope<DagRunSummary>, Value) =
        send_empty_post(router, &resume2_uri).await?;
    assert_eq!(status, StatusCode::OK);
    let (resumed2, _) = require_ok(env, &raw, "empty-body DAG resume")?;
    assert_eq!(resumed2.state, "completed");
    assert_eq!(resumed2.completed_nodes, 3);
    assert_eq!(std::fs::read_to_string(&counter2)?, "x");

    // concurrency == 0 -> 400 InvalidConfig.
    let zero_uri = format!("/v1/dags/runs/{existing_run_id}/resume");
    let zero_req = DagResumeRequest {
        concurrency: Some(0),
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(router, Method::POST, &zero_uri, &zero_req).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        require_err(env, "resume concurrency=0")?.code,
        ErrorCode::InvalidConfig
    );

    // Unknown run id -> 404 HandNotFound.
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_empty_post(router, "/v1/dags/runs/dag-does-not-exist/resume").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        require_err(env, "resume unknown run")?.code,
        ErrorCode::HandNotFound
    );

    Ok(())
}

const DAG_SUMMARY_KEYS: &[&str] = &[
    "run_id",
    "workflow_name",
    "state",
    "enclaves",
    "pending_gates",
    "failed_nodes",
    "total_nodes",
    "completed_nodes",
    "executed_waves",
    "nodes",
    "checkpoint",
    "created_at",
    "updated_at",
];

#[tokio::test]
async fn rest_dag_durable_checkpoint_and_crash_resume() -> TestResult {
    let dir = tempfile::tempdir()?;
    let ckpt_dir = dir.path().join("dag-checkpoints");
    let counter_path = dir.path().join("step1.counter");
    let gate_path = dir.path().join("step2.gate");

    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-dag-resume-test.sock",
    )
    .with_dag_checkpoint_dir(ckpt_dir.clone());
    let router = build_router(AppState::from_local(backend));

    let dag_req = build_gated_dag_request("crash-resume-pipeline", &counter_path, &gate_path);
    let (status, start_env, start_raw): (StatusCode, ApiEnvelope<DagRunSummary>, Value) =
        send_json(&router, Method::POST, "/v1/dags/runs", &dag_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let (failed, start_data) = require_ok(start_env, &start_raw, "POST /v1/dags/runs")?;
    assert_exact_json_keys(start_data, DAG_SUMMARY_KEYS, "DagRunSummary failed wire")?;
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.failed_nodes, vec!["step2".to_owned()]);
    assert_eq!(failed.completed_nodes, 1);
    assert_eq!(failed.total_nodes, 3);
    assert_eq!(std::fs::read_to_string(&counter_path)?, "x");

    let ckpt_path = ckpt_dir.join(format!("{}.dag.json", failed.run_id));
    assert!(ckpt_path.is_file(), "expected checkpoint file on disk");
    let saved_failed = DagCheckpoint::load_from_path(&ckpt_path)?;
    assert_eq!(saved_failed, failed.checkpoint);
    assert_eq!(
        saved_failed
            .nodes
            .get("step1")
            .map(|n| (n.status, n.attempts)),
        Some((DagNodeStatus::Succeeded, 1))
    );
    assert_eq!(
        saved_failed
            .nodes
            .get("step2")
            .map(|n| (n.status, n.attempts)),
        Some((DagNodeStatus::Failed, 1))
    );

    // Satisfy external gate and resume with explicit concurrency override.
    std::fs::write(&gate_path, b"ready")?;
    let resume_uri = format!("/v1/dags/runs/{}/resume", failed.run_id);
    let (status, resume_env, resume_raw): (StatusCode, ApiEnvelope<DagRunSummary>, Value) =
        send_json(
            &router,
            Method::POST,
            &resume_uri,
            &DagResumeRequest {
                concurrency: Some(2),
            },
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (resumed, resume_data) =
        require_ok(resume_env, &resume_raw, "POST /v1/dags/runs/{id}/resume")?;
    assert_exact_json_keys(resume_data, DAG_SUMMARY_KEYS, "DagRunSummary resumed wire")?;
    assert_eq!(resumed.state, "completed");
    assert!(resumed.failed_nodes.is_empty());
    assert_eq!(resumed.completed_nodes, 3);
    assert_eq!(std::fs::read_to_string(&counter_path)?, "x");

    let step1 = resumed
        .nodes
        .iter()
        .find(|n| n.node_id == "step1")
        .ok_or_else(|| fail("missing step1 node after resume"))?;
    assert_eq!(step1.status, DagNodeStatus::Succeeded);
    assert_eq!(step1.attempts, 1);

    let saved_completed = DagCheckpoint::load_from_path(&ckpt_path)?;
    assert_eq!(saved_completed, resumed.checkpoint);
    for node_id in ["step1", "step2", "step3"] {
        assert_eq!(
            saved_completed.nodes.get(node_id).map(|n| n.status),
            Some(DagNodeStatus::Succeeded)
        );
    }

    assert_dag_resume_edge_cases(&router, &failed.run_id, dir.path()).await?;
    Ok(())
}

// ============================================================================
// 2. Multi-Engine Capability Matrix (GET /v1/engines)
// ============================================================================

#[tokio::test]
async fn rest_engine_matrix_reports_exact_wire_shape_and_builtin_eco() -> TestResult {
    let router = build_router(AppState::local_default(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-engines-test.sock",
    ));

    let (status, env, raw): (StatusCode, ApiEnvelope<EngineMatrixReport>, Value) =
        send_get(&router, "/v1/engines").await?;
    assert_eq!(status, StatusCode::OK);
    let (report, raw_data) = require_ok(env, &raw, "GET /v1/engines")?;

    assert_exact_json_keys(
        raw_data,
        &[
            "host_os",
            "host_arch",
            "default_full_engine",
            "default_eco_engine",
            "entries",
        ],
        "EngineMatrixReport wire shape",
    )?;
    assert_eq!(report.host_os, std::env::consts::OS);
    assert_eq!(report.host_arch, std::env::consts::ARCH);
    assert!(!report.default_full_engine.is_empty());
    assert!(!report.default_eco_engine.is_empty());
    assert_eq!(report.entries.len(), 6);

    let raw_entries = raw_data
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("EngineMatrixReport.entries must be a JSON array"))?;
    assert_eq!(raw_entries.len(), 6);
    for entry in raw_entries {
        assert_exact_json_keys(
            entry,
            &[
                "engine_id",
                "engine",
                "engine_mode",
                "available",
                "built_in",
                "byob_agpl_external",
                "binary_path",
                "discovery_source",
                "license",
                "supports_zero_restart_takeover",
                "cold_start_class",
                "notes",
            ],
            "EngineMatrixEntry wire shape",
        )?;
    }

    let native = report
        .entry(NATIVE_HTTP_ECO_ENGINE_ID)
        .ok_or_else(|| fail("missing native_http_eco entry"))?;
    assert!(native.available);
    assert!(native.built_in);
    assert_eq!(native.license, "Apache-2.0");

    Ok(())
}

// ============================================================================
// 3. Enclave L3 Isolation (GET /v1/enclaves/{name}/isolation)
// ============================================================================

#[tokio::test]
async fn rest_enclave_isolation_tracks_live_loopback_proxy() -> TestResult {
    let router = build_router(AppState::local_default(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-isolation-test.sock",
    ));

    let (status, env, raw): (StatusCode, ApiEnvelope<EnclaveIsolationReport>, Value) =
        send_get(&router, "/v1/enclaves/default/isolation").await?;
    assert_eq!(status, StatusCode::OK);
    let (before, before_raw) = require_ok(env, &raw, "GET /v1/enclaves/default/isolation")?;
    assert_exact_json_keys(
        before_raw,
        &[
            "enclave",
            "isolation_level",
            "host_capabilities",
            "preflight",
            "l3_plan",
        ],
        "EnclaveIsolationReport wire shape (before proxy)",
    )?;
    assert_eq!(before.enclave, "default");
    assert_eq!(before.host_capabilities.os, std::env::consts::OS);
    assert_eq!(before.l3_plan.enclave_name, "default");
    assert_eq!(
        before.l3_plan.loopback_proxy_addr,
        SocketAddr::from(([127, 0, 0, 1], 18_080))
    );

    // Start a real loopback proxy on `default`.
    let (status, proxy_env, proxy_raw): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, Value) =
        send_json(
            &router,
            Method::POST,
            "/v1/enclaves/default/proxy/start",
            &StartProxyRequest::default(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (started, _) = require_ok(proxy_env, &proxy_raw, "POST proxy/start")?;
    assert!(started.running);
    let live_addr: SocketAddr = started
        .listen_addr
        .as_deref()
        .ok_or_else(|| fail("started proxy must report listen_addr"))?
        .parse()?;

    // Re-query isolation and verify live proxy address propagates into preflight and L3 plan.
    let (status, after_env, after_raw): (StatusCode, ApiEnvelope<EnclaveIsolationReport>, Value) =
        send_get(&router, "/v1/enclaves/default/isolation").await?;
    assert_eq!(status, StatusCode::OK);
    let (after, after_data) = require_ok(after_env, &after_raw, "GET isolation with live proxy")?;
    assert_exact_json_keys(
        after_data,
        &[
            "enclave",
            "isolation_level",
            "host_capabilities",
            "preflight",
            "l3_plan",
        ],
        "EnclaveIsolationReport wire shape (after proxy)",
    )?;
    let proxy_check = after
        .preflight
        .item("loopback_proxy_addr")
        .ok_or_else(|| fail("missing preflight item `loopback_proxy_addr`"))?;
    assert_eq!(proxy_check.status, PreflightCheckStatus::Pass);
    assert_eq!(after.l3_plan.loopback_proxy_addr, live_addr);

    // Cleanly stop the proxy.
    let (status, stop_env, stop_raw): (StatusCode, ApiEnvelope<EnclaveProxyStatus>, Value) =
        send_empty_post(&router, "/v1/enclaves/default/proxy/stop").await?;
    assert_eq!(status, StatusCode::OK);
    let (stopped, _) = require_ok(stop_env, &stop_raw, "POST proxy/stop")?;
    assert!(!stopped.running);

    Ok(())
}

// ============================================================================
// 4. Tamper-Evident Audit Export (GET /v1/audit/export)
// ============================================================================

#[tokio::test]
async fn rest_audit_export_supports_jsonl_csv_filters_and_chain_verification() -> TestResult {
    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-audit-export-test.sock",
    );
    backend
        .register_enclave(EnclaveConfig::default_for("work"))
        .await?;
    let router = build_router(AppState::from_local(backend));

    // Generate audit records across both `default` and `work` enclaves.
    for (name, enclave) in [
        ("default-h1", "default"),
        ("default-h2", "default"),
        ("default-h3", "default"),
        ("work-h1", "work"),
    ] {
        let req = CreateHandRequest {
            name: name.to_owned(),
            enclave: enclave.to_owned(),
            url: None,
            engine_mode: EngineMode::Eco,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        };
        let (status, env, raw): (StatusCode, ApiEnvelope<HandSummary>, Value) =
            send_json(&router, Method::POST, "/v1/hands", &req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let _ = require_ok(env, &raw, "create hand for audit export")?;
    }

    // 1. JSONL export across all enclaves + independent hash-chain verification.
    let (status, jsonl_env, jsonl_raw): (StatusCode, ApiEnvelope<AuditExportResponse>, Value) =
        send_get(&router, "/v1/audit/export?format=jsonl").await?;
    assert_eq!(status, StatusCode::OK);
    let (jsonl, jsonl_data) = require_ok(jsonl_env, &jsonl_raw, "GET audit export jsonl")?;
    assert_exact_json_keys(
        jsonl_data,
        &["format", "count", "chain_valid", "head_hash", "content"],
        "AuditExportResponse wire shape (jsonl)",
    )?;
    assert_eq!(jsonl.format, "jsonl");
    assert!(jsonl.count >= 4);
    assert!(jsonl.chain_valid);
    assert!(jsonl.head_hash.is_some());

    let mut entries = Vec::new();
    for line in jsonl.content.lines() {
        let parsed: SignedAuditEntry = serde_json::from_str(line)?;
        entries.push(parsed);
    }
    assert_eq!(entries.len(), jsonl.count);
    assert!(entries.iter().any(|e| e.record.enclave == "default"));
    assert!(entries.iter().any(|e| e.record.enclave == "work"));
    let report = verify_hash_chain(&entries);
    assert!(report.is_valid());
    assert_eq!(report.head_hash, jsonl.head_hash);

    // 2. CSV export filtered to `enclave=default&limit=2`.
    let (status, csv_env, csv_raw): (StatusCode, ApiEnvelope<AuditExportResponse>, Value) =
        send_get(
            &router,
            "/v1/audit/export?format=csv&enclave=default&limit=2",
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (csv, csv_data) = require_ok(csv_env, &csv_raw, "GET audit export csv")?;
    assert_exact_json_keys(
        csv_data,
        &["format", "count", "chain_valid", "head_hash", "content"],
        "AuditExportResponse wire shape (csv)",
    )?;
    assert_eq!(csv.format, "csv");
    assert!(csv.count > 0 && csv.count <= 2);
    assert!(csv.chain_valid);
    assert!(csv.content.starts_with(EXPECTED_CSV_HEADER));
    assert!(csv.content.contains("\r\n"));
    assert!(!csv.content.contains(",work,"));

    // 3. Unsupported format -> 400 InvalidConfig.
    let (status, bad_env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_get(&router, "/v1/audit/export?format=xml").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        require_err(bad_env, "audit export xml")?.code,
        ErrorCode::InvalidConfig
    );

    Ok(())
}

// ============================================================================
// 5. ApiHand (POST /v1/hands/api/invoke) Against Real Local TCP HTTP Server
// ============================================================================

#[tokio::test]
async fn rest_api_hand_allows_permitted_loopback_and_blocks_denied_enclave() -> TestResult {
    let expected_payload = json!({
        "service": "sahasra-local-test",
        "ok": true,
        "count": 3
    });
    let server = LocalJsonServer::start(expected_payload.to_string()).await?;
    let target_url = format!("http://{}/v1/data", server.addr);

    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-api-hand-test.sock",
    );
    let mut allow_enc = EnclaveConfig::default_for("api-allow");
    allow_enc.network.routing_mode = RoutingMode::Direct;
    allow_enc.network.allow_domains = vec!["127.0.0.1".to_owned()];
    backend.register_enclave(allow_enc).await?;

    let mut deny_enc = EnclaveConfig::default_for("api-deny");
    deny_enc.network.routing_mode = RoutingMode::Direct;
    deny_enc.network.allow_domains = vec!["allowed.example.com".to_owned()];
    backend.register_enclave(deny_enc).await?;

    let router = build_router(AppState::from_local(backend));

    // Permitted enclave reaches local HTTP server and parses JSON payload.
    let allow_req = ApiHandInvokeRequest {
        enclave: Some("api-allow".to_owned()),
        hand_id: Some("api-h-test".to_owned()),
        request: ApiRequestSpec::get(&target_url),
    };
    let (status, ok_env, ok_raw): (StatusCode, ApiEnvelope<ApiResponseResult>, Value) =
        send_json(&router, Method::POST, "/v1/hands/api/invoke", &allow_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (resp, resp_raw) = require_ok(ok_env, &ok_raw, "POST /v1/hands/api/invoke allowed")?;
    assert_exact_json_keys(
        resp_raw,
        &[
            "hand_id",
            "enclave",
            "method",
            "url",
            "status_code",
            "headers",
            "body_text",
            "body_json",
            "truncated",
            "latency_ms",
        ],
        "ApiResponseResult wire shape",
    )?;
    assert_eq!(resp.enclave, "api-allow");
    assert_eq!(resp.method, ApiHttpMethod::Get);
    assert_eq!(resp.status_code, 200);
    assert_eq!(resp.body_json, Some(expected_payload));
    assert!(!resp.truncated);
    assert_eq!(server.hit_count(), 1);

    // Denied enclave fails closed with 403 NetworkBlocked without touching server.
    let deny_req = ApiHandInvokeRequest {
        enclave: Some("api-deny".to_owned()),
        hand_id: None,
        request: ApiRequestSpec::get(&target_url),
    };
    let (status, blocked_env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(&router, Method::POST, "/v1/hands/api/invoke", &deny_req).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(blocked_env, "api hand blocked enclave")?.code,
        ErrorCode::NetworkBlocked
    );
    assert_eq!(
        server.hit_count(),
        1,
        "blocked request must never hit TCP server"
    );

    server.stop().await;
    Ok(())
}

// ============================================================================
// 6. McpHand (POST /v1/hands/mcp/call)
// ============================================================================

#[tokio::test]
async fn rest_mcp_hand_enforces_mock_echo_allowlist_human_only_and_command_checks() -> TestResult {
    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-mcp-hand-test.sock",
    );
    let mut human_only = EnclaveConfig::default_for("mcp-human-only");
    human_only.policy.mode = EnclavePolicyMode::HumanOnly;
    backend.register_enclave(human_only).await?;
    let router = build_router(AppState::from_local(backend));

    // 1. Mock call succeeds and echoes tool + arguments.
    let ok_req = McpHandCallRequest {
        enclave: Some("default".to_owned()),
        hand_id: None,
        server_command: None,
        server_args: Vec::new(),
        allowed_tools: vec!["search_docs".to_owned()],
        mock: true,
        tool_name: "search_docs".to_owned(),
        arguments: Some(json!({ "query": "sahasra" })),
    };
    let (status, ok_env, ok_raw): (StatusCode, ApiEnvelope<McpToolCallResult>, Value) =
        send_json(&router, Method::POST, "/v1/hands/mcp/call", &ok_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (call_res, call_raw) = require_ok(ok_env, &ok_raw, "POST /v1/hands/mcp/call mock")?;
    assert_exact_json_keys(
        call_raw,
        &["hand_id", "tool_name", "is_error", "content", "latency_ms"],
        "McpToolCallResult wire shape",
    )?;
    assert_eq!(call_res.tool_name, "search_docs");
    assert!(!call_res.is_error);
    let echo_text = call_res
        .content
        .get(0_usize)
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| fail("expected mock MCP text content"))?;
    let echoed: Value = serde_json::from_str(echo_text)?;
    assert_eq!(echoed.get("tool"), Some(&json!("search_docs")));
    assert_eq!(
        echoed.get("arguments"),
        Some(&json!({ "query": "sahasra" }))
    );

    // 2. Fail-closed allowlist denial -> 403 PolicyDenied.
    let deny_tool_req = McpHandCallRequest {
        tool_name: "drop_table".to_owned(),
        ..ok_req.clone()
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(&router, Method::POST, "/v1/hands/mcp/call", &deny_tool_req).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env, "mcp allowlist deny")?.code,
        ErrorCode::PolicyDenied
    );

    // 3. HumanOnly enclave denial -> 403 PolicyDenied.
    let human_req = McpHandCallRequest {
        enclave: Some("mcp-human-only".to_owned()),
        ..ok_req.clone()
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(&router, Method::POST, "/v1/hands/mcp/call", &human_req).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env, "mcp human_only deny")?.code,
        ErrorCode::PolicyDenied
    );

    // 4. mock: false without server_command -> 400 InvalidConfig.
    let no_cmd_req = McpHandCallRequest {
        mock: false,
        server_command: None,
        ..ok_req
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(&router, Method::POST, "/v1/hands/mcp/call", &no_cmd_req).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        require_err(env, "mcp missing server_command")?.code,
        ErrorCode::InvalidConfig
    );

    Ok(())
}

// ============================================================================
// 7. DesktopHand (POST /v1/hands/desktop/action)
// ============================================================================

#[tokio::test]
async fn rest_desktop_hand_enforces_supervised_approval_and_fail_closed_os_guard() -> TestResult {
    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-desktop-hand-test.sock",
    );
    let mut supervised = EnclaveConfig::default_for("desk-supervised");
    supervised.policy.mode = EnclavePolicyMode::Supervised;
    backend.register_enclave(supervised).await?;
    let router = build_router(AppState::from_local(backend));

    // 1. Non-mutating ListWindows (use_mock: true, approved: false) -> 200 OK.
    let list_req = DesktopHandActionRequest {
        enclave: Some("desk-supervised".to_owned()),
        hand_id: None,
        approved: false,
        use_mock: true,
        action: DesktopAction::ListWindows,
    };
    let (status, list_env, list_raw): (StatusCode, ApiEnvelope<DesktopActionResult>, Value) =
        send_json(&router, Method::POST, "/v1/hands/desktop/action", &list_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (list_outcome, list_data) = require_ok(
        list_env,
        &list_raw,
        "POST /v1/hands/desktop/action ListWindows",
    )?;
    assert_exact_json_keys(
        list_data,
        &[
            "hand_id",
            "action_kind",
            "ok",
            "summary",
            "windows",
            "data",
            "latency_ms",
        ],
        "DesktopActionResult wire shape",
    )?;
    assert!(list_outcome.ok);
    assert_eq!(list_outcome.action_kind, "list_windows");
    assert!(!list_outcome.windows.is_empty());

    // 2. Mutating Click (use_mock: true, approved: false) -> 403 PolicyDenied.
    let click_unapproved = DesktopHandActionRequest {
        enclave: Some("desk-supervised".to_owned()),
        hand_id: Some("desk-h-1".to_owned()),
        approved: false,
        use_mock: true,
        action: DesktopAction::Click {
            x: 120,
            y: 240,
            button: "left".to_owned(),
        },
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) = send_json(
        &router,
        Method::POST,
        "/v1/hands/desktop/action",
        &click_unapproved,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env, "desktop click unapproved")?.code,
        ErrorCode::PolicyDenied
    );

    // 3. Mutating Click (use_mock: true, approved: true) -> 200 OK.
    let click_approved = DesktopHandActionRequest {
        approved: true,
        ..click_unapproved.clone()
    };
    let (status, ok_env, ok_raw): (StatusCode, ApiEnvelope<DesktopActionResult>, Value) =
        send_json(
            &router,
            Method::POST,
            "/v1/hands/desktop/action",
            &click_approved,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (click_res, _) = require_ok(ok_env, &ok_raw, "desktop click approved mock")?;
    assert!(click_res.ok);
    assert_eq!(click_res.action_kind, "click");

    // 4. Mutating Click (use_mock: false, approved: true) -> 403 PolicyDenied (fail-closed OS backend).
    let click_os = DesktopHandActionRequest {
        use_mock: false,
        ..click_approved
    };
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(&router, Method::POST, "/v1/hands/desktop/action", &click_os).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env, "desktop click fail-closed OS backend")?.code,
        ErrorCode::PolicyDenied
    );

    Ok(())
}

// ============================================================================
// 8. Offline Ed25519 License Verify & Activate
// ============================================================================

const LICENSE_VERIFY_KEYS: &[&str] = &[
    "valid",
    "edition",
    "license_id",
    "holder",
    "seats",
    "expires_at",
    "enabled_features",
    "error",
];

const LICENSE_STATUS_KEYS: &[&str] = &[
    "edition",
    "valid",
    "license_id",
    "holder",
    "seats",
    "issued_at",
    "expires_at",
    "major_version_cap",
    "enabled_features",
    "license_path",
];

async fn assert_tampered_license_rejected(router: &Router, license_file: &Path) -> TestResult {
    let tampered_req = LicenseKeyRequest {
        license_key: tamper_license_key(TEST_CLOUD_LICENSE_KEY)?,
    };

    // Verify tampered license -> 200 OK with valid=false and error message.
    let (status, ver_bad_env, ver_bad_raw): (
        StatusCode,
        ApiEnvelope<LicenseVerifyResponse>,
        Value,
    ) = send_json(router, Method::POST, "/v1/license/verify", &tampered_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (ver_bad, ver_bad_data) = require_ok(
        ver_bad_env,
        &ver_bad_raw,
        "POST /v1/license/verify tampered",
    )?;
    assert_exact_json_keys(
        ver_bad_data,
        LICENSE_VERIFY_KEYS,
        "LicenseVerifyResponse wire shape (invalid)",
    )?;
    assert!(!ver_bad.valid);
    assert!(ver_bad.error.is_some());
    assert!(ver_bad.edition.is_none());
    assert!(ver_bad.enabled_features.is_empty());

    // Activate tampered license -> 401 InvalidLicense; edition remains Community.
    let (status, act_bad_env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(router, Method::POST, "/v1/license/activate", &tampered_req).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        require_err(act_bad_env, "activate tampered license")?.code,
        ErrorCode::InvalidLicense
    );
    let (status, lic_env, lic_raw): (StatusCode, ApiEnvelope<LicenseStatusResponse>, Value) =
        send_get(router, "/v1/license").await?;
    assert_eq!(status, StatusCode::OK);
    let (lic_before, _) = require_ok(lic_env, &lic_raw, "GET /v1/license after bad activate")?;
    assert_eq!(lic_before.edition, Edition::Community);
    assert!(!license_file.exists());
    Ok(())
}

#[tokio::test]
async fn rest_license_offline_ed25519_verify_activate_and_health_sync() -> TestResult {
    let dir = tempfile::tempdir()?;
    let license_file = dir.path().join("license").join("sahasra.lic");
    let license_path_str = license_file.to_string_lossy().into_owned();

    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-license-test.sock",
    )
    .with_license_key_b64(TEST_LICENSE_KEY_ID, TEST_LICENSE_VK_B64)?
    .with_license_path(Some(license_path_str.clone()));
    let router = build_router(AppState::from_local(backend));

    assert_tampered_license_rejected(&router, &license_file).await?;

    // Verify valid signed CloudHybrid license -> 200 OK with 15 enabled features.
    let valid_req = LicenseKeyRequest {
        license_key: TEST_CLOUD_LICENSE_KEY.to_owned(),
    };
    let (status, ver_ok_env, ver_ok_raw): (StatusCode, ApiEnvelope<LicenseVerifyResponse>, Value) =
        send_json(&router, Method::POST, "/v1/license/verify", &valid_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (ver_ok, ver_ok_data) =
        require_ok(ver_ok_env, &ver_ok_raw, "POST /v1/license/verify valid")?;
    assert_exact_json_keys(
        ver_ok_data,
        LICENSE_VERIFY_KEYS,
        "LicenseVerifyResponse wire shape (valid)",
    )?;
    assert!(ver_ok.valid);
    assert_eq!(ver_ok.edition, Some(Edition::CloudHybrid));
    assert_eq!(ver_ok.enabled_features.len(), 15);
    assert!(ver_ok.error.is_none());

    // Activate valid signed CloudHybrid license -> persisted & reflected in /v1/license and /v1/health.
    let (status, act_ok_env, act_ok_raw): (StatusCode, ApiEnvelope<LicenseStatusResponse>, Value) =
        send_json(&router, Method::POST, "/v1/license/activate", &valid_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (activated, act_data) =
        require_ok(act_ok_env, &act_ok_raw, "POST /v1/license/activate valid")?;
    assert_exact_json_keys(act_data, LICENSE_STATUS_KEYS, "LicenseStatusResponse wire")?;
    assert_eq!(activated.edition, Edition::CloudHybrid);
    assert_eq!(activated.enabled_features.len(), 15);
    assert_eq!(
        activated.license_path.as_deref(),
        Some(license_path_str.as_str())
    );
    assert!(license_file.is_file());
    assert_eq!(
        load_license_file(&license_file)?.to_license_text(),
        TEST_CLOUD_LICENSE_KEY
    );

    let (status, lic_after_env, lic_after_raw): (
        StatusCode,
        ApiEnvelope<LicenseStatusResponse>,
        Value,
    ) = send_get(&router, "/v1/license").await?;
    assert_eq!(status, StatusCode::OK);
    let (lic_after, _) = require_ok(lic_after_env, &lic_after_raw, "GET /v1/license after")?;
    assert_eq!(lic_after.edition, Edition::CloudHybrid);

    let (status, health_env, health_raw): (StatusCode, ApiEnvelope<HealthResponse>, Value) =
        send_get(&router, "/v1/health").await?;
    assert_eq!(status, StatusCode::OK);
    let (health, _) = require_ok(health_env, &health_raw, "GET /v1/health after activate")?;
    assert_eq!(health.edition, Edition::CloudHybrid);

    Ok(())
}

// ============================================================================
// 9. Team RBAC (GET /v1/rbac/status, POST /v1/rbac/tokens)
// ============================================================================

#[tokio::test]
async fn rest_rbac_mints_sha256_bearer_token_and_authenticates_status() -> TestResult {
    let backend = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-rbac-test.sock",
    ));
    let trait_backend: Arc<dyn ControlPlaneBackend> =
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>;
    let router = build_router(AppState::new(trait_backend));

    // 1. Initial status -> local_uid, disabled, 0 tokens.
    let (status, init_env, init_raw): (StatusCode, ApiEnvelope<RbacStatusResponse>, Value) =
        send_get(&router, "/v1/rbac/status").await?;
    assert_eq!(status, StatusCode::OK);
    let (initial, init_data) = require_ok(init_env, &init_raw, "GET /v1/rbac/status initial")?;
    assert_exact_json_keys(
        init_data,
        &[
            "enabled",
            "mode",
            "token_count",
            "current_principal",
            "current_roles",
        ],
        "RbacStatusResponse wire shape (initial)",
    )?;
    assert!(!initial.enabled);
    assert_eq!(initial.mode, "local_uid");
    assert_eq!(initial.token_count, 0);
    assert_eq!(initial.current_principal, "local-user");

    // 2. Mint operator bearer token -> 201 Created.
    let mint_req = MintTokenRequest {
        principal: "ops-alice@sahasra.dev".to_owned(),
        role: RbacRole::Operator,
        allowed_enclaves: vec!["default".to_owned()],
        ttl_secs: Some(3_600),
    };
    let (status, mint_env, mint_raw): (StatusCode, ApiEnvelope<MintTokenResponse>, Value) =
        send_json(&router, Method::POST, "/v1/rbac/tokens", &mint_req).await?;
    assert_eq!(status, StatusCode::CREATED);
    let (minted, mint_data) = require_ok(mint_env, &mint_raw, "POST /v1/rbac/tokens")?;
    assert_exact_json_keys(
        mint_data,
        &[
            "token_id",
            "principal",
            "role",
            "token",
            "created_at",
            "expires_at",
        ],
        "MintTokenResponse wire shape",
    )?;
    assert!(minted.token.starts_with("shs_"));
    assert!(minted.expires_at.is_some());

    // 3. Stored record contains SHA-256 hex digest only — never plaintext token.
    let stored_tokens = backend.phase7().rbac().list_tokens();
    assert_eq!(stored_tokens.len(), 1);
    assert_eq!(
        stored_tokens[0].token_sha256_hex,
        sha256_hex(minted.token.as_bytes())
    );
    assert_ne!(stored_tokens[0].token_sha256_hex, minted.token);
    assert!(!format!("{stored_tokens:?}").contains(&minted.token));

    // 4. Plaintext token must NEVER leak into audit export.
    let (status, audit_env, audit_raw): (StatusCode, ApiEnvelope<AuditExportResponse>, Value) =
        send_get(&router, "/v1/audit/export?format=jsonl").await?;
    assert_eq!(status, StatusCode::OK);
    let (exported, _) = require_ok(audit_env, &audit_raw, "audit export after mint")?;
    assert!(!exported.content.contains(&minted.token));

    // 5. Authenticate via Authorization: Bearer <minted_token>.
    let bearer = format!("Bearer {}", minted.token);
    let (status, auth_env, auth_raw): (StatusCode, ApiEnvelope<RbacStatusResponse>, Value) =
        send_get_with_auth(&router, "/v1/rbac/status", &bearer).await?;
    assert_eq!(status, StatusCode::OK);
    let (authed, auth_data) = require_ok(auth_env, &auth_raw, "GET /v1/rbac/status with bearer")?;
    assert_exact_json_keys(
        auth_data,
        &[
            "enabled",
            "mode",
            "token_count",
            "current_principal",
            "current_roles",
        ],
        "RbacStatusResponse wire shape (authenticated)",
    )?;
    // Because `require_rbac` is false by default, status honestly reports `enabled: false`
    // and `mode: "optional_bearer"` while still authenticating the supplied Bearer token.
    assert!(!authed.enabled);
    assert_eq!(authed.mode, "optional_bearer");
    assert_eq!(authed.token_count, 1);
    assert_eq!(authed.current_principal, "ops-alice@sahasra.dev");
    assert_eq!(authed.current_roles, vec!["operator".to_owned()]);

    // 6. Invalid bearer token -> 403 PolicyDenied.
    let (status, bad_env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_get_with_auth(&router, "/v1/rbac/status", "Bearer shs_bad_token").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(bad_env, "rbac status bad bearer")?.code,
        ErrorCode::PolicyDenied
    );

    Ok(())
}

// ============================================================================
// 10. Cloud Hybrid Fleet (GET/POST /v1/fleet/nodes, DELETE .../nodes/{id}, POST /v1/fleet/plan)
// ============================================================================

async fn assert_fleet_registration_and_community_gate(router: &Router) -> TestResult {
    // Initially empty fleet.
    let (status, init_env, init_raw): (StatusCode, ApiEnvelope<FleetSnapshot>, Value) =
        send_get(router, "/v1/fleet/nodes").await?;
    assert_eq!(status, StatusCode::OK);
    let (init_snap, init_data) = require_ok(init_env, &init_raw, "GET /v1/fleet/nodes empty")?;
    assert_exact_json_keys(
        init_data,
        &[
            "overflow_mode",
            "total_nodes",
            "healthy_nodes",
            "total_ram_mb",
            "used_ram_mb",
            "total_active_hands",
            "nodes",
        ],
        "FleetSnapshot wire shape",
    )?;
    assert_eq!(init_snap.total_nodes, 0);

    // Register node-us-1 and node-eu-1.
    for node_req in [
        fleet_node_request("node-us-1", "us-east-1", 16_384, 2_048, 2, 16),
        fleet_node_request("node-eu-1", "eu-west-1", 32_768, 4_096, 1, 32),
    ] {
        let (status, reg_env, reg_raw): (StatusCode, ApiEnvelope<CloudNodeSpec>, Value) =
            send_json(router, Method::POST, "/v1/fleet/nodes", &node_req).await?;
        assert_eq!(status, StatusCode::CREATED);
        let (_, reg_data) = require_ok(reg_env, &reg_raw, "POST /v1/fleet/nodes")?;
        assert_exact_json_keys(
            reg_data,
            &[
                "node_id",
                "region",
                "endpoint_url",
                "total_ram_mb",
                "used_ram_mb",
                "active_hands",
                "max_hands",
                "supported_engines",
                "health",
                "labels",
                "last_heartbeat_at",
            ],
            "CloudNodeSpec wire shape",
        )?;
    }

    // Aggregated RAM & count reflected in GET /v1/fleet/nodes.
    let (status, list_env, list_raw): (StatusCode, ApiEnvelope<FleetSnapshot>, Value) =
        send_get(router, "/v1/fleet/nodes").await?;
    assert_eq!(status, StatusCode::OK);
    let (snap, _) = require_ok(list_env, &list_raw, "GET /v1/fleet/nodes populated")?;
    assert_eq!(snap.total_nodes, 2);
    assert_eq!(snap.healthy_nodes, 2);
    assert_eq!(snap.total_ram_mb, 49_152);
    assert_eq!(snap.used_ram_mb, 6_144);
    assert_eq!(snap.total_active_hands, 3);

    // Community Edition: cloud_only -> 402 LicenseRequired.
    let cloud_plan_req = FleetPlanRequest {
        enclave: Some("default".to_owned()),
        estimated_ram_mb: 256,
        mode: Some(OverflowMode::CloudOnly),
        preferred_region: Some("eu-west-1".to_owned()),
    };
    let (status, deny_env, _): (StatusCode, ApiEnvelope<Value>, Value) =
        send_json(router, Method::POST, "/v1/fleet/plan", &cloud_plan_req).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(
        require_err(deny_env, "community cloud_only plan")?.code,
        ErrorCode::LicenseRequired
    );

    // Community Edition: local_only -> 200 OK with target == "local".
    let local_plan_req = FleetPlanRequest {
        mode: Some(OverflowMode::LocalOnly),
        preferred_region: None,
        ..cloud_plan_req
    };
    let (status, loc_env, loc_raw): (StatusCode, ApiEnvelope<FleetPlacementDecision>, Value) =
        send_json(router, Method::POST, "/v1/fleet/plan", &local_plan_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (local_dec, loc_data) = require_ok(loc_env, &loc_raw, "POST /v1/fleet/plan local_only")?;
    assert_exact_json_keys(
        loc_data,
        &["target", "selected_node_id", "selected_endpoint", "reason"],
        "FleetPlacementDecision wire shape (local)",
    )?;
    assert_eq!(loc_data.get("target"), Some(&json!("local")));
    assert_eq!(local_dec.target, OverflowTarget::Local);
    assert!(local_dec.selected_node_id.is_none());

    Ok(())
}

#[tokio::test]
async fn rest_fleet_nodes_entitled_cloud_placement_and_idempotent_delete() -> TestResult {
    let backend =
        LocalDaemonBackend::new(GlobalConfig::default(), "/tmp/sahasrad-p7-fleet-test.sock")
            .with_license_key_b64(TEST_LICENSE_KEY_ID, TEST_LICENSE_VK_B64)?;
    let router = build_router(AppState::from_local(backend));

    assert_fleet_registration_and_community_gate(&router).await?;

    // Activate CloudHybrid license live via REST.
    let (status, act_env, act_raw): (StatusCode, ApiEnvelope<LicenseStatusResponse>, Value) =
        send_json(
            &router,
            Method::POST,
            "/v1/license/activate",
            &LicenseKeyRequest {
                license_key: TEST_CLOUD_LICENSE_KEY.to_owned(),
            },
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (lic, _) = require_ok(act_env, &act_raw, "activate CloudHybrid for fleet")?;
    assert_eq!(lic.edition, Edition::CloudHybrid);

    // Entitled cloud_only placement prefers eu-west-1 -> node-eu-1.
    let cloud_req = FleetPlanRequest {
        enclave: Some("default".to_owned()),
        estimated_ram_mb: 256,
        mode: Some(OverflowMode::CloudOnly),
        preferred_region: Some("eu-west-1".to_owned()),
    };
    let (status, plan_env, plan_raw): (StatusCode, ApiEnvelope<FleetPlacementDecision>, Value) =
        send_json(&router, Method::POST, "/v1/fleet/plan", &cloud_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (decision, plan_data) = require_ok(plan_env, &plan_raw, "POST /v1/fleet/plan cloud")?;
    assert_exact_json_keys(
        plan_data,
        &["target", "selected_node_id", "selected_endpoint", "reason"],
        "FleetPlacementDecision wire shape (cloud)",
    )?;
    assert_eq!(plan_data.get("target"), Some(&json!("cloud")));
    assert_eq!(decision.target, OverflowTarget::Cloud);
    assert_eq!(decision.selected_node_id.as_deref(), Some("node-eu-1"));
    assert_eq!(
        decision.selected_endpoint.as_deref(),
        Some("https://node-eu-1.cloud.sahasra.internal:8443")
    );

    // Delete node-eu-1 -> removed: true, second delete -> removed: false.
    let (status, del1_env, del1_raw): (StatusCode, ApiEnvelope<DeleteFleetNodeResponse>, Value) =
        send_delete(&router, "/v1/fleet/nodes/node-eu-1").await?;
    assert_eq!(status, StatusCode::OK);
    let (del1, del1_data) = require_ok(del1_env, &del1_raw, "DELETE fleet node first")?;
    assert_exact_json_keys(
        del1_data,
        &["removed", "node_id"],
        "DeleteFleetNodeResponse wire shape",
    )?;
    assert!(del1.removed);
    assert_eq!(del1.node_id, "node-eu-1");

    let (status, del2_env, del2_raw): (StatusCode, ApiEnvelope<DeleteFleetNodeResponse>, Value) =
        send_delete(&router, "/v1/fleet/nodes/node-eu-1").await?;
    assert_eq!(status, StatusCode::OK);
    let (del2, del2_data) = require_ok(del2_env, &del2_raw, "DELETE fleet node second")?;
    assert_exact_json_keys(
        del2_data,
        &["removed", "node_id"],
        "DeleteFleetNodeResponse wire shape (idempotent)",
    )?;
    assert!(!del2.removed);
    assert_eq!(del2.node_id, "node-eu-1");

    Ok(())
}

// ============================================================================
// 11. LiveChromiumBackend Parity Smoke Test (No Chromium Spawn Required)
// ============================================================================

#[tokio::test]
async fn rest_live_chromium_backend_phase7_parity_smoke() -> TestResult {
    let live = LiveChromiumBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-p7-live-parity-smoke.sock",
    );
    let router = build_router(AppState::new(Arc::new(live)));

    let (status, eng_env, eng_raw): (StatusCode, ApiEnvelope<EngineMatrixReport>, Value) =
        send_get(&router, "/v1/engines").await?;
    assert_eq!(status, StatusCode::OK);
    let (engines, _) = require_ok(eng_env, &eng_raw, "live GET /v1/engines")?;
    assert_eq!(engines.entries.len(), 6);

    let (status, iso_env, iso_raw): (StatusCode, ApiEnvelope<EnclaveIsolationReport>, Value) =
        send_get(&router, "/v1/enclaves/default/isolation").await?;
    assert_eq!(status, StatusCode::OK);
    let (iso, _) = require_ok(iso_env, &iso_raw, "live GET /v1/enclaves/default/isolation")?;
    assert_eq!(iso.enclave, "default");

    let mcp_req = McpHandCallRequest {
        enclave: Some("default".to_owned()),
        hand_id: None,
        server_command: None,
        server_args: Vec::new(),
        allowed_tools: vec!["ping".to_owned()],
        mock: true,
        tool_name: "ping".to_owned(),
        arguments: Some(json!({ "ok": true })),
    };
    let (status, mcp_env, mcp_raw): (StatusCode, ApiEnvelope<McpToolCallResult>, Value) =
        send_json(&router, Method::POST, "/v1/hands/mcp/call", &mcp_req).await?;
    assert_eq!(status, StatusCode::OK);
    let (mcp, _) = require_ok(mcp_env, &mcp_raw, "live POST /v1/hands/mcp/call")?;
    assert_eq!(mcp.tool_name, "ping");
    assert!(!mcp.is_error);

    let (status, audit_env, audit_raw): (StatusCode, ApiEnvelope<AuditExportResponse>, Value) =
        send_get(&router, "/v1/audit/export").await?;
    assert_eq!(status, StatusCode::OK);
    let (audit, _) = require_ok(audit_env, &audit_raw, "live GET /v1/audit/export")?;
    assert_eq!(audit.format, "jsonl");
    assert!(audit.chain_valid);
    assert!(audit.count >= 1);

    let (status, rbac_env, rbac_raw): (StatusCode, ApiEnvelope<RbacStatusResponse>, Value) =
        send_get(&router, "/v1/rbac/status").await?;
    assert_eq!(status, StatusCode::OK);
    let (rbac, _) = require_ok(rbac_env, &rbac_raw, "live GET /v1/rbac/status")?;
    assert!(!rbac.enabled);
    assert_eq!(rbac.token_count, 0);

    let (status, fleet_env, fleet_raw): (StatusCode, ApiEnvelope<FleetSnapshot>, Value) =
        send_get(&router, "/v1/fleet/nodes").await?;
    assert_eq!(status, StatusCode::OK);
    let (fleet, _) = require_ok(fleet_env, &fleet_raw, "live GET /v1/fleet/nodes")?;
    assert_eq!(fleet.total_nodes, 0);

    Ok(())
}
