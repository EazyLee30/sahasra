//! End-to-end async integration tests for Phase 4–6 CLI subcommands (`hand hibernate --reason`,
//! `hand migrate`, `dag`/`orchestrate`, `sync`, `exec`, `env`), non-envelope HTTP 404/501 handling,
//! live proxy discovery + offline fallback, and the 4 new Phase 4–6 MCP tools.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use chrono::Utc;
use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{
    CreateSyncGroupRequest, DaemonClient, DagApproveRequest, DagNodeSummary, DagRunRequest,
    DagRunSummary, EnclaveProxyStatus, HibernateHandRequest, HibernateHandResponse,
    MigrateHandRequest, MigrateHandResponse, SyncBroadcastRequest, SyncBroadcastResponse,
    SyncGroupSummary,
};
use sahasra_cli::enclave_exec::{DEFAULT_NO_PROXY, EnvExportOutput, ExecResult, ShellKind};
use sahasra_cli::error::{
    CliError, EXIT_ENGINE_TIMEOUT, EXIT_NOT_FOUND, EXIT_OK, EXIT_USAGE_OR_CONFIG,
};
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, PHASE7_TOOL_NAMES,
    PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES, WAVE_G_TOOL_NAMES,
    WAVE_L_TOOL_NAMES, serve_io,
};
use sahasra_cli::output::{OutputConfig, format_error};
use sahasra_core::{
    ApiEnvelope, BrowserEngine, EngineMode, ErrorCode, HandId, HandKind, HandState, HandSummary,
    InteractionMode, IsolationLevel, SahasraError,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, oneshot};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempSocketDir {
    dir: PathBuf,
    socket: PathBuf,
}

impl TempSocketDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        // Keep path short to stay well within macOS 104-byte Unix domain socket sun_path limit.
        let dir = PathBuf::from(format!("/tmp/sh456-{pid}-{seq}-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("d.sock");
        Self { dir, socket }
    }

    fn socket_path(&self) -> &Path {
        &self.socket
    }

    fn dir_path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempSocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    #[allow(dead_code)]
    body: String,
}

#[derive(Debug, Clone)]
struct RawHttpOverride {
    status: u16,
    body: String,
}

#[derive(Debug, Default)]
struct MockPhase456State {
    next_dag_seq: u64,
    next_group_seq: u64,
    next_broadcast_seq: u64,
    hands: HashMap<String, HandSummary>,
    dags: HashMap<String, DagRunSummary>,
    sync_groups: HashMap<String, SyncGroupSummary>,
    enclave_proxies: HashMap<String, EnclaveProxyStatus>,
    requests: Vec<RecordedRequest>,
    forced_raw_response: Option<RawHttpOverride>,
    hibernate_reasons: Vec<(String, Option<String>)>,
    migrate_requests: Vec<(String, MigrateHandRequest)>,
    dag_requests: Vec<DagRunRequest>,
    approve_requests: Vec<(String, DagApproveRequest)>,
    broadcast_requests: Vec<(String, SyncBroadcastRequest)>,
}

impl MockPhase456State {
    fn insert_seed_hand(&mut self, id: &str, name: &str, enclave: &str) {
        let now = Utc::now();
        self.hands.insert(
            id.to_owned(),
            HandSummary {
                hand_id: HandId::new(id),
                name: name.to_owned(),
                enclave: enclave.to_owned(),
                kind: HandKind::Browser,
                engine_mode: EngineMode::Full,
                engine: BrowserEngine::Chromium,
                interaction_mode: InteractionMode::Headless,
                state: HandState::Running,
                url: Some("https://example.com".to_owned()),
                title: Some("Example".to_owned()),
                rss_mb: 160,
                pid: Some(51_000),
                snapshot_rev: 2,
                created_at: now,
                updated_at: now,
            },
        );
    }

    fn insert_proxy_status(
        &mut self,
        enclave: &str,
        running: bool,
        listen_addr: Option<&str>,
        isolation_level: IsolationLevel,
    ) {
        self.enclave_proxies.insert(
            enclave.to_owned(),
            EnclaveProxyStatus {
                enclave: enclave.to_owned(),
                running,
                listen_addr: listen_addr.map(ToOwned::to_owned),
                isolation_level,
            },
        );
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<MockPhase456State>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(MockPhase456State::default()));
        let (tx, mut rx) = oneshot::channel::<()>();

        let state_clone = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let st = Arc::clone(&state_clone);
                        tokio::spawn(async move {
                            let _ = handle_http1_connection(stream, st).await;
                        });
                    }
                }
            }
        });

        Self {
            temp,
            socket,
            state,
            shutdown_tx: Some(tx),
        }
    }

    fn socket_str(&self) -> String {
        self.socket.to_string_lossy().into_owned()
    }

    fn dir_path(&self) -> &Path {
        self.temp.dir_path()
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::new(&self.socket)
    }
}

impl Drop for MockUdsServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_http1_connection(
    mut stream: UnixStream,
    state: Arc<Mutex<MockPhase456State>>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 1024];
    let header_end;

    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
    }

    let head_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().unwrap_or("GET").to_owned();
    let target = req_parts.next().unwrap_or("/").to_owned();

    let mut headers = HashMap::new();
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &buf[body_start..(body_start + content_length).min(buf.len())];
    let body = String::from_utf8_lossy(body_bytes).into_owned();

    let (status_code, content_type, resp_body) = {
        let mut guard = state.lock().await;
        guard.requests.push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
            headers,
            body: body.clone(),
        });
        route_request(&mut guard, &method, &target, &body)
    };

    let reason = http_reason(status_code);
    let response = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
        resp_body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

const fn http_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        501 => "Not Implemented",
        _ => "Error",
    }
}

fn route_request(
    state: &mut MockPhase456State,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, &'static str, String) {
    if let Some(raw) = state.forced_raw_response.take() {
        return (raw.status, "text/plain", raw.body);
    }

    let (path, _query) = target.split_once('?').unwrap_or((target, ""));

    if let Some(rest) = path.strip_prefix("/v1/hands/") {
        let (status, json_body) = handle_hand_route(state, method, rest, body);
        return (status, "application/json", json_body);
    }
    if path == "/v1/dags/runs" || path.starts_with("/v1/dags/runs/") {
        let (status, json_body) = handle_dag_route(state, method, path, body);
        return (status, "application/json", json_body);
    }
    if path == "/v1/multicursor/groups" || path.starts_with("/v1/multicursor/groups/") {
        let (status, json_body) = handle_sync_route(state, method, path, body);
        return (status, "application/json", json_body);
    }
    if method == "GET"
        && let Some(enclave) = path
            .strip_prefix("/v1/enclaves/")
            .and_then(|s| s.strip_suffix("/proxy/status"))
    {
        return handle_proxy_status_route(state, enclave);
    }

    (404, "text/plain", format!("unhandled {method} {path}"))
}

fn handle_hand_route(
    state: &mut MockPhase456State,
    method: &str,
    rest: &str,
    body: &str,
) -> (u16, String) {
    let (hand_id, sub) = rest.split_once('/').unwrap_or((rest, ""));
    let Some(hand) = state.hands.get_mut(hand_id) else {
        return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
    };

    match (method, sub) {
        ("GET", "") => ok_json(200, hand),
        ("POST", "hibernate") => {
            let req: HibernateHandRequest = serde_json::from_str(body).unwrap_or_default();
            hand.state = HandState::Hibernated;
            hand.rss_mb = 0;
            let updated = hand.clone();
            state
                .hibernate_reasons
                .push((hand_id.to_owned(), req.reason));
            ok_json(200, &updated)
        }
        ("POST", "migrate") => {
            let req: MigrateHandRequest = serde_json::from_str(body).unwrap();
            let from_mode = hand.engine_mode;
            let from_engine = hand.engine;
            hand.engine_mode = req.target_mode;
            hand.engine = match req.target_engine.as_deref() {
                Some("native_http_eco") => BrowserEngine::NativeHttpEco,
                Some("obscura") => BrowserEngine::Obscura,
                Some("moli") => BrowserEngine::Moli,
                Some("lightpanda") => BrowserEngine::Lightpanda,
                Some("camoufox") => BrowserEngine::Camoufox,
                _ => BrowserEngine::Chromium,
            };
            hand.rss_mb = if req.target_mode == EngineMode::Eco {
                28
            } else {
                148
            };
            let updated = hand.clone();
            let migration = MigrateHandResponse {
                hand_id: hand_id.to_owned(),
                from_mode: Some(from_mode),
                to_mode: req.target_mode,
                from_engine: Some(from_engine),
                to_engine: Some(hand.engine),
                url_preserved: Some(true),
                target_engine: req.target_engine.clone(),
                migrated_cookies: 9,
                migrated_storage_keys: 4,
                warnings: vec!["service worker restarted".to_owned()],
                hand: Some(updated),
            };
            state.migrate_requests.push((hand_id.to_owned(), req));
            ok_json(200, &migration)
        }
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled hand route {method} /v1/hands/{rest}"
        ))),
    }
}

fn handle_dag_route(
    state: &mut MockPhase456State,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, String) {
    match (method, path) {
        ("POST", "/v1/dags/runs") => handle_dag_create(state, body),
        ("GET", "/v1/dags/runs") => {
            let mut list: Vec<DagRunSummary> = state.dags.values().cloned().collect();
            list.sort_by(|a, b| a.run_id.cmp(&b.run_id));
            ok_json(200, &list)
        }
        ("GET", p) if p.starts_with("/v1/dags/runs/") => {
            let run_id = &p["/v1/dags/runs/".len()..];
            match state.dags.get(run_id) {
                Some(run) => ok_json(200, run),
                None => err_json(&SahasraError::HandNotFound(run_id.to_owned())),
            }
        }
        ("POST", p) if p.starts_with("/v1/dags/runs/") && p.ends_with("/approve") => {
            let run_id = &p["/v1/dags/runs/".len()..p.len() - "/approve".len()];
            handle_dag_approve(state, run_id, body)
        }
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled dag route {method} {path}"
        ))),
    }
}

fn handle_dag_create(state: &mut MockPhase456State, body: &str) -> (u16, String) {
    let req: DagRunRequest = serde_json::from_str(body).unwrap();
    state.next_dag_seq += 1;
    let run_id = format!("dag-{:02}", state.next_dag_seq);
    let mut pending_gates = Vec::new();
    let mut nodes = Vec::new();
    for (idx, raw_node) in req.nodes.iter().enumerate() {
        let id = raw_node
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("n{}", idx + 1), ToOwned::to_owned);
        let kind = raw_node
            .get("kind")
            .and_then(|k| k.as_str().or_else(|| k.get("type").and_then(Value::as_str)))
            .map(ToOwned::to_owned);
        let is_gate = kind.as_deref() == Some("approval_gate");
        if is_gate {
            pending_gates.push(id.clone());
        }
        nodes.push(DagNodeSummary {
            id,
            status: if is_gate {
                "waiting_approval".to_owned()
            } else {
                "succeeded".to_owned()
            },
            kind,
            error: None,
        });
    }
    let completed_nodes = nodes.iter().filter(|n| n.status == "succeeded").count();
    let run_state = if pending_gates.is_empty() {
        json!("completed")
    } else {
        json!({
            "state": "paused_for_approval",
            "pending_gates": pending_gates,
        })
    };
    let summary = DagRunSummary {
        run_id: run_id.clone(),
        workflow_name: req.name.clone(),
        state: run_state,
        enclaves: req.enclave.iter().cloned().collect(),
        pending_gates,
        completed_nodes,
        total_nodes: nodes.len(),
        nodes,
    };
    state.dag_requests.push(req);
    state.dags.insert(run_id, summary.clone());
    ok_json(201, &summary)
}

fn handle_dag_approve(state: &mut MockPhase456State, run_id: &str, body: &str) -> (u16, String) {
    let req: DagApproveRequest = serde_json::from_str(body).unwrap();
    let Some(run) = state.dags.get_mut(run_id) else {
        return err_json(&SahasraError::HandNotFound(run_id.to_owned()));
    };
    run.pending_gates.retain(|gate| gate != &req.node_id);
    for node in &mut run.nodes {
        if node.id == req.node_id {
            if req.approved {
                "approved".clone_into(&mut node.status);
            } else {
                "rejected".clone_into(&mut node.status);
                node.error.clone_from(&req.note);
            }
        }
    }
    if req.approved {
        run.completed_nodes = run.completed_nodes.saturating_add(1).min(run.total_nodes);
        run.state = if run.pending_gates.is_empty() {
            json!("completed")
        } else {
            json!({ "state": "paused_for_approval", "pending_gates": run.pending_gates })
        };
    } else {
        run.state = json!("rejected");
    }
    let updated = run.clone();
    state.approve_requests.push((run_id.to_owned(), req));
    ok_json(200, &updated)
}

fn handle_sync_route(
    state: &mut MockPhase456State,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, String) {
    match (method, path) {
        ("POST", "/v1/multicursor/groups") => {
            let req: CreateSyncGroupRequest = serde_json::from_str(body).unwrap();
            state.next_group_seq += 1;
            let group_id = format!("grp-{:02}", state.next_group_seq);
            let group = SyncGroupSummary {
                group_id: group_id.clone(),
                leader: req.leader,
                followers: req.followers,
                jitter_ms: req.jitter_ms.unwrap_or(50),
                active: true,
            };
            state.sync_groups.insert(group_id, group.clone());
            ok_json(201, &group)
        }
        ("GET", "/v1/multicursor/groups") => {
            let mut list: Vec<SyncGroupSummary> = state.sync_groups.values().cloned().collect();
            list.sort_by(|a, b| a.group_id.cmp(&b.group_id));
            ok_json(200, &list)
        }
        ("POST", p) if p.starts_with("/v1/multicursor/groups/") && p.ends_with("/broadcast") => {
            let group_id = &p["/v1/multicursor/groups/".len()..p.len() - "/broadcast".len()];
            let req: SyncBroadcastRequest = serde_json::from_str(body).unwrap();
            let Some(group) = state.sync_groups.get(group_id) else {
                return err_json(&SahasraError::HandNotFound(group_id.to_owned()));
            };
            state.next_broadcast_seq += 1;
            let total_followers = group.followers.len();
            let resp = SyncBroadcastResponse {
                group_id: group_id.to_owned(),
                seq: state.next_broadcast_seq,
                delivered: total_followers,
                skipped: 0,
                failed: 0,
                total_followers,
            };
            state.broadcast_requests.push((group_id.to_owned(), req));
            ok_json(200, &resp)
        }
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled sync route {method} {path}"
        ))),
    }
}

fn handle_proxy_status_route(
    state: &MockPhase456State,
    enclave: &str,
) -> (u16, &'static str, String) {
    match state.enclave_proxies.get(enclave) {
        Some(status) => {
            let (code, body) = ok_json(200, status);
            (code, "application/json", body)
        }
        None => (404, "text/plain", format!("no proxy for enclave {enclave}")),
    }
}

fn ok_json<T: serde::Serialize>(status: u16, data: &T) -> (u16, String) {
    (
        status,
        serde_json::to_string(&ApiEnvelope::ok(data)).unwrap(),
    )
}

fn err_json(err: &SahasraError) -> (u16, String) {
    let env: ApiEnvelope<Value> = ApiEnvelope::err(err);
    (err.http_status(), serde_json::to_string(&env).unwrap())
}

async fn run_mcp_session(
    requests: &[Value],
    config: McpConfig,
    client: &DaemonClient,
) -> Vec<Value> {
    let mut input = String::new();
    for frame in requests {
        input.push_str(&serde_json::to_string(frame).unwrap());
        input.push('\n');
    }
    let reader = BufReader::new(input.as_bytes());
    let mut output = Vec::new();
    serve_io(reader, &mut output, config, client).await.unwrap();
    let out_str = String::from_utf8(output).unwrap();
    out_str
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

fn mcp_call(id: i32, name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

async fn run_cli(argv: &[&str], out_cfg: OutputConfig) -> sahasra_cli::CommandOutcome {
    let cli = Cli::try_parse_from(argv).unwrap();
    sahasra_cli::execute(cli, out_cfg).await.unwrap()
}

fn write_dag_manifests(dir: &Path) -> (PathBuf, PathBuf) {
    let toml_manifest = dir.join("release.toml");
    std::fs::write(
        &toml_manifest,
        concat!(
            "[workflow]\n",
            "name = \"release-pipeline\"\n",
            "enclave = \"default\"\n",
            "max_parallel = 2\n\n",
            "[[nodes]]\n",
            "id = \"fetch\"\n",
            "kind = \"browser\"\n\n",
            "[[nodes]]\n",
            "id = \"gate-prod\"\n",
            "kind = \"approval_gate\"\n",
        ),
    )
    .unwrap();

    let json_manifest = dir.join("audit.json");
    std::fs::write(
        &json_manifest,
        serde_json::to_string_pretty(&json!({
            "name": "audit-pipeline",
            "enclave": "sec",
            "max_parallel": 4,
            "nodes": [
                { "id": "scan", "kind": "cli" },
                { "id": "gate-sec", "kind": "approval_gate" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    (toml_manifest, json_manifest)
}

#[tokio::test]
async fn cli_hand_hibernate_with_reason_and_migrate_over_uds() {
    let server = MockUdsServer::start("hand456");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "alpha", "research");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    // Hibernate with --reason (JSON output)
    let hib_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "hand",
        "hibernate",
        "h1",
        "--reason",
        "idle cleanup",
    ])
    .unwrap();
    let hib_res = sahasra_cli::execute(hib_cli, out_json).await.unwrap();
    assert_eq!(hib_res.exit_code, EXIT_OK);
    let hib_env: ApiEnvelope<HibernateHandResponse> =
        serde_json::from_str(&hib_res.stdout).unwrap();
    assert!(hib_env.ok);
    assert_eq!(hib_env.data.unwrap().state, HandState::Hibernated);

    // Migrate to eco + obscura with --reason (JSON output)
    let mig_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "hand",
        "migrate",
        "h1",
        "--to",
        "eco",
        "--engine",
        "obscura",
        "--reason",
        "reduce ram",
    ])
    .unwrap();
    let mig_res = sahasra_cli::execute(mig_cli, out_json).await.unwrap();
    assert_eq!(mig_res.exit_code, EXIT_OK);
    let mig_env: ApiEnvelope<MigrateHandResponse> = serde_json::from_str(&mig_res.stdout).unwrap();
    let mig_data = mig_env.data.unwrap();
    assert_eq!(mig_data.hand_id, "h1");
    assert_eq!(mig_data.from_mode, Some(EngineMode::Full));
    assert_eq!(mig_data.to_mode, EngineMode::Eco);
    assert_eq!(mig_data.target_engine.as_deref(), Some("obscura"));
    assert_eq!(mig_data.migrated_cookies, 9);
    assert_eq!(mig_data.migrated_storage_keys, 4);

    // Migrate back to full (human output)
    let mig_human_cli = Cli::try_parse_from([
        "sahasra", "--socket", &sock, "hand", "migrate", "h1", "--to", "full", "--engine",
        "chromium",
    ])
    .unwrap();
    let mig_human = sahasra_cli::execute(mig_human_cli, out_human)
        .await
        .unwrap();
    assert_eq!(mig_human.exit_code, EXIT_OK);
    assert!(mig_human.stdout.contains("migrated hand h1 (eco -> full)"));
    assert!(mig_human.stdout.contains("engine       : chromium"));

    let st = server.state.lock().await;
    assert_eq!(
        st.hibernate_reasons,
        vec![("h1".to_owned(), Some("idle cleanup".to_owned()))]
    );
    assert_eq!(st.migrate_requests.len(), 2);
    assert_eq!(st.migrate_requests[0].1.target_mode, EngineMode::Eco);
    assert_eq!(
        st.migrate_requests[0].1.target_engine.as_deref(),
        Some("obscura")
    );
    assert_eq!(
        st.migrate_requests[0].1.reason.as_deref(),
        Some("reduce ram")
    );
}

async fn assert_dag_list_and_status(sock: &str, out_human: OutputConfig, out_json: OutputConfig) {
    let list_human = run_cli(&["sahasra", "--socket", sock, "dag", "list"], out_human).await;
    assert!(list_human.stdout.contains("RUN_ID") && list_human.stdout.contains("dag-01"));
    assert!(list_human.stdout.contains("dag-02"));

    let list_json = run_cli(
        &["sahasra", "--socket", sock, "--json", "dag", "list"],
        out_json,
    )
    .await;
    let list_env: ApiEnvelope<Vec<DagRunSummary>> =
        serde_json::from_str(&list_json.stdout).unwrap();
    assert_eq!(list_env.data.unwrap().len(), 2);

    let status_res = run_cli(
        &["sahasra", "--socket", sock, "dag", "status", "dag-01"],
        out_human,
    )
    .await;
    assert!(status_res.stdout.contains("dag run dag-01"));
    assert!(status_res.stdout.contains("paused_for_approval"));
}

#[tokio::test]
async fn cli_dag_lifecycle_toml_json_manifests_and_approve_reject() {
    let server = MockUdsServer::start("dag");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);
    let (toml_manifest, json_manifest) = write_dag_manifests(server.dir_path());
    let toml_str = toml_manifest.to_str().unwrap();
    let json_str = json_manifest.to_str().unwrap();

    // 1. Run TOML manifest with CLI overrides (--json)
    let run1 = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "dag",
            "run",
            toml_str,
            "--enclave",
            "staging",
            "--max-parallel",
            "5",
        ],
        out_json,
    )
    .await;
    assert_eq!(run1.exit_code, EXIT_OK);
    let dag1 = serde_json::from_str::<ApiEnvelope<DagRunSummary>>(&run1.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(dag1.run_id, "dag-01");
    assert_eq!(dag1.workflow_name, "release-pipeline");
    assert_eq!(dag1.state_label(), "paused_for_approval");
    assert_eq!(dag1.pending_gates, vec!["gate-prod"]);

    // 2. Run JSON manifest via `orchestrate` alias (human output)
    let run2 = run_cli(
        &["sahasra", "--socket", &sock, "orchestrate", "run", json_str],
        out_human,
    )
    .await;
    assert_eq!(run2.exit_code, EXIT_OK);
    assert!(
        run2.stdout
            .contains("dag run dag-02 (workflow: audit-pipeline)")
    );
    assert!(run2.stdout.contains("gates    : gate-sec"));

    // 3. List DAG runs (human + JSON) and inspect status
    assert_dag_list_and_status(&sock, out_human, out_json).await;

    // 4. Approve gate on dag-01 (JSON) and reject gate on dag-02 (human)
    let approve_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "dag",
            "approve",
            "dag-01",
            "--node",
            "gate-prod",
            "--note",
            "verified in staging",
        ],
        out_json,
    )
    .await;
    let approved = serde_json::from_str::<ApiEnvelope<DagRunSummary>>(&approve_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(approved.state_label(), "completed");

    let reject_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "dag",
            "approve",
            "dag-02",
            "--node",
            "gate-sec",
            "--reject",
            "--note",
            "policy violation",
        ],
        out_human,
    )
    .await;
    assert!(reject_res.stdout.contains("state    : rejected"));
    assert!(reject_res.stdout.contains("error=policy violation"));

    let st = server.state.lock().await;
    assert_eq!(st.dag_requests.len(), 2);
    assert_eq!(st.dag_requests[0].enclave.as_deref(), Some("staging"));
    assert_eq!(st.dag_requests[0].max_parallel, Some(5));
    assert_eq!(st.dag_requests[1].enclave.as_deref(), Some("sec"));
    assert_eq!(st.dag_requests[1].max_parallel, Some(4));
    assert!(st.approve_requests[0].1.approved && !st.approve_requests[1].1.approved);
    assert_eq!(
        st.approve_requests[1].1.note.as_deref(),
        Some("policy violation")
    );
}

#[tokio::test]
async fn cli_sync_create_list_and_broadcast_over_uds() {
    let server = MockUdsServer::start("sync");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let create_res = sahasra_cli::execute(
        Cli::try_parse_from([
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "sync",
            "create",
            "--leader",
            "h1",
            "--followers",
            "h2,h3",
            "--jitter-ms",
            "75",
        ])
        .unwrap(),
        out_json,
    )
    .await
    .unwrap();
    assert_eq!(create_res.exit_code, EXIT_OK);
    let grp_env: ApiEnvelope<SyncGroupSummary> = serde_json::from_str(&create_res.stdout).unwrap();
    let grp = grp_env.data.unwrap();
    assert_eq!(grp.group_id, "grp-01");
    assert_eq!(grp.leader, "h1");
    assert_eq!(grp.followers, vec!["h2", "h3"]);
    assert_eq!(grp.jitter_ms, 75);

    let list_human = sahasra_cli::execute(
        Cli::try_parse_from(["sahasra", "--socket", &sock, "sync", "list"]).unwrap(),
        out_human,
    )
    .await
    .unwrap();
    assert!(list_human.stdout.contains("GROUP_ID"));
    assert!(list_human.stdout.contains("grp-01"));
    assert!(list_human.stdout.contains("75ms"));
    assert!(list_human.stdout.contains("h2,h3"));

    let bc_json = sahasra_cli::execute(
        Cli::try_parse_from([
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "sync",
            "broadcast",
            "grp-01",
            "--action",
            "click",
            "--target",
            "@h1:e5",
            "--template",
            "row-{{idx}}",
        ])
        .unwrap(),
        out_json,
    )
    .await
    .unwrap();
    let bc_env: ApiEnvelope<SyncBroadcastResponse> = serde_json::from_str(&bc_json.stdout).unwrap();
    let bc = bc_env.data.unwrap();
    assert_eq!(bc.group_id, "grp-01");
    assert_eq!(bc.seq, 1);
    assert_eq!(bc.delivered, 2);
    assert_eq!(bc.total_followers, 2);

    let bc_human = sahasra_cli::execute(
        Cli::try_parse_from([
            "sahasra",
            "--socket",
            &sock,
            "sync",
            "broadcast",
            "grp-01",
            "--action",
            "type",
            "--target",
            "@h1:e9",
        ])
        .unwrap(),
        out_human,
    )
    .await
    .unwrap();
    assert!(
        bc_human
            .stdout
            .contains("broadcast seq 2 to sync group grp-01")
    );
    assert!(bc_human.stdout.contains("delivered : 2/2"));

    let st = server.state.lock().await;
    assert_eq!(st.broadcast_requests.len(), 2);
    assert_eq!(st.broadcast_requests[0].1.action, "click");
    assert_eq!(st.broadcast_requests[0].1.target.as_deref(), Some("@h1:e5"));
    assert_eq!(
        st.broadcast_requests[0].1.template.as_deref(),
        Some("row-{{idx}}")
    );
}

#[tokio::test]
async fn daemon_client_handles_non_envelope_501_and_404_responses() {
    let server = MockUdsServer::start("http501");
    let client = server.client();
    let out_json = OutputConfig::new(true, false, true);

    // Raw non-envelope HTTP 501
    server.state.lock().await.forced_raw_response = Some(RawHttpOverride {
        status: 501,
        body: "phase6 endpoint disabled".to_owned(),
    });
    let err_501 = client.list_dag_runs().await.unwrap_err();
    assert_eq!(err_501.exit_code(), EXIT_USAGE_OR_CONFIG);
    let body_501 = err_501.to_error_body();
    assert_eq!(body_501.code, "NOT_IMPLEMENTED");
    assert!(body_501.message.contains("phase6 endpoint disabled"));
    assert!(
        body_501
            .hint
            .as_deref()
            .unwrap()
            .contains("Upgrade sahasrad")
    );
    let rendered_501 = format_error(out_json, &err_501);
    let parsed_501: Value = serde_json::from_str(&rendered_501).unwrap();
    assert_eq!(parsed_501["ok"], false);
    assert_eq!(parsed_501["error"]["code"], "NOT_IMPLEMENTED");

    // Raw non-envelope HTTP 404
    server.state.lock().await.forced_raw_response = Some(RawHttpOverride {
        status: 404,
        body: "Not Found".to_owned(),
    });
    let err_404 = client.list_sync_groups().await.unwrap_err();
    assert_eq!(err_404.exit_code(), EXIT_NOT_FOUND);
    match err_404 {
        CliError::Server(api_err) => {
            assert_eq!(api_err.code, ErrorCode::HandNotFound);
            assert!(api_err.message.contains("Not Found"));
        }
        other => panic!("expected CliError::Server for raw 404, got {other:?}"),
    }

    // Live proxy status vs missing enclave 404
    server.state.lock().await.insert_proxy_status(
        "p456-proxy",
        true,
        Some("127.0.0.1:18456"),
        IsolationLevel::L2,
    );
    let status = client.enclave_proxy_status("p456-proxy").await.unwrap();
    assert!(status.running);
    assert_eq!(status.listen_addr.as_deref(), Some("127.0.0.1:18456"));
    assert_eq!(status.isolation_level, IsolationLevel::L2);

    let missing_proxy_err = client
        .enclave_proxy_status("p456-unknown")
        .await
        .unwrap_err();
    assert_eq!(missing_proxy_err.exit_code(), EXIT_NOT_FOUND);
}

#[cfg(unix)]
#[tokio::test]
async fn cli_exec_injects_enclave_env_with_live_discovery_and_offline_fallback() {
    let server = MockUdsServer::start("exec");
    server.state.lock().await.insert_proxy_status(
        "p456-live",
        true,
        Some("127.0.0.1:18456"),
        IsolationLevel::L1,
    );
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    // 1. Live daemon proxy discovery injects SAHASRA_* and all proxy vars into child process
    let script = concat!(
        r#"printf '%s|%s|%s|%s|%s|%s' "#,
        r#""$SAHASRA_ENCLAVE" "$SAHASRA_ISOLATION_LEVEL" "$HTTP_PROXY" "$HTTPS_PROXY" "$ALL_PROXY" "$NO_PROXY""#,
    );
    let live_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "exec",
        "--enclave",
        "p456-live",
        "--",
        "sh",
        "-c",
        script,
    ])
    .unwrap();
    let live_outcome = sahasra_cli::execute(live_cli, out_json).await.unwrap();
    assert_eq!(live_outcome.exit_code, EXIT_OK);
    let live_env: ApiEnvelope<ExecResult> = serde_json::from_str(&live_outcome.stdout).unwrap();
    let live_data = live_env.data.unwrap();
    assert!(!live_data.dry_run);
    assert!(!live_data.timed_out);
    assert_eq!(live_data.exit_code, 0);
    assert_eq!(
        live_data.stdout,
        format!(
            "p456-live|l1|http://127.0.0.1:18456|http://127.0.0.1:18456|http://127.0.0.1:18456|{DEFAULT_NO_PROXY}"
        )
    );
    assert!(
        server
            .state
            .lock()
            .await
            .requests
            .iter()
            .any(|req| req.target == "/v1/enclaves/p456-live/proxy/status")
    );

    // 2. Daemon 404 proxy fallback still executes cleanly with enclave vars and empty proxy
    let fallback_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "exec",
        "--enclave",
        "p456-noproxy",
        "--",
        "sh",
        "-c",
        r#"printf '%s|%s|%s' "$SAHASRA_ENCLAVE" "$SAHASRA_ISOLATION_LEVEL" "${HTTP_PROXY:-NONE}""#,
    ])
    .unwrap();
    let fallback_outcome = sahasra_cli::execute(fallback_cli, out_json).await.unwrap();
    assert_eq!(fallback_outcome.exit_code, EXIT_OK);
    let fb_env: ApiEnvelope<ExecResult> = serde_json::from_str(&fallback_outcome.stdout).unwrap();
    let fb_data = fb_env.data.unwrap();
    assert_eq!(fb_data.stdout, "p456-noproxy|l1|NONE");
    assert!(!fb_data.env.contains_key("HTTP_PROXY"));

    // 3. Offline socket + explicit --proxy + non-zero exit code propagation (human output)
    let explicit_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        "/tmp/sahasra-offline-exec-99996.sock",
        "exec",
        "--enclave",
        "p456-off",
        "--proxy",
        "socks5://127.0.0.1:1080",
        "--",
        "sh",
        "-c",
        r#"printf '%s|%s' "$SAHASRA_ENCLAVE" "$ALL_PROXY"; exit 19"#,
    ])
    .unwrap();
    let explicit_outcome = sahasra_cli::execute(explicit_cli, out_human).await.unwrap();
    assert_eq!(explicit_outcome.exit_code, 19);
    assert_eq!(explicit_outcome.stdout, "p456-off|socks5://127.0.0.1:1080");
}

#[cfg(unix)]
#[tokio::test]
async fn cli_exec_dry_run_previews_without_spawning() {
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);
    let missing_sock = "/tmp/sahasra-offline-dry-99995.sock";

    let dry_outcome = run_cli(
        &[
            "sahasra",
            "--socket",
            missing_sock,
            "--json",
            "exec",
            "--enclave",
            "p456-dry",
            "--proxy",
            "127.0.0.1:19090",
            "--dry-run",
            "--",
            "__sahasra_nonexistent_cmd__",
            "--version",
        ],
        out_json,
    )
    .await;
    assert_eq!(dry_outcome.exit_code, EXIT_OK);
    let dry = serde_json::from_str::<ApiEnvelope<ExecResult>>(&dry_outcome.stdout)
        .unwrap()
        .data
        .unwrap();
    assert!(dry.dry_run && !dry.timed_out && dry.exit_code == EXIT_OK && dry.elapsed_ms == 0);
    assert_eq!(dry.command, "__sahasra_nonexistent_cmd__");
    assert_eq!(dry.args, vec!["--version"]);
    assert_eq!(
        dry.env.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:19090")
    );

    let dry_human = run_cli(
        &[
            "sahasra",
            "--socket",
            missing_sock,
            "exec",
            "--enclave",
            "p456-dry",
            "--dry-run",
            "--",
            "__sahasra_nonexistent_cmd__",
        ],
        out_human,
    )
    .await;
    assert!(
        dry_human
            .stdout
            .contains("[dry-run] enclave=p456-dry command=__sahasra_nonexistent_cmd__")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cli_exec_enforces_timeout_and_rejects_zero_timeout() {
    let out_json = OutputConfig::new(true, false, true);
    let missing_sock = "/tmp/sahasra-offline-timeout-99995.sock";

    let started = Instant::now();
    let timeout_outcome = run_cli(
        &[
            "sahasra",
            "--socket",
            missing_sock,
            "--json",
            "exec",
            "--enclave",
            "p456-timeout",
            "--timeout-secs",
            "1",
            "--",
            "sh",
            "-c",
            "sleep 10",
        ],
        out_json,
    )
    .await;
    assert!(
        started.elapsed().as_secs() < 5,
        "timeout command took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(timeout_outcome.exit_code, EXIT_ENGINE_TIMEOUT);
    let timeout_data = serde_json::from_str::<ApiEnvelope<ExecResult>>(&timeout_outcome.stdout)
        .unwrap()
        .data
        .unwrap();
    assert!(timeout_data.timed_out);
    assert_eq!(timeout_data.exit_code, EXIT_ENGINE_TIMEOUT);
    assert!(timeout_data.stderr.contains("timed out"));

    let zero_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        missing_sock,
        "exec",
        "--enclave",
        "p456-timeout",
        "--timeout-secs",
        "0",
        "--",
        "echo",
        "nope",
    ])
    .unwrap();
    let zero_err = sahasra_cli::execute(zero_cli, out_json).await.unwrap_err();
    assert_eq!(zero_err.exit_code(), EXIT_USAGE_OR_CONFIG);
}

#[tokio::test]
async fn cli_env_escapes_all_four_shells_safely() {
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);
    let tricky_proxy = r"127.0.0.1:18080/p?q=a'b\c$HOME";
    let offline_sock = "/tmp/sahasra-offline-env-99994.sock";

    let shell_cases = [
        (
            "bash",
            ShellKind::Bash,
            r"export HTTP_PROXY='http://127.0.0.1:18080/p?q=a'\''b\c$HOME'",
        ),
        (
            "zsh",
            ShellKind::Zsh,
            r"export HTTP_PROXY='http://127.0.0.1:18080/p?q=a'\''b\c$HOME'",
        ),
        (
            "fish",
            ShellKind::Fish,
            r"set -gx HTTP_PROXY 'http://127.0.0.1:18080/p?q=a\'b\\c$HOME'",
        ),
        (
            "powershell",
            ShellKind::Powershell,
            r"$env:HTTP_PROXY = 'http://127.0.0.1:18080/p?q=a''b\c$HOME'",
        ),
        (
            "pwsh",
            ShellKind::Powershell,
            r"$env:HTTP_PROXY = 'http://127.0.0.1:18080/p?q=a''b\c$HOME'",
        ),
    ];

    for (shell_flag, expected_kind, expected_line) in shell_cases {
        let human_res = run_cli(
            &[
                "sahasra",
                "--socket",
                offline_sock,
                "env",
                "--enclave",
                "p456-env",
                "--shell",
                shell_flag,
                "--proxy",
                tricky_proxy,
            ],
            out_human,
        )
        .await;
        assert_eq!(human_res.exit_code, EXIT_OK);
        assert!(
            human_res.stdout.lines().any(|line| line == expected_line),
            "shell `{shell_flag}` script mismatch:\n{}",
            human_res.stdout
        );

        let json_res = run_cli(
            &[
                "sahasra",
                "--socket",
                offline_sock,
                "--json",
                "env",
                "--enclave",
                "p456-env",
                "--shell",
                shell_flag,
                "--proxy",
                tricky_proxy,
            ],
            out_json,
        )
        .await;
        let data = serde_json::from_str::<ApiEnvelope<EnvExportOutput>>(&json_res.stdout)
            .unwrap()
            .data
            .unwrap();
        assert_eq!(data.shell, expected_kind);
        assert_eq!(
            data.proxy_addr.as_deref(),
            Some(r"http://127.0.0.1:18080/p?q=a'b\c$HOME")
        );
        assert_eq!(data.script, human_res.stdout);
    }
}

#[tokio::test]
async fn cli_env_discovers_live_proxy_and_falls_back_on_404() {
    let server = MockUdsServer::start("envlive");
    server.state.lock().await.insert_proxy_status(
        "p456-env-live",
        true,
        Some("127.0.0.1:18555"),
        IsolationLevel::L1,
    );
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);

    let live_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "env",
            "--enclave",
            "p456-env-live",
            "--shell",
            "bash",
        ],
        out_json,
    )
    .await;
    let live_data = serde_json::from_str::<ApiEnvelope<EnvExportOutput>>(&live_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(
        live_data.proxy_addr.as_deref(),
        Some("http://127.0.0.1:18555")
    );
    assert!(
        live_data
            .script
            .contains("export HTTP_PROXY='http://127.0.0.1:18555'")
    );

    let fb_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "env",
            "--enclave",
            "p456-env-404",
        ],
        out_json,
    )
    .await;
    let fb_data = serde_json::from_str::<ApiEnvelope<EnvExportOutput>>(&fb_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(fb_data.proxy_addr, None);
    assert!(!fb_data.vars.contains_key("HTTP_PROXY"));
}

fn build_phase456_mcp_frames() -> Vec<Value> {
    vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "clientInfo": { "name": "codex", "version": "1.0" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        mcp_call(
            3,
            "hand_hibernate",
            &json!({ "hand_id": "h1", "reason": "mcp idle save" }),
        ),
        mcp_call(
            4,
            "hand_migrate",
            &json!({ "hand_id": "h1", "to": "eco", "engine": "obscura", "reason": "trim memory" }),
        ),
        mcp_call(
            5,
            "hand_migrate",
            &json!({ "hand_id": "h1", "target_mode": "full", "target_engine": "chromium" }),
        ),
        mcp_call(
            6,
            "dag_run",
            &json!({
                "name": "mcp-workflow",
                "enclave": "research",
                "max_parallel": 2,
                "nodes": [
                    { "id": "step1", "kind": "browser" },
                    { "id": "gate1", "kind": "approval_gate" }
                ]
            }),
        ),
        mcp_call(
            7,
            "dag_approve",
            &json!({
                "run_id": "dag-01",
                "node_id": "gate1",
                "approved": true,
                "note": "approved via mcp"
            }),
        ),
    ]
}

#[tokio::test]
async fn mcp_phase456_tools_list_and_live_calls_over_uds() {
    let server = MockUdsServer::start("mcp456");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "worker", "research");
    let client = server.client();

    let responses =
        run_mcp_session(&build_phase456_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 7);
    assert_eq!(
        responses[0]["result"]["protocolVersion"],
        MCP_PROTOCOL_VERSION
    );

    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 25);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ALL_TOOL_NAMES);
    for mvp in MVP_TOOL_NAMES {
        assert!(names.contains(&mvp), "missing MVP tool `{mvp}`");
    }
    for p456 in PHASE456_TOOL_NAMES {
        assert!(names.contains(&p456), "missing Phase 4-6 tool `{p456}`");
    }
    for p7 in PHASE7_TOOL_NAMES {
        assert!(names.contains(&p7), "missing Phase 7 tool `{p7}`");
    }
    for we in WAVE_E_TOOL_NAMES {
        assert!(names.contains(&we), "missing Wave E tool `{we}`");
    }
    for wf in WAVE_F_TOOL_NAMES {
        assert!(names.contains(&wf), "missing Wave F tool `{wf}`");
    }
    for wg in WAVE_G_TOOL_NAMES {
        assert!(names.contains(&wg), "missing Wave G tool `{wg}`");
    }
    for wl in WAVE_L_TOOL_NAMES {
        assert!(names.contains(&wl), "missing Wave L tool `{wl}`");
    }
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }

    for resp in &responses[2..] {
        assert_eq!(resp["result"]["isError"], false, "unexpected error: {resp}");
    }

    let approve_payload: Value = serde_json::from_str(
        responses[6]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(approve_payload["state"], "completed");

    let st = server.state.lock().await;
    assert_eq!(
        st.hibernate_reasons,
        vec![("h1".to_owned(), Some("mcp idle save".to_owned()))]
    );
    assert_eq!(st.migrate_requests.len(), 2);
    assert_eq!(st.migrate_requests[0].1.target_mode, EngineMode::Eco);
    assert_eq!(st.migrate_requests[1].1.target_mode, EngineMode::Full);
    assert_eq!(st.dag_requests.len(), 1);
    assert_eq!(st.approve_requests.len(), 1);
    assert!(st.approve_requests[0].1.approved);
    for req in &st.requests {
        assert_eq!(
            req.headers.get("x-sahasra-client").map(String::as_str),
            Some("codex")
        );
        assert_eq!(
            req.headers.get("x-sahasra-caller").map(String::as_str),
            Some("mcp_agent")
        );
    }
}

#[tokio::test]
async fn mcp_phase456_enforces_read_only_guard() {
    let server = MockUdsServer::start("mcpro456");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h_ok", "allowed", "research");
    let client = server.client();

    let ro_cfg = McpConfig {
        enclave_allow: Vec::new(),
        read_only: true,
        client_name: Some("claude-code".to_owned()),
        ..McpConfig::default()
    };
    let ro_resps = run_mcp_session(
        &[
            mcp_call(1, "hand_hibernate", &json!({ "hand_id": "h_ok" })),
            mcp_call(
                2,
                "hand_migrate",
                &json!({ "hand_id": "h_ok", "to": "eco" }),
            ),
            mcp_call(
                3,
                "dag_run",
                &json!({ "enclave": "research", "nodes": [{ "id": "n1" }] }),
            ),
            mcp_call(
                4,
                "dag_approve",
                &json!({ "run_id": "dag-01", "node_id": "g1" }),
            ),
        ],
        ro_cfg,
        &client,
    )
    .await;
    assert_eq!(ro_resps.len(), 4);
    for blocked in &ro_resps {
        assert_eq!(blocked["result"]["isError"], true);
        let payload: Value =
            serde_json::from_str(blocked["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(payload["code"], "POLICY_FORBIDDEN");
    }
    assert!(server.state.lock().await.requests.is_empty());
}

#[tokio::test]
async fn mcp_phase456_enforces_enclave_allow_guard() {
    let server = MockUdsServer::start("mcpencl456");
    {
        let mut st = server.state.lock().await;
        st.insert_seed_hand("h_ok", "allowed", "research");
        st.insert_seed_hand("h_prod", "secret", "prod");
    }
    let client = server.client();
    let allow_cfg = McpConfig {
        enclave_allow: vec!["research".to_owned()],
        read_only: false,
        client_name: Some("claude-code".to_owned()),
        ..McpConfig::default()
    };

    let blocked_resps = run_mcp_session(
        &[
            mcp_call(10, "hand_hibernate", &json!({ "hand_id": "h_prod" })),
            mcp_call(
                11,
                "hand_migrate",
                &json!({ "hand_id": "h_prod", "to": "eco" }),
            ),
            mcp_call(
                12,
                "dag_run",
                &json!({ "enclave": "prod", "nodes": [{ "id": "n1" }] }),
            ),
            mcp_call(
                13,
                "dag_run",
                &json!({ "enclave": "research", "nodes": [{ "id": "n1", "enclave": "prod" }] }),
            ),
            mcp_call(
                14,
                "dag_run",
                &json!({
                    "enclave": "research",
                    "nodes": [{ "id": "n1", "kind": { "type": "cli", "enclave": "prod" } }]
                }),
            ),
        ],
        allow_cfg.clone(),
        &client,
    )
    .await;
    assert_eq!(blocked_resps.len(), 5);
    for resp in &blocked_resps {
        assert_eq!(resp["result"]["isError"], true);
        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["code"], "POLICY_FORBIDDEN");
    }
    assert!(
        !server
            .state
            .lock()
            .await
            .requests
            .iter()
            .any(|req| req.method == "POST")
    );

    // Allowed enclave (`research`) succeeds for hand_hibernate, hand_migrate, and dag_run
    let allowed_resps = run_mcp_session(
        &[
            mcp_call(20, "hand_hibernate", &json!({ "hand_id": "h_ok" })),
            mcp_call(
                21,
                "hand_migrate",
                &json!({ "hand_id": "h_ok", "to": "eco" }),
            ),
            mcp_call(
                22,
                "dag_run",
                &json!({ "enclave": "research", "nodes": [{ "id": "n1", "kind": "browser" }] }),
            ),
        ],
        allow_cfg,
        &client,
    )
    .await;
    for resp in &allowed_resps {
        assert_eq!(resp["result"]["isError"], false, "unexpected error: {resp}");
    }
}
