//! End-to-end async integration tests for `DaemonClient`, CLI command execution,
//! and the JSON-RPC 2.0 `stdio` MCP bridge against a real local HTTP/1.1-over-UDS mock daemon.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use chrono::Utc;
use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{DaemonClient, ResumeRequest};
use sahasra_cli::error::{
    CliError, EXIT_BUDGET_REJECTED, EXIT_DAEMON_UNREACHABLE, EXIT_ENGINE_TIMEOUT,
    EXIT_LICENSE_REQUIRED, EXIT_NOT_FOUND, EXIT_OK, EXIT_POLICY_OR_TAKEOVER, EXIT_USAGE_OR_CONFIG,
};
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, CORE_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, McpProfile,
    PHASE7_TOOL_NAMES, PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES,
    WAVE_G_TOOL_NAMES, WAVE_L_TOOL_NAMES, all_tool_definitions, serve_io,
    tool_definitions_for_profile,
};
use sahasra_cli::output::{OutputConfig, format_error};
use sahasra_cli::top::TopSnapshot;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, BrowserEngine, CommercialFeature, ConsoleEntry,
    ConsoleLogResponse, CreateHandRequest, Edition, EnclaveConfig, EngineMode, ErrorCode, HandId,
    HandKind, HandState, HandSummary, HealthResponse, InteractionMode, NavigateRequest,
    NavigateResponse, NetworkEntry, NetworkLogResponse, PdfExportRequest, PdfExportResponse,
    SahasraError, ScreenshotRequest, ScreenshotResponse, SnapshotMode, SnapshotNode,
    SnapshotRequest, SnapshotResponse, SwarmRunRequest, SwarmRunStatus, SwarmTaskResult,
    SwarmTaskSpec, SwarmTaskState, TakeoverRequest,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, oneshot};

#[path = "support/execution_cli.rs"]
mod execution_cli;
#[path = "support/network_detail_cli.rs"]
mod network_detail_cli;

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
        let dir = PathBuf::from(format!("/tmp/shcli-{pid}-{seq}-{tag}"));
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

#[derive(Debug)]
struct MockDaemonState {
    next_hand_seq: u64,
    next_swarm_seq: u64,
    hands: HashMap<String, HandSummary>,
    operations: HashMap<(String, String), sahasra_core::ExecutionProgress>,
    swarms: HashMap<String, SwarmRunStatus>,
    requests: Vec<RecordedRequest>,
    forced_error: Option<SahasraError>,
    socket_label: String,
}

impl MockDaemonState {
    fn new(socket_label: String) -> Self {
        Self {
            next_hand_seq: 1,
            next_swarm_seq: 1,
            hands: HashMap::new(),
            operations: HashMap::new(),
            swarms: HashMap::new(),
            requests: Vec::new(),
            forced_error: None,
            socket_label,
        }
    }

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
                title: Some("Example Domain".to_owned()),
                rss_mb: 140,
                pid: Some(41_000),
                snapshot_rev: 1,
                created_at: now,
                updated_at: now,
            },
        );
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<MockDaemonState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(MockDaemonState::new(
            socket.display().to_string(),
        )));
        let (tx, mut rx) = oneshot::channel::<()>();
        let shutdown_notify = Arc::new(Notify::new());

        let state_clone = Arc::clone(&state);
        let socket_clone = socket.clone();
        let notify_loop = Arc::clone(&shutdown_notify);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    () = notify_loop.notified() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let st = Arc::clone(&state_clone);
                        let sock = socket_clone.clone();
                        let notify_conn = Arc::clone(&notify_loop);
                        tokio::spawn(async move {
                            if let Ok(true) = handle_http1_connection(stream, st).await {
                                let _ = std::fs::remove_file(&sock);
                                notify_conn.notify_waiters();
                            }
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

    fn socket_path(&self) -> &Path {
        &self.socket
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
    state: Arc<Mutex<MockDaemonState>>,
) -> std::io::Result<bool> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 1024];
    let header_end;

    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(false);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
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

    let (status_code, resp_json) = {
        let mut guard = state.lock().await;
        guard.requests.push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
            headers,
            body: body.clone(),
        });
        route_mock_request(&mut guard, &method, &target, &body)
    };

    let reason = match status_code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        400 => "Bad Request",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_json}",
        resp_json.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    let path = target.split_once('?').map_or(target.as_str(), |(p, _)| p);
    Ok(method == "POST" && path == "/v1/shutdown" && status_code < 400)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn route_mock_request(
    state: &mut MockDaemonState,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    if let Some(err) = state.forced_error.take() {
        let status = err.http_status();
        let env: ApiEnvelope<Value> = ApiEnvelope::err(&err);
        return (status, serde_json::to_string(&env).unwrap());
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    match (method, path) {
        ("GET", "/v1/health") => {
            let health = HealthResponse {
                status: "ok".to_owned(),
                version: "0.1.0".to_owned(),
                pid: 48_210,
                uptime_secs: 360,
                edition: Edition::Community,
                active_hands: state.hands.len(),
                total_rss_mb: state.hands.values().map(|h| h.rss_mb).sum(),
                max_ram_mb: 2048,
                socket_path: state.socket_label.clone(),
                driver: None,
            };
            ok_json(200, &health)
        }
        ("POST", "/v1/shutdown") => {
            let parsed: Value = serde_json::from_str(body).unwrap_or_else(|_| json!({}));
            let closed_hands = state.hands.len();
            state.hands.clear();
            ok_json(
                200,
                &json!({
                    "shutting_down": true,
                    "closed_hands": closed_hands,
                    "force": parsed["force"],
                }),
            )
        }
        ("GET", "/v1/enclaves") => {
            let mut default_cfg = EnclaveConfig::default_for("default");
            "Default workspace".clone_into(&mut default_cfg.enclave.description);
            let list = vec![
                serde_json::to_value(default_cfg).unwrap(),
                json!({
                    "name": "research",
                    "description": "Research enclave",
                    "mode": "supervised",
                    "isolation_level": "l1",
                    "active_hands": 1
                }),
            ];
            ok_json(200, &list)
        }
        ("GET", "/v1/hands") => handle_list_hands(state, query),
        ("POST", "/v1/hands") => handle_create_hand(state, body),
        ("POST", "/v1/swarms") => handle_run_swarm(state, body),
        ("GET", p) if p.starts_with("/v1/swarms/") => {
            let swarm_id = &p["/v1/swarms/".len()..];
            match state.swarms.get(swarm_id) {
                Some(status) => ok_json(200, status),
                None => err_json(&SahasraError::HandNotFound(swarm_id.to_owned())),
            }
        }
        _ if path.starts_with("/v1/hands/") => {
            handle_hand_subroute(state, method, path, query, body)
        }
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled mock route {method} {path}"
        ))),
    }
}

fn handle_list_hands(state: &MockDaemonState, query: &str) -> (u16, String) {
    let mut enclave_filter = None;
    let mut state_filter = None;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "enclave" {
                enclave_filter = Some(v);
            } else if k == "state" {
                state_filter = Some(v);
            }
        }
    }

    let mut items: Vec<HandSummary> = state
        .hands
        .values()
        .filter(|h| enclave_filter.is_none_or(|e| h.enclave == e))
        .filter(|h| state_filter.is_none_or(|s| h.state.as_str().eq_ignore_ascii_case(s)))
        .cloned()
        .collect();
    items.sort_by(|a, b| a.hand_id.cmp(&b.hand_id));
    ok_json(200, &items)
}

fn handle_create_hand(state: &mut MockDaemonState, body: &str) -> (u16, String) {
    let req: CreateHandRequest = serde_json::from_str(body).unwrap();
    let seq = state.next_hand_seq;
    state.next_hand_seq += 1;
    let id = format!("h{seq}");
    let now = Utc::now();
    let summary = HandSummary {
        hand_id: HandId::new(&id),
        name: req.name,
        enclave: req.enclave,
        kind: HandKind::Browser,
        engine_mode: req.engine_mode,
        engine: req.engine.unwrap_or(BrowserEngine::Chromium),
        interaction_mode: req.interaction_mode,
        state: HandState::Running,
        url: req.url.or_else(|| Some("about:blank".to_owned())),
        title: Some("Loaded Page".to_owned()),
        rss_mb: 148,
        pid: Some(42_000 + u32::try_from(seq).unwrap_or(0)),
        snapshot_rev: 1,
        created_at: now,
        updated_at: now,
    };
    state.hands.insert(id, summary.clone());
    ok_json(201, &summary)
}

fn handle_run_swarm(state: &mut MockDaemonState, body: &str) -> (u16, String) {
    let req: SwarmRunRequest = serde_json::from_str(body).unwrap();
    let seq = state.next_swarm_seq;
    state.next_swarm_seq += 1;
    let swarm_id = format!("sw_{seq:02}");
    let results: Vec<SwarmTaskResult> = req
        .tasks
        .iter()
        .enumerate()
        .map(|(i, task)| SwarmTaskResult {
            task_id: task.id.clone(),
            hand_id: Some(HandId::new(format!("h_sw_{i}"))),
            state: SwarmTaskState::Succeeded,
            url: Some(task.url.clone()),
            elapsed_ms: 120,
            snapshot_rev: Some(1),
            output: Some("ok".to_owned()),
            error: None,
        })
        .collect();
    let status = SwarmRunStatus {
        swarm_id: swarm_id.clone(),
        total: results.len(),
        completed: results.len(),
        failed: 0,
        running: 0,
        results,
    };
    state.swarms.insert(swarm_id, status.clone());
    ok_json(201, &status)
}

fn handle_hand_subroute(
    state: &mut MockDaemonState,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
) -> (u16, String) {
    let rest = &path["/v1/hands/".len()..];
    let (hand_id, sub) = rest.split_once('/').unwrap_or((rest, ""));

    let Some(hand) = state.hands.get_mut(hand_id) else {
        return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
    };

    match (method, sub) {
        ("GET", "") => ok_json(200, hand),
        ("GET", "dialog") => ok_json(
            200,
            &json!({
                "hand_id": hand_id,
                "pending": { "id": "dlg1", "kind": "prompt", "message": "Name?", "url": "http://localhost/", "default_prompt": "Guest", "frame_id": null }
            }),
        ),
        ("POST", "dialog") => {
            let req: Value = serde_json::from_str(body).unwrap();
            ok_json(
                200,
                &json!({ "hand_id": hand_id, "dialog_id": req["dialog_id"], "action": req["action"] }),
            )
        }
        ("DELETE", "") => {
            hand.state = HandState::Closed;
            hand.rss_mb = 0;
            let closed = hand.clone();
            state.hands.remove(hand_id);
            ok_json(200, &closed)
        }
        ("POST", "navigate") => {
            let req: NavigateRequest = serde_json::from_str(body).unwrap();
            let url = req.url.unwrap_or_else(|| hand.url.clone().unwrap());
            hand.url = Some(url.clone());
            ok_json(
                200,
                &NavigateResponse {
                    hand_id: hand.hand_id.clone(),
                    url,
                    title: hand.title.clone().unwrap(),
                    snapshot_rev: hand.snapshot_rev,
                },
            )
        }
        ("POST", "snapshot") => handle_mock_snapshot(hand, body),
        ("POST", "execute") => execution_cli::mock_execute(hand, &mut state.operations, body),
        ("GET", sub) if sub.starts_with("operations/") => state
            .operations
            .get(&(hand_id.to_owned(), sub["operations/".len()..].to_owned()))
            .map_or_else(
                || err_json(&SahasraError::OperationNotFound),
                |progress| ok_json(200, progress),
            ),
        ("POST", "act" | "batch") => {
            let req: ActRequest = serde_json::from_str(body).unwrap();
            for action in &req.actions {
                if let ActKind::Navigate { url } = action {
                    hand.url = Some(url.clone());
                }
            }
            hand.snapshot_rev += 1;
            let act_response = ActResponse {
                hand_id: hand.hand_id.clone(),
                applied: req.actions.len(),
                url: hand.url.clone().unwrap_or_default(),
                snapshot_rev: hand.snapshot_rev,
                eval_results: Vec::new(),
            };
            ok_json(200, &act_response)
        }
        ("POST", "takeover") => {
            let _req: TakeoverRequest = serde_json::from_str(body).unwrap_or_default();
            hand.state = HandState::Paused;
            hand.interaction_mode = InteractionMode::Takeover;
            ok_json(200, hand)
        }
        ("POST", "resume") => {
            let req: ResumeRequest = serde_json::from_str(body).unwrap_or_default();
            hand.state = HandState::Running;
            hand.interaction_mode = InteractionMode::Headless;
            if req.snapshot {
                hand.snapshot_rev += 1;
            }
            ok_json(200, hand)
        }
        ("POST", "hibernate") => {
            hand.state = HandState::Hibernated;
            hand.rss_mb = 0;
            ok_json(200, hand)
        }
        ("GET", "console") => handle_mock_console(&hand.hand_id, query),
        ("GET", "network") => handle_mock_network(&hand.hand_id, query),
        ("GET", "network/detail") => network_detail_cli::mock_response(&hand.hand_id, query),
        ("POST", "screenshot") => handle_mock_screenshot(&hand.hand_id, body),
        ("POST", "pdf") => handle_mock_pdf(&hand.hand_id, body),
        _ => err_json(&SahasraError::Internal(format!(
            "unknown hand route {method} {path}"
        ))),
    }
}

fn handle_mock_snapshot(hand: &HandSummary, body: &str) -> (u16, String) {
    let req: SnapshotRequest = serde_json::from_str(body).unwrap();
    ok_json(200, &mock_snapshot(hand, &req))
}

fn mock_snapshot(hand: &HandSummary, req: &SnapshotRequest) -> SnapshotResponse {
    SnapshotResponse {
        hand_id: hand.hand_id.clone(),
        rev: hand.snapshot_rev,
        url: hand.url.clone().unwrap_or_default(),
        title: hand.title.clone().unwrap_or_default(),
        changed: req.mode == SnapshotMode::Full || req.since_rev != Some(hand.snapshot_rev),
        mode: req.mode,
        nodes: vec![SnapshotNode {
            handle: format!("@{}:e1", hand.hand_id),
            role: "button".to_owned(),
            name: "Submit".to_owned(),
            value: None,
            focusable: true,
            states: sahasra_core::AxStates::default(),
        }],
        removed_handles: if req.mode == SnapshotMode::Diff {
            vec![format!("@{}:e0", hand.hand_id)]
        } else {
            Vec::new()
        },
        text: format!("@{}:e1 button \"Submit\"", hand.hand_id),
    }
}

fn handle_mock_console(hand_id: &HandId, query: &str) -> (u16, String) {
    let mut level_filter = None;
    let mut limit = None;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "level" {
                level_filter = Some(v);
            } else if k == "limit" {
                limit = v.parse::<usize>().ok();
            }
        }
    }
    let all = vec![
        ConsoleEntry {
            level: "error".to_owned(),
            text: "TypeError: failed to fetch".to_owned(),
            timestamp_ms: 1_700_000_000_001,
            url: Some("https://example.com/app.js".to_owned()),
            line: Some(42),
        },
        ConsoleEntry {
            level: "log".to_owned(),
            text: "boot ok".to_owned(),
            timestamp_ms: 1_700_000_000_002,
            url: None,
            line: None,
        },
    ];
    let total_captured = all.len();
    let mut entries: Vec<ConsoleEntry> = all
        .into_iter()
        .filter(|e| level_filter.is_none_or(|lvl| e.level.eq_ignore_ascii_case(lvl)))
        .collect();
    if let Some(lim) = limit {
        entries.truncate(lim);
    }
    let resp = ConsoleLogResponse {
        hand_id: hand_id.clone(),
        entries,
        total_captured,
    };
    ok_json(200, &resp)
}

fn handle_mock_network(hand_id: &HandId, query: &str) -> (u16, String) {
    let mut status_min = None;
    let mut failed_only = false;
    let mut limit = None;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "status_min" {
                status_min = v.parse::<u16>().ok();
            } else if k == "failed_only" {
                failed_only = v == "true";
            } else if k == "limit" {
                limit = v.parse::<usize>().ok();
            }
        }
    }
    let all = vec![
        NetworkEntry {
            request_id: "req-1".to_owned(),
            method: "GET".to_owned(),
            url: "https://example.com/".to_owned(),
            status: Some(200),
            mime_type: Some("text/html".to_owned()),
            resource_type: Some("Document".to_owned()),
            duration_ms: Some(12),
            failed: false,
            error_text: None,
            timestamp_ms: 1_700_000_000_010,
        },
        NetworkEntry {
            request_id: "req-2".to_owned(),
            method: "POST".to_owned(),
            url: "https://example.com/api/checkout".to_owned(),
            status: Some(502),
            mime_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(88),
            failed: true,
            error_text: Some("Bad Gateway".to_owned()),
            timestamp_ms: 1_700_000_000_020,
        },
    ];
    let total_captured = all.len();
    let mut entries: Vec<NetworkEntry> = all
        .into_iter()
        .filter(|e| status_min.is_none_or(|min| e.status.is_some_and(|s| s >= min)))
        .filter(|e| !failed_only || e.failed)
        .collect();
    if let Some(lim) = limit {
        entries.truncate(lim);
    }
    let resp = NetworkLogResponse {
        hand_id: hand_id.clone(),
        entries,
        total_captured,
    };
    ok_json(200, &resp)
}

fn handle_mock_screenshot(hand_id: &HandId, body: &str) -> (u16, String) {
    let req: ScreenshotRequest = serde_json::from_str(body).unwrap_or_default();
    let (raw_bytes, mime_type): (&[u8], &str) = if req.format == "jpeg" {
        (b"\xFF\xD8\xFF\xE0MOCKJPEG", "image/jpeg")
    } else {
        (b"\x89PNG\r\n\x1a\nMOCKPNG", "image/png")
    };
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(raw_bytes);
    let resp = ScreenshotResponse {
        hand_id: hand_id.clone(),
        format: req.format,
        mime_type: mime_type.to_owned(),
        width: 1280,
        height: 720,
        byte_len: raw_bytes.len(),
        data_b64,
    };
    ok_json(200, &resp)
}

fn handle_mock_pdf(hand_id: &HandId, body: &str) -> (u16, String) {
    let _req: PdfExportRequest = serde_json::from_str(body).unwrap_or_default();
    let raw_bytes: &[u8] = b"%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n";
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(raw_bytes);
    let resp = PdfExportResponse {
        hand_id: hand_id.clone(),
        mime_type: "application/pdf".to_owned(),
        byte_len: raw_bytes.len(),
        data_b64,
    };
    ok_json(200, &resp)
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

#[tokio::test]
async fn daemon_client_hand_actions_and_lifecycle_over_real_uds() {
    let server = MockUdsServer::start("client");
    let client = server.client();

    let health = client.health().await.unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.edition, Edition::Community);
    assert_eq!(health.active_hands, 0);

    let enclaves = client.list_enclaves().await.unwrap();
    assert_eq!(enclaves.len(), 2);
    assert_eq!(enclaves[0].name, "default");
    assert_eq!(enclaves[1].name, "research");

    let created = client
        .create_hand(&CreateHandRequest {
            name: "smoke".to_owned(),
            enclave: "default".to_owned(),
            url: Some("https://example.com".to_owned()),
            engine_mode: EngineMode::Full,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        })
        .await
        .unwrap();
    assert_eq!(created.hand_id.as_str(), "h1");
    assert_eq!(created.state, HandState::Running);
    assert_eq!(client.get_hand("h1").await.unwrap().name, "smoke");
    assert_eq!(
        client
            .list_hands(Some("running"), Some("default"))
            .await
            .unwrap()
            .len(),
        1
    );

    let snap = client
        .snapshot_hand("h1", &SnapshotRequest::default())
        .await
        .unwrap();
    assert_eq!(snap.rev, 1);
    assert!(snap.changed);
    assert_eq!(snap.nodes[0].handle, "@h1:e1");

    let act = client
        .act_hand(
            "h1",
            &ActRequest {
                actions: vec![
                    ActKind::Navigate {
                        url: "https://docs.rs".to_owned(),
                    },
                    ActKind::Click {
                        handle: "@h1:e1".to_owned(),
                    },
                ],
            },
        )
        .await
        .unwrap();
    assert_eq!(act.applied, 2);
    assert_eq!(act.url, "https://docs.rs");
    assert_eq!(act.snapshot_rev, 2);

    let taken = client
        .takeover_hand(
            "h1",
            &TakeoverRequest {
                reason: Some("2FA".to_owned()),
            },
        )
        .await
        .unwrap();
    assert_eq!(taken.state, HandState::Paused);
    assert_eq!(taken.interaction_mode, InteractionMode::Takeover);

    let resumed = client
        .resume_hand(
            "h1",
            &ResumeRequest {
                note: Some("done".to_owned()),
                snapshot: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.state, HandState::Running);
    assert_eq!(resumed.snapshot_rev, 3);

    assert_eq!(
        client.hibernate_hand("h1").await.unwrap().state,
        HandState::Hibernated
    );
    assert_eq!(
        client.delete_hand("h1").await.unwrap().state,
        HandState::Closed
    );
}

#[tokio::test]
async fn daemon_client_swarm_and_shutdown_over_real_uds() {
    let server = MockUdsServer::start("swarm");
    let client = server.client();

    let swarm = client
        .run_swarm(&SwarmRunRequest {
            concurrency: 2,
            enclave: "default".to_owned(),
            tasks: vec![SwarmTaskSpec {
                id: "t1".to_owned(),
                name: None,
                enclave: None,
                url: "https://example.com".to_owned(),
                actions: Vec::new(),
                timeout_secs: Some(30),
            }],
        })
        .await
        .unwrap();
    assert_eq!(swarm.swarm_id, "sw_01");
    assert_eq!(swarm.completed, 1);
    assert_eq!(client.get_swarm("sw_01").await.unwrap(), swarm);

    let shutdown = client.shutdown(false).await.unwrap();
    assert_eq!(shutdown["shutting_down"], true);
    let reqs = &server.state.lock().await.requests;
    assert!(
        reqs.iter()
            .any(|r| r.method == "POST" && r.target == "/v1/shutdown")
    );
}

#[tokio::test]
async fn cli_stop_command_calls_v1_shutdown_and_waits_for_socket_cleanup() {
    let server = MockUdsServer::start("stop-graceful");
    let sock = server.socket_path().to_str().unwrap().to_owned();
    let cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "stop"]).unwrap();
    let outcome = sahasra_cli::execute(cli, OutputConfig::new(false, false, true))
        .await
        .unwrap();
    assert_eq!(outcome.exit_code, EXIT_OK);
    assert_eq!(outcome.stdout, "sahasrad graceful shutdown requested.");
    assert!(
        !server.socket_path().exists(),
        "expected socket `{sock}` to be removed before `sahasra stop` returns"
    );
    {
        let reqs = &server.state.lock().await.requests;
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].target, "/v1/shutdown");
        let payload: Value = serde_json::from_str(&reqs[0].body).unwrap();
        assert_eq!(payload["force"], false);
    }

    let force_server = MockUdsServer::start("stop-force");
    let force_sock = force_server.socket_path().to_str().unwrap().to_owned();
    let cli_force = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &force_sock,
        "--json",
        "stop",
        "--force",
    ])
    .unwrap();
    let force_outcome = sahasra_cli::execute(cli_force, OutputConfig::new(true, false, true))
        .await
        .unwrap();
    assert_eq!(force_outcome.exit_code, EXIT_OK);
    assert!(!force_server.socket_path().exists());
    let env: ApiEnvelope<Value> = serde_json::from_str(&force_outcome.stdout).unwrap();
    assert!(env.ok);
    let data = env.data.unwrap();
    assert_eq!(data["shutting_down"], true);
    assert_eq!(data["force"], true);
}

#[tokio::test]
async fn daemon_client_maps_error_envelopes_and_unreachable_socket_exit_codes() {
    let server = MockUdsServer::start("errs");
    let client = server.client();

    let cases: Vec<(SahasraError, i32, ErrorCode)> = vec![
        (
            SahasraError::InvalidConfig("bad".to_owned()),
            EXIT_USAGE_OR_CONFIG,
            ErrorCode::InvalidConfig,
        ),
        (
            SahasraError::HandNotFound("h99".to_owned()),
            EXIT_NOT_FOUND,
            ErrorCode::HandNotFound,
        ),
        (
            SahasraError::RamBudgetExceeded {
                requested_mb: 512,
                used_mb: 1900,
                limit_mb: 2048,
            },
            EXIT_BUDGET_REJECTED,
            ErrorCode::RamBudgetExceeded,
        ),
        (
            SahasraError::PolicyDenied("human_only".to_owned()),
            EXIT_POLICY_OR_TAKEOVER,
            ErrorCode::PolicyDenied,
        ),
        (
            SahasraError::ProtocolError("cdp timeout".to_owned()),
            EXIT_ENGINE_TIMEOUT,
            ErrorCode::ProtocolError,
        ),
        (
            SahasraError::LicenseRequired {
                feature: CommercialFeature::DeskAdvancedSwarmGrid,
                required_edition: Edition::Pro,
                current_edition: Edition::Community,
                hint: "upgrade".to_owned(),
            },
            EXIT_LICENSE_REQUIRED,
            ErrorCode::LicenseRequired,
        ),
    ];

    for (injected, expected_exit, expected_code) in cases {
        server.state.lock().await.forced_error = Some(injected);
        let err = client.health().await.unwrap_err();
        assert_eq!(err.exit_code(), expected_exit);
        match err {
            CliError::Server(body) => assert_eq!(body.code, expected_code),
            other => panic!("expected CliError::Server, got {other:?}"),
        }
    }

    // Missing socket -> DaemonUnreachable with exit code 3
    let missing_client = DaemonClient::new("/tmp/sahasra-definitely-missing-socket-99999.sock");
    let err = missing_client.health().await.unwrap_err();
    assert_eq!(err.exit_code(), EXIT_DAEMON_UNREACHABLE);
    assert!(matches!(err, CliError::DaemonUnreachable { .. }));
}

#[tokio::test]
async fn cli_execute_accepts_eco_engine_and_rejects_empty_name() {
    let out_json = OutputConfig::new(true, false, true);

    // Invalid empty hand name still returns exit code 2 with JSON error envelope without contacting daemon
    let server = MockUdsServer::start("clieco");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let bad_cli = Cli::try_parse_from([
        "sahasra", "--socket", &sock, "--json", "hand", "create", "--name", "   ",
    ])
    .unwrap();
    let bad_err = sahasra_cli::execute(bad_cli, out_json).await.unwrap_err();
    assert_eq!(bad_err.exit_code(), EXIT_USAGE_OR_CONFIG);
    assert_eq!(bad_err.to_error_body().code, "INVALID_CONFIG");
    let bad_rendered = format_error(out_json, &bad_err);
    let bad_parsed: Value = serde_json::from_str(&bad_rendered).unwrap();
    assert_eq!(bad_parsed["ok"], false);
    assert_eq!(bad_parsed["error"]["code"], "INVALID_CONFIG");
    assert!(server.state.lock().await.requests.is_empty());

    // `--engine eco` is accepted and transmitted cleanly to `POST /v1/hands`
    let eco_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "hand",
        "create",
        "--name",
        "eco-test",
        "--engine",
        "eco",
        "--url",
        "https://example.com",
    ])
    .unwrap();
    let eco_res = sahasra_cli::execute(eco_cli, out_json).await.unwrap();
    assert_eq!(eco_res.exit_code, EXIT_OK);
    let eco_env: ApiEnvelope<HandSummary> = serde_json::from_str(&eco_res.stdout).unwrap();
    assert!(eco_env.ok);
    let eco_hand = eco_env.data.unwrap();
    assert_eq!(eco_hand.name, "eco-test");
    assert_eq!(eco_hand.engine_mode, EngineMode::Eco);

    let reqs = &server.state.lock().await.requests;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].target, "/v1/hands");
    let sent_body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(sent_body["engine_mode"], "eco");
    assert!(sent_body.get("engine").is_none());
}

#[tokio::test]
async fn cli_execute_handles_live_commands_and_eco_swarm() {
    let out_json = OutputConfig::new(true, false, true);
    let server = MockUdsServer::start("cliexec");
    let sock = server.socket_path().to_string_lossy().into_owned();

    // Live `start` (idempotent when daemon already running), `hand create`, `top --json`, `swarm` (eco manifest), `mcp print-config`
    let start_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "--json", "start"]).unwrap();
    let start_res = sahasra_cli::execute(start_cli, out_json).await.unwrap();
    assert_eq!(start_res.exit_code, EXIT_OK);
    let start_env: ApiEnvelope<HealthResponse> = serde_json::from_str(&start_res.stdout).unwrap();
    assert!(start_env.ok);

    let create_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "hand",
        "create",
        "--name",
        "alpha",
        "--url",
        "https://example.com",
    ])
    .unwrap();
    assert_eq!(
        sahasra_cli::execute(create_cli, out_json)
            .await
            .unwrap()
            .exit_code,
        EXIT_OK
    );

    let top_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "--json", "top"]).unwrap();
    let top_res = sahasra_cli::execute(top_cli, out_json).await.unwrap();
    let top_env: ApiEnvelope<TopSnapshot> = serde_json::from_str(&top_res.stdout).unwrap();
    assert!(top_env.ok);
    assert_eq!(top_env.data.unwrap().hands.len(), 1);

    let tasks_toml = server.dir_path().join("tasks.toml");
    let swarm_out = server.dir_path().join("swarm-out.json");
    std::fs::write(
        &tasks_toml,
        "[swarm]\nname = \"smoke-swarm\"\ndefault_enclave = \"default\"\nengine_mode = \"eco\"\nconcurrency = 2\n\n[[tasks]]\nid = \"t1\"\nurl = \"https://example.com\"\n",
    )
    .unwrap();
    let swarm_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "swarm",
        "--task",
        tasks_toml.to_str().unwrap(),
        "--out",
        swarm_out.to_str().unwrap(),
    ])
    .unwrap();
    assert_eq!(
        sahasra_cli::execute(swarm_cli, out_json)
            .await
            .unwrap()
            .exit_code,
        EXIT_OK
    );
    assert!(swarm_out.is_file());

    let print_cfg_cli =
        Cli::try_parse_from(["sahasra", "mcp", "print-config", "--client", "claude-code"]).unwrap();
    let cfg_res = sahasra_cli::execute(print_cfg_cli, OutputConfig::new(false, false, true))
        .await
        .unwrap();
    let cfg_val: Value = serde_json::from_str(&cfg_res.stdout).unwrap();
    assert_eq!(cfg_val["mcpServers"]["sahasra"]["command"], "sahasra");
    assert_eq!(
        cfg_val["mcpServers"]["sahasra"]["args"],
        json!(["mcp", "--client-name", "claude-code"])
    );
}

fn mcp_call(id: i32, name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

fn build_all_10_mcp_tool_frames() -> Vec<Value> {
    vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "clientInfo": { "name": "claude-code", "version": "1.0" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        mcp_call(
            4,
            "hand_create",
            &json!({ "name": "mcp-hand", "enclave": "research", "url": "https://docs.rs" }),
        ),
        mcp_call(5, "hand_list", &json!({})),
        mcp_call(
            6,
            "hand_navigate",
            &json!({ "hand_id": "h1", "url": "https://example.com", "return_snapshot": true }),
        ),
        mcp_call(
            7,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "mode": "full" }),
        ),
        mcp_call(
            8,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "click", "ref": "@h1:e1", "return_diff": true }),
        ),
        mcp_call(
            9,
            "hand_batch",
            &json!({
                "hand_id": "h1",
                "steps": [
                    { "action": "fill", "ref": "@h1:e1", "value": "hi" },
                    { "action": "wait", "ms": 10 }
                ]
            }),
        ),
        mcp_call(
            10,
            "swarm_run",
            &json!({
                "concurrency": 2,
                "enclave": "research",
                "tasks": [{ "id": "t1", "url": "https://example.com" }]
            }),
        ),
        mcp_call(11, "swarm_status", &json!({ "swarm_id": "sw_01" })),
        mcp_call(
            12,
            "hand_request_takeover",
            &json!({ "hand_id": "h1", "reason": "MFA required" }),
        ),
        mcp_call(
            13,
            "hand_close",
            &json!({ "hand_id": "h1", "mode": "close" }),
        ),
    ]
}

#[tokio::test]
async fn mcp_bridge_handles_protocol_all_10_tools_and_client_attribution() {
    let server = MockUdsServer::start("mcp10");
    let client = server.client();
    let frames = build_all_10_mcp_tool_frames();
    let responses = run_mcp_session(&frames, McpConfig::default(), &client).await;

    // 14 frames sent, 1 notification -> exactly 13 responses
    assert_eq!(responses.len(), 13);
    assert_eq!(
        responses[0]["result"]["protocolVersion"],
        MCP_PROTOCOL_VERSION
    );
    assert_eq!(responses[1]["result"], json!({}));

    let tools = responses[2]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 25);
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(tool_names, ALL_TOOL_NAMES);
    for name in MVP_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing MVP tool `{name}`");
    }
    for name in PHASE456_TOOL_NAMES {
        assert!(
            tool_names.contains(&name),
            "missing Phase 4-6 tool `{name}`"
        );
    }
    for name in PHASE7_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing Phase 7 tool `{name}`");
    }
    for name in WAVE_E_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing Wave E tool `{name}`");
    }
    for name in WAVE_F_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing Wave F tool `{name}`");
    }
    for name in WAVE_G_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing Wave G tool `{name}`");
    }
    for name in WAVE_L_TOOL_NAMES {
        assert!(tool_names.contains(&name), "missing Wave L tool `{name}`");
    }
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }

    for resp in &responses[3..] {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected tool error: {resp}"
        );
    }

    let recorded = server.state.lock().await;
    assert!(!recorded.requests.is_empty());
    for req in &recorded.requests {
        assert_eq!(
            req.headers.get("x-sahasra-client").map(String::as_str),
            Some("claude-code")
        );
        assert_eq!(
            req.headers.get("x-sahasra-caller").map(String::as_str),
            Some("mcp_agent")
        );
    }
}

#[tokio::test]
async fn mcp_bridge_enforces_read_only_mode() {
    let server = MockUdsServer::start("mcpro");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h_ok", "allowed-hand", "research");
    let client = server.client();

    let ro_config = McpConfig {
        enclave_allow: Vec::new(),
        read_only: true,
        client_name: Some("codex".to_owned()),
        ..McpConfig::default()
    };
    let ro_resps = run_mcp_session(
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "hand_create", "arguments": { "name": "nope" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "hand_act", "arguments": { "hand_id": "h_ok", "action": "click", "ref": "@h_ok:e1" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "hand_close", "arguments": { "hand_id": "h_ok" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "hand_snapshot", "arguments": { "hand_id": "h_ok" } }
            }),
        ],
        ro_config,
        &client,
    )
    .await;

    for blocked in &ro_resps[0..3] {
        assert_eq!(blocked["result"]["isError"], true);
        let payload: Value =
            serde_json::from_str(blocked["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(payload["code"], "POLICY_FORBIDDEN");
    }
    assert_eq!(ro_resps[3]["result"]["isError"], false);

    let reqs = &server.state.lock().await.requests;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].target, "/v1/hands/h_ok/snapshot");
}

#[tokio::test]
async fn mcp_bridge_enforces_enclave_allowlist() {
    let server = MockUdsServer::start("mcpencl");
    {
        let mut st = server.state.lock().await;
        st.insert_seed_hand("h_ok", "allowed-hand", "research");
        st.insert_seed_hand("h_secret", "blocked-hand", "prod");
    }
    let client = server.client();

    let allow_cfg = McpConfig {
        enclave_allow: vec!["research".to_owned()],
        read_only: false,
        client_name: Some("codex".to_owned()),
        ..McpConfig::default()
    };
    let allow_resps = run_mcp_session(
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "hand_create", "arguments": { "name": "bad", "enclave": "prod" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "hand_act", "arguments": { "hand_id": "h_secret", "action": "click", "ref": "@h_secret:e1" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": { "name": "hand_list", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": "swarm_run", "arguments": { "enclave": "prod", "tasks": [{ "id": "t1", "url": "https://example.com" }] } }
            }),
        ],
        allow_cfg,
        &client,
    )
    .await;

    for idx in [0, 1, 3] {
        assert_eq!(allow_resps[idx]["result"]["isError"], true);
        let payload: Value = serde_json::from_str(
            allow_resps[idx]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(payload["code"], "POLICY_FORBIDDEN");
    }

    assert_eq!(allow_resps[2]["result"]["isError"], false);
    let list_payload: Value = serde_json::from_str(
        allow_resps[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let visible_hands = list_payload["hands"].as_array().unwrap();
    assert_eq!(visible_hands.len(), 1);
    assert_eq!(visible_hands[0]["hand_id"], "h_ok");

    let reqs = &server.state.lock().await.requests;
    assert!(!reqs.iter().any(|r| r.method == "POST"));
}

#[tokio::test]
async fn mcp_bridge_handles_malformed_frames_unknown_methods_and_unreachable_daemon() {
    let missing_client = DaemonClient::new("/tmp/sahasra-mcp-missing-sock-99998.sock");
    let raw_input = concat!(
        "{not valid json}\n",
        "\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"unknown/method\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"does_not_exist\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"hand_list\",\"arguments\":{}}}\n",
    );

    let mut out = Vec::new();
    serve_io(
        BufReader::new(raw_input.as_bytes()),
        &mut out,
        McpConfig::default(),
        &missing_client,
    )
    .await
    .unwrap();

    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["error"]["code"], -32_700);
    assert_eq!(lines[1]["error"]["code"], -32_601);
    assert_eq!(lines[2]["error"]["code"], -32_602);
    assert_eq!(lines[3]["result"]["isError"], true);
    let err_payload: Value =
        serde_json::from_str(lines[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(err_payload["code"], "DAEMON_UNREACHABLE");
}

#[tokio::test]
async fn mcp_bridge_accepts_eco_engine_in_hand_create_and_schema() {
    let server = MockUdsServer::start("mcpeco");
    let client = server.client();

    let resps = run_mcp_session(
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            mcp_call(
                2,
                "hand_create",
                &json!({
                    "name": "eco-mcp",
                    "enclave": "research",
                    "engine": "eco",
                    "driver": "native_http_eco",
                    "url": "https://example.com"
                }),
            ),
            mcp_call(
                3,
                "hand_create",
                &json!({
                    "name": "bad-engine",
                    "engine": "bogus"
                }),
            ),
        ],
        McpConfig::default(),
        &client,
    )
    .await;

    assert_eq!(resps.len(), 3);
    let tools = resps[0]["result"]["tools"].as_array().unwrap();
    let hand_create = tools.iter().find(|t| t["name"] == "hand_create").unwrap();
    assert_eq!(
        hand_create["inputSchema"]["properties"]["engine"]["enum"],
        json!(["full", "eco"])
    );

    assert_eq!(resps[1]["result"]["isError"], false);
    let created: HandSummary =
        serde_json::from_str(resps[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(created.name, "eco-mcp");
    assert_eq!(created.engine, BrowserEngine::NativeHttpEco);
    assert_eq!(created.engine_mode, EngineMode::Eco);

    assert_eq!(resps[2]["result"]["isError"], true);
    let err_payload: Value =
        serde_json::from_str(resps[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(err_payload["code"], "INVALID_PARAMS");
    assert!(
        err_payload["message"]
            .as_str()
            .unwrap()
            .contains("expected `full` or `eco`")
    );

    let recorded = server.state.lock().await;
    assert_eq!(recorded.requests.len(), 1);
    assert_eq!(recorded.requests[0].method, "POST");
    assert_eq!(recorded.requests[0].target, "/v1/hands");
    let sent_body: Value = serde_json::from_str(&recorded.requests[0].body).unwrap();
    assert_eq!(sent_body["engine_mode"], "eco");
    assert_eq!(sent_body["engine"], "native_http_eco");
}

#[tokio::test]
async fn mcp_initialize_negotiates_supported_protocol_versions() {
    let server = MockUdsServer::start("mcpver");
    let client = server.client();

    let resps = run_mcp_session(
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "clientInfo": { "name": "mcp-host", "version": "2.0" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2099-01-01",
                    "clientInfo": { "name": "future-host", "version": "9.0" }
                }
            }),
        ],
        McpConfig::default(),
        &client,
    )
    .await;

    assert_eq!(resps.len(), 2);
    assert_eq!(resps[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(resps[1]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
}

#[tokio::test]
async fn mcp_tools_declare_all_four_boolean_annotations() {
    let server = MockUdsServer::start("mcpann");
    let client = server.client();

    let resps = run_mcp_session(
        &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })],
        McpConfig::default(),
        &client,
    )
    .await;

    assert_eq!(resps.len(), 1);
    let tools = resps[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), ALL_TOOL_NAMES.len());

    let mut read_only_count = 0_usize;
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let annotations = tool["annotations"]
            .as_object()
            .unwrap_or_else(|| panic!("MCP tool `{name}` missing `annotations` object"));

        let read_only = annotations
            .get("readOnlyHint")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("MCP tool `{name}` missing boolean `readOnlyHint`"));
        let destructive = annotations
            .get("destructiveHint")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("MCP tool `{name}` missing boolean `destructiveHint`"));
        let idempotent = annotations
            .get("idempotentHint")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("MCP tool `{name}` missing boolean `idempotentHint`"));
        let _open_world = annotations
            .get("openWorldHint")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("MCP tool `{name}` missing boolean `openWorldHint`"));

        assert_eq!(
            read_only,
            McpConfig::is_read_only_tool(name),
            "tool `{name}` readOnlyHint drifted from McpConfig::is_read_only_tool"
        );
        if read_only {
            read_only_count += 1;
            assert!(
                !destructive,
                "read-only tool `{name}` must set destructiveHint=false"
            );
            assert!(
                idempotent,
                "read-only tool `{name}` must set idempotentHint=true"
            );
        }
    }
    assert_eq!(read_only_count, 7);

    let expected = [
        ("hand_list", (true, false, true, false)),
        ("hand_inspect", (true, false, true, false)),
        ("hand_create", (false, false, false, true)),
        ("hand_act", (false, true, false, true)),
        ("sahasra_system_reload", (false, false, true, false)),
        ("sahasra_script_manage", (false, true, false, false)),
        ("sahasra_system_update", (false, true, false, true)),
    ];
    for (name, (ro, dest, idem, open)) in expected {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing tool `{name}`"));
        assert_eq!(
            tool["annotations"],
            json!({
                "readOnlyHint": ro,
                "destructiveHint": dest,
                "idempotentHint": idem,
                "openWorldHint": open
            })
        );
    }
}

#[tokio::test]
async fn mcp_hand_snapshot_default_lean_vs_include_nodes_and_compact_wire() {
    let server = MockUdsServer::start("mcpleansnap");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "lean-hand", "default");
    let client = server.client();

    let resps = run_mcp_session(
        &[
            mcp_call(1, "hand_snapshot", &json!({ "hand_id": "h1" })),
            mcp_call(
                2,
                "hand_snapshot",
                &json!({ "hand_id": "h1", "mode": "diff", "since_rev": 0 }),
            ),
            mcp_call(
                3,
                "hand_snapshot",
                &json!({ "hand_id": "h1", "include_nodes": true }),
            ),
        ],
        McpConfig::default(),
        &client,
    )
    .await;

    assert_eq!(resps.len(), 3);

    // 1. Default hand_snapshot: compact JSON, lean payload with `snapshot`, no `nodes`, no empty `removed_handles`
    assert_eq!(resps[0]["result"]["isError"], false);
    let raw_default = resps[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        !raw_default.contains("\n  "),
        "MCP tool_ok_result must emit compact JSON without pretty-print indentation: {raw_default}"
    );
    let lean: Value = serde_json::from_str(raw_default).unwrap();
    assert_eq!(lean["hand_id"], "h1");
    assert_eq!(lean["rev"], 1);
    assert_eq!(lean["url"], "https://example.com");
    assert_eq!(lean["title"], "Example Domain");
    assert_eq!(lean["changed"], true);
    assert_eq!(lean["mode"], "full");
    assert_eq!(lean["snapshot"], "@h1:e1 button \"Submit\"");
    assert!(
        lean.get("nodes").is_none(),
        "default hand_snapshot must omit `nodes`: {lean}"
    );
    assert!(
        lean.get("removed_handles").is_none(),
        "empty `removed_handles` must be omitted: {lean}"
    );

    // 2. Diff snapshot with non-empty removed_handles includes `removed_handles` while omitting `nodes`
    assert_eq!(resps[1]["result"]["isError"], false);
    let diff_lean: Value =
        serde_json::from_str(resps[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(diff_lean["mode"], "diff");
    assert_eq!(diff_lean["removed_handles"], json!(["@h1:e0"]));
    assert!(diff_lean.get("nodes").is_none());

    // 3. Explicit include_nodes: true returns full SnapshotResponse including `nodes[]`
    assert_eq!(resps[2]["result"]["isError"], false);
    let raw_full = resps[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!raw_full.contains("\n  "));
    let full: Value = serde_json::from_str(raw_full).unwrap();
    let nodes = full["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["handle"], "@h1:e1");
    assert_eq!(nodes[0]["role"], "button");
    assert_eq!(nodes[0]["name"], "Submit");
    assert_eq!(full["text"], "@h1:e1 button \"Submit\"");
}

#[tokio::test]
async fn mcp_navigate_act_and_batch_propagate_include_text() {
    let server = MockUdsServer::start("mcpinctxt");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "text-hand", "default");
    let client = server.client();

    let frames = [
        mcp_call(
            1,
            "hand_navigate",
            &json!({ "hand_id": "h1", "url": "https://a.example", "return_snapshot": true, "include_text": true }),
        ),
        mcp_call(
            2,
            "hand_navigate",
            &json!({ "hand_id": "h1", "url": "https://b.example", "return_snapshot": true }),
        ),
        mcp_call(
            3,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "click", "ref": "@h1:e1", "return_diff": true, "include_text": true }),
        ),
        mcp_call(
            4,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "click", "ref": "@h1:e1", "return_diff": true }),
        ),
        mcp_call(
            5,
            "hand_batch",
            &json!({
                "hand_id": "h1",
                "steps": [{ "action": "fill", "ref": "@h1:e1", "value": "hello" }, { "action": "click", "ref": "@h1:e1" }],
                "return_diff": true,
                "include_text": true
            }),
        ),
        mcp_call(
            6,
            "hand_batch",
            &json!({ "hand_id": "h1", "steps": [{ "action": "click", "ref": "@h1:e1" }], "return_diff": true }),
        ),
    ];
    let resps = run_mcp_session(&frames, McpConfig::default(), &client).await;

    assert_eq!(resps.len(), 6);
    for resp in &resps {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected tool error: {resp}"
        );
    }

    let recorded = server.state.lock().await;
    // Native navigations keep their follow-up snapshots. Four writes and
    // their observations each occupy one request under the daemon Hand lock.
    let snap_reqs: Vec<SnapshotRequest> = recorded
        .requests
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/hands/h1/snapshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    let writes: Vec<sahasra_core::ExecuteRequest> = recorded
        .requests
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/hands/h1/execute")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    assert_eq!(snap_reqs.len(), 2);
    assert!(snap_reqs.iter().all(|r| r.mode == SnapshotMode::Full));
    assert_eq!(
        snap_reqs.iter().map(|r| r.include_text).collect::<Vec<_>>(),
        vec![true, false]
    );
    assert_eq!(writes.len(), 4);
    assert!(writes.iter().all(|r| r.return_diff));
    assert_eq!(
        writes.iter().map(|r| r.include_text).collect::<Vec<_>>(),
        vec![true, false, true, false]
    );
}

#[tokio::test]
async fn mcp_profile_core_lists_10_tools_and_rejects_non_core_calls() {
    let server = MockUdsServer::start("mcpcore");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "core-hand", "default");
    let client = server.client();

    let core_cfg = McpConfig {
        profile: McpProfile::Core,
        ..McpConfig::default()
    };
    let resps = run_mcp_session(
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            mcp_call(2, "hand_snapshot", &json!({ "hand_id": "h1" })),
            mcp_call(3, "hand_hibernate", &json!({ "hand_id": "h1" })),
            mcp_call(
                4,
                "swarm_run",
                &json!({ "tasks": [{ "id": "t1", "url": "https://example.com" }] }),
            ),
            mcp_call(5, "dag_run", &json!({ "nodes": [{ "id": "n1" }] })),
            mcp_call(6, "sahasra_script_run", &json!({ "script_name": "demo" })),
        ],
        core_cfg,
        &client,
    )
    .await;

    assert_eq!(resps.len(), 6);
    let tools = resps[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, CORE_TOOL_NAMES);

    assert_eq!(resps[1]["result"]["isError"], false);
    assert_eq!(resps[2]["result"]["isError"], false);

    for blocked in &resps[3..6] {
        assert_eq!(blocked["error"]["code"], -32_602);
        assert!(
            blocked["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--profile core")
        );
    }

    // A single read-only roster check pins the cold Hand. No non-core tool
    // may reach the daemon.
    let recorded = server.state.lock().await;
    assert_eq!(
        recorded
            .requests
            .iter()
            .map(|r| (r.method.as_str(), r.target.as_str()))
            .collect::<Vec<_>>(),
        [
            ("GET", "/v1/hands?refresh_usage=false"),
            ("POST", "/v1/hands/h1/snapshot"),
            ("POST", "/v1/hands/h1/hibernate"),
        ],
    );

    // Verify `sahasra mcp --profile core print-config` propagates `--profile core`
    let print_cfg_cli = Cli::try_parse_from([
        "sahasra",
        "mcp",
        "--profile",
        "core",
        "print-config",
        "--client",
        "claude-code",
    ])
    .unwrap();
    let cfg_res = sahasra_cli::execute(print_cfg_cli, OutputConfig::new(false, false, true))
        .await
        .unwrap();
    let cfg_val: Value = serde_json::from_str(&cfg_res.stdout).unwrap();
    assert_eq!(
        cfg_val["mcpServers"]["sahasra"]["args"],
        json!(["mcp", "--client-name", "claude-code", "--profile", "core"])
    );
}

#[test]
fn mcp_schema_byte_budgets_and_m8ven_annotations_compliance() {
    let full = all_tool_definitions();
    assert_eq!(full.len(), 25);
    assert_eq!(tool_definitions_for_profile(McpProfile::Full), full);

    let full_json = serde_json::to_string(&full).unwrap();
    assert!(
        full_json.len() < 14_500,
        "full (25-tool) MCP schema serialized size {} bytes must be < 14,500",
        full_json.len()
    );

    let core = tool_definitions_for_profile(McpProfile::Core);
    assert_eq!(core.len(), 11);
    let core_names: Vec<&str> = core.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(core_names, CORE_TOOL_NAMES);

    let core_json = serde_json::to_string(&core).unwrap();
    assert!(
        core_json.len() < 5_650,
        "core (11-tool) MCP schema serialized size {} bytes must be < 5,650",
        core_json.len()
    );

    for tool in &full {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !tool["description"].as_str().unwrap_or("").trim().is_empty(),
            "tool `{name}` must have a non-empty description"
        );
        assert_eq!(tool["inputSchema"]["type"], "object");
        let ann = tool["annotations"].as_object().unwrap();
        for key in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(
                ann.get(key).and_then(Value::as_bool).is_some(),
                "tool `{name}` missing explicit boolean annotation `{key}`"
            );
        }
    }

    assert_wave_l_mcp_schema_contracts(&full);
}

fn assert_wave_l_mcp_schema_contracts(full: &[Value]) {
    let find_tool = |name: &str| {
        full.iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing tool `{name}`"))
    };
    let snap_props = &find_tool("hand_snapshot")["inputSchema"]["properties"];
    assert_eq!(snap_props["include_nodes"]["type"], "boolean");
    assert_eq!(snap_props["include_nodes"]["default"], false);
    assert_eq!(snap_props["include_text"]["type"], "boolean");
    assert_eq!(snap_props["include_text"]["default"], false);
    assert_eq!(snap_props["selector"]["type"], "string");
    assert_eq!(snap_props["include_iframes"]["type"], "boolean");
    assert_eq!(snap_props["include_iframes"]["default"], false);

    let inspect_tool = find_tool("hand_inspect");
    assert_eq!(
        inspect_tool["annotations"],
        json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        })
    );
    let inspect_props = &inspect_tool["inputSchema"]["properties"];
    assert_eq!(
        inspect_props["kind"]["enum"],
        json!([
            "console",
            "network",
            "screenshot",
            "pdf",
            "dialog",
            "tabs",
            "downloads",
            "operation"
        ])
    );
    assert_eq!(inspect_props["landscape"]["type"], "boolean");
    assert_eq!(inspect_props["print_background"]["type"], "boolean");
    assert_eq!(inspect_props["scale"]["type"], "number");
    assert_eq!(inspect_props["page_ranges"]["type"], "string");
    assert_eq!(inspect_props["prefer_css_page_size"]["type"], "boolean");
    assert!(
        inspect_props.get("clear").is_none(),
        "MCP `hand_inspect` must stay strictly read-only and never expose `clear`"
    );

    let act_props = &find_tool("hand_act")["inputSchema"]["properties"];
    assert_eq!(
        act_props["state"]["enum"],
        json!(["attached", "detached", "visible", "hidden"])
    );
    let act_enum = act_props["action"]["enum"].as_array().unwrap();
    for verb in [
        "drag",
        "fill",
        "clear",
        "check",
        "uncheck",
        "focus",
        "double_click",
        "dialog",
        "hover",
        "select",
        "scroll",
        "upload",
        "wait_for_text",
        "wait_for_value",
        "wait_for_url",
        "wait_for_selector",
        "back",
        "forward",
        "reload",
        "download_enable",
        "download_cancel",
    ] {
        assert!(
            act_enum.iter().any(|v| v.as_str() == Some(verb)),
            "hand_act schema missing action verb `{verb}`"
        );
    }
    assert_eq!(act_props["files"]["type"], "array");
    assert_eq!(act_props["url"]["type"], "string");

    for name in ["hand_navigate", "hand_act", "hand_batch"] {
        let props = &find_tool(name)["inputSchema"]["properties"];
        assert_eq!(
            props["include_text"]["type"], "boolean",
            "`{name}` must declare boolean `include_text`"
        );
        assert_eq!(
            props["include_text"]["default"], false,
            "`{name}.include_text` must default to false"
        );
        assert_eq!(
            props["include_iframes"]["type"], "boolean",
            "`{name}` must declare boolean `include_iframes`"
        );
    }
}

async fn run_cli_with_sock(
    sock: &str,
    sub_args: &[&str],
    out_cfg: OutputConfig,
) -> sahasra_cli::CommandOutcome {
    let mut full_cmd = vec!["sahasra", "--socket", sock];
    full_cmd.extend_from_slice(sub_args);
    let cli = Cli::try_parse_from(full_cmd).unwrap();
    sahasra_cli::execute(cli, out_cfg).await.unwrap()
}

#[tokio::test]
async fn browser_history_cli_uses_native_navigation() {
    let server = MockUdsServer::start("clihistory");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "history", "default");

    for verb in ["back", "forward", "reload"] {
        let outcome = run_cli_with_sock(
            server.socket_path().to_str().unwrap(),
            &["hand", verb, "h1"],
            OutputConfig::new(true, false, false),
        )
        .await;
        assert_eq!(outcome.exit_code, EXIT_OK);
        let output: Value = serde_json::from_str(&outcome.stdout).unwrap();
        assert_eq!(output["data"]["hand_id"], "h1");
        assert_eq!(output["data"]["title"], "Example Domain");
    }

    let state = server.state.lock().await;
    assert_eq!(state.requests.len(), 3);
    for (request, verb) in state.requests.iter().zip(["back", "forward", "reload"]) {
        assert_eq!(request.target, "/v1/hands/h1/navigate");
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body, json!({ "action": verb, "url": null }));
    }
}

#[tokio::test]
async fn browser_history_mcp_routes_and_validates_before_mutation() {
    let server = MockUdsServer::start("mcphistory");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "history", "default");
    let client = server
        .client()
        .with_bearer_token(Some("fixture-token".to_owned()));
    let frames = [
        mcp_call(
            1,
            "hand_navigate",
            &json!({"hand_id":"h1","action":"back","return_snapshot":true}),
        ),
        mcp_call(
            2,
            "hand_act",
            &json!({"hand_id":"h1","action":"forward","return_diff":true,"expected_rev":1}),
        ),
        mcp_call(
            3,
            "hand_batch",
            &json!({"hand_id":"h1","steps":[{"kind":"reload"}]}),
        ),
        mcp_call(
            4,
            "hand_batch",
            &json!({"hand_id":"h1","steps":[{"action":"navigate","url":"http://127.0.0.1/a"},{"action":"back"}]}),
        ),
        mcp_call(
            5,
            "hand_act",
            &json!({"hand_id":"h1","action":"back","kind":"click"}),
        ),
        mcp_call(
            6,
            "hand_act",
            &json!({"hand_id":"h1","action":"reload","expression":"location.reload()"}),
        ),
        mcp_call(
            7,
            "hand_navigate",
            &json!({"hand_id":"h1","action":"forward","url":"http://127.0.0.1/"}),
        ),
    ];
    let replies = run_mcp_session(&frames, McpConfig::default(), &client).await;
    for (reply, is_error) in replies
        .iter()
        .zip([false, false, false, true, true, true, true])
    {
        assert_eq!(reply["result"]["isError"], is_error, "{reply}");
    }
    let read_only = McpConfig {
        read_only: true,
        ..McpConfig::default()
    };
    let blocked = run_mcp_session(&frames[..3], read_only, &client).await;
    assert!(
        blocked
            .iter()
            .all(|reply| reply["result"]["isError"] == true)
    );

    let denied_enclave = McpConfig {
        enclave_allow: vec!["other".to_owned()],
        ..McpConfig::default()
    };
    let blocked = run_mcp_session(&frames[..3], denied_enclave, &client).await;
    assert!(
        blocked
            .iter()
            .all(|reply| reply["result"]["isError"] == true)
    );

    let state = server.state.lock().await;
    let posts: Vec<_> = state
        .requests
        .iter()
        .filter(|request| request.method == "POST")
        .collect();
    assert_eq!(posts.len(), 5);
    for (request, action) in [posts[0], posts[2], posts[4]]
        .into_iter()
        .zip(["back", "forward", "reload"])
    {
        assert_eq!(request.target, "/v1/hands/h1/navigate");
        assert_eq!(request.headers["authorization"], "Bearer fixture-token");
        assert_eq!(request.headers["x-sahasra-caller"], "mcp_agent");
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body, json!({ "action": action, "url": null }));
    }
}

#[tokio::test]
async fn cli_scoped_snapshot_and_rich_act_subcommands_e2e() {
    let server = MockUdsServer::start("clirichact");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "rich-hand", "default");
    let sock = server.socket_path().display().to_string();
    let human = OutputConfig::new(false, false, true);

    let snap_out = run_cli_with_sock(
        &sock,
        &["snapshot", "h1", "--selector", "form.checkout"],
        human,
    )
    .await;
    assert_eq!(snap_out.exit_code, EXIT_OK);
    assert!(snap_out.stdout.contains("@h1:e1 button \"Submit\""));

    let rich_acts: &[&[&str]] = &[
        &["act", "h1", "hover", "@h1:e1"],
        &["act", "h1", "select", "@h1:e2", "EUR"],
        &["act", "h1", "scroll"],
        &[
            "act",
            "h1",
            "wait-text",
            "Success",
            "--absent",
            "--timeout-ms",
            "2500",
        ],
        &["act", "h1", "wait-url", "/done", "--timeout-ms", "3000"],
        &["act", "h1", "wait-selector", ".receipt"],
    ];
    for args in rich_acts {
        assert_eq!(
            run_cli_with_sock(&sock, args, human).await.exit_code,
            EXIT_OK
        );
    }

    let recorded = server.state.lock().await;
    let snap_req: SnapshotRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/snapshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert_eq!(snap_req.selector.as_deref(), Some("form.checkout"));

    let act_kinds: Vec<ActKind> = recorded
        .requests
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/hands/h1/act")
        .flat_map(|r| serde_json::from_str::<ActRequest>(&r.body).unwrap().actions)
        .collect();
    assert_eq!(
        act_kinds,
        vec![
            ActKind::Hover {
                handle: "@h1:e1".to_owned(),
            },
            ActKind::Select {
                handle: "@h1:e2".to_owned(),
                value: "EUR".to_owned(),
            },
            ActKind::Scroll {
                handle: None,
                delta_x: 0,
                delta_y: 400,
            },
            ActKind::WaitForText {
                text: "Success".to_owned(),
                absent: true,
                timeout_ms: 2_500,
            },
            ActKind::WaitForUrl {
                pattern: "/done".to_owned(),
                timeout_ms: 3_000,
            },
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Attached,
                selector: ".receipt".to_owned(),
                timeout_ms: 5_000,
            },
        ]
    );
}

#[tokio::test]
async fn cli_devtools_console_and_network_e2e() {
    let server = MockUdsServer::start("cliconnet");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "devtools-hand", "default");
    let sock = server.socket_path().display().to_string();
    let human = OutputConfig::new(false, false, true);

    let console_out = run_cli_with_sock(
        &sock,
        &[
            "hand", "console", "h1", "--level", "error", "--limit", "5", "--clear",
        ],
        human,
    )
    .await;
    assert_eq!(console_out.exit_code, EXIT_OK);
    assert!(
        console_out
            .stdout
            .contains("[ERROR] TypeError: failed to fetch")
    );
    assert!(console_out.stdout.contains("https://example.com/app.js:42"));

    let net_out = run_cli_with_sock(
        &sock,
        &[
            "hand",
            "network",
            "h1",
            "--status-min",
            "400",
            "--url-contains",
            "/api/",
            "--failed-only",
            "--limit",
            "10",
            "--clear",
        ],
        human,
    )
    .await;
    assert_eq!(net_out.exit_code, EXIT_OK);
    assert!(net_out.stdout.contains("502"));
    assert!(net_out.stdout.contains("https://example.com/api/checkout"));
    assert!(net_out.stdout.contains("[FAILED: Bad Gateway]"));

    let recorded = server.state.lock().await;
    assert!(recorded.requests.iter().any(|r| {
        r.method == "GET" && r.target == "/v1/hands/h1/console?level=error&limit=5&clear=true"
    }));
    assert!(recorded.requests.iter().any(|r| {
        r.method == "GET"
            && r.target
                == "/v1/hands/h1/network?status_min=400&url_contains=%2Fapi%2F&failed_only=true&limit=10&clear=true"
    }));
}

#[tokio::test]
async fn cli_devtools_screenshot_out_file_and_metadata_e2e() {
    let server = MockUdsServer::start("clishot");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "shot-hand", "default");
    let sock = server.socket_path().display().to_string();
    let human = OutputConfig::new(false, false, true);
    let json_cfg = OutputConfig::new(true, false, true);

    let out_file = server.dir_path().join("captures/shot.png");
    let out_file_str = out_file.display().to_string();
    let shot_out = run_cli_with_sock(
        &sock,
        &[
            "hand",
            "screenshot",
            "h1",
            "--out",
            &out_file_str,
            "--full-page",
            "--format",
            "png",
            "--selector",
            "#app",
        ],
        human,
    )
    .await;
    assert_eq!(shot_out.exit_code, EXIT_OK);
    let expected_png = b"\x89PNG\r\n\x1a\nMOCKPNG";
    assert_eq!(
        shot_out.stdout,
        format!(
            "Saved screenshot to {out_file_str} (1280x720, {} bytes)",
            expected_png.len()
        )
    );
    assert_eq!(std::fs::read(&out_file).unwrap(), expected_png);

    let shot_meta = run_cli_with_sock(&sock, &["screenshot", "h1"], human).await;
    assert!(shot_meta.stdout.contains("screenshot for hand h1"));
    assert!(shot_meta.stdout.contains("1280x720"));

    let shot_json = run_cli_with_sock(
        &sock,
        &[
            "--json",
            "hand",
            "screenshot",
            "h1",
            "--format",
            "jpeg",
            "--quality",
            "80",
        ],
        json_cfg,
    )
    .await;
    let shot_env: Value = serde_json::from_str(&shot_json.stdout).unwrap();
    assert_eq!(shot_env["ok"], true);
    assert_eq!(shot_env["data"]["format"], "jpeg");
    assert_eq!(shot_env["data"]["mime_type"], "image/jpeg");
}

#[tokio::test]
async fn mcp_dialog_inspection_is_read_only_and_resolution_uses_the_dialog_route() {
    let server = MockUdsServer::start("mcpdialog");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "dialog-hand", "default");
    let client = server.client();
    let frames = vec![
        mcp_call(1, "hand_inspect", &json!({"hand_id":"h1", "kind":"dialog"})),
        mcp_call(
            2,
            "hand_act",
            &json!({"hand_id":"h1", "action":"dialog", "value":"accept", "ref":"dlg1", "text":""}),
        ),
    ];
    let config = |read_only| McpConfig {
        enclave_allow: vec!["default".to_owned()],
        read_only,
        client_name: None,
        profile: McpProfile::Core,
    };

    let read_only = run_mcp_session(&frames, config(true), &client).await;
    assert_eq!(read_only[0]["result"]["isError"], false);
    assert_eq!(read_only[1]["result"]["isError"], true);
    let pending: Value = serde_json::from_str(
        read_only[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(pending["pending"]["id"], "dlg1");
    assert!(
        server
            .state
            .lock()
            .await
            .requests
            .iter()
            .all(|req| req.method == "GET")
    );

    let writable = run_mcp_session(&frames, config(false), &client).await;
    assert_eq!(writable[1]["result"]["isError"], false);
    let state = server.state.lock().await;
    let posted = state
        .requests
        .iter()
        .find(|req| req.method == "POST")
        .unwrap();
    assert_eq!(posted.target, "/v1/hands/h1/dialog");
    assert_eq!(
        serde_json::from_str::<Value>(&posted.body).unwrap(),
        json!({"action":"accept", "dialog_id":"dlg1", "text":""})
    );
}

#[tokio::test]
async fn mcp_hand_inspect_console_network_screenshot_multimodal_and_read_only() {
    let server = MockUdsServer::start("mcpinspect");
    {
        let mut st = server.state.lock().await;
        st.insert_seed_hand("h1", "inspect-hand", "default");
        st.insert_seed_hand("h2", "blocked-hand", "secret");
    }
    let client = server.client();

    let cfg = McpConfig {
        enclave_allow: vec!["default".to_owned()],
        read_only: true,
        client_name: Some("inspect-agent".to_owned()),
        profile: McpProfile::Core,
    };
    let resps = run_mcp_session(&build_hand_inspect_mcp_frames(), cfg, &client).await;
    assert_eq!(resps.len(), 5);

    assert_eq!(resps[0]["result"]["isError"], false);
    let console_val: Value =
        serde_json::from_str(resps[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(console_val["hand_id"], "h1");
    assert_eq!(console_val["entries"][0]["level"], "error");

    assert_eq!(resps[1]["result"]["isError"], false);
    let net_val: Value =
        serde_json::from_str(resps[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(net_val["hand_id"], "h1");
    assert_eq!(net_val["entries"][0]["status"], 502);

    assert_eq!(resps[2]["result"]["isError"], false);
    let content = resps[2]["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/jpeg");
    let expected_jpeg = b"\xFF\xD8\xFF\xE0MOCKJPEG";
    assert_eq!(
        content[0]["data"],
        base64::engine::general_purpose::STANDARD.encode(expected_jpeg)
    );
    let meta: Value = serde_json::from_str(content[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        meta,
        json!({
            "hand_id": "h1",
            "format": "jpeg",
            "width": 1280,
            "height": 720,
            "byte_len": expected_jpeg.len()
        })
    );

    assert_eq!(resps[3]["result"]["isError"], true);
    let clear_err: Value =
        serde_json::from_str(resps[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(clear_err["code"], "INVALID_PARAMS");

    assert_eq!(resps[4]["result"]["isError"], true);
    let enclave_err: Value =
        serde_json::from_str(resps[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(enclave_err["code"], "POLICY_FORBIDDEN");

    let recorded = server.state.lock().await;
    assert!(
        recorded.requests.iter().any(|r| {
            r.method == "GET" && r.target == "/v1/hands/h1/console?level=error&limit=5"
        })
    );
    assert!(recorded.requests.iter().any(|r| {
        r.method == "GET"
            && r.target
                == "/v1/hands/h1/network?status_min=400&url_contains=%2Fapi%2F&failed_only=true&limit=10"
    }));
    let shot_req: ScreenshotRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/screenshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert!(shot_req.full_page);
    assert_eq!(shot_req.format, "jpeg");
    assert_eq!(shot_req.quality, Some(85));
    assert_eq!(shot_req.selector.as_deref(), Some("#hero"));
}

fn build_hand_inspect_mcp_frames() -> Vec<Value> {
    vec![
        mcp_call(
            1,
            "hand_inspect",
            &json!({ "hand_id": "h1", "kind": "console", "level": "error", "limit": 5 }),
        ),
        mcp_call(
            2,
            "hand_inspect",
            &json!({
                "hand_id": "h1",
                "kind": "network",
                "status_min": 400,
                "url_contains": "/api/",
                "failed_only": true,
                "limit": 10
            }),
        ),
        mcp_call(
            3,
            "hand_inspect",
            &json!({
                "hand_id": "h1",
                "kind": "screenshot",
                "full_page": true,
                "format": "jpeg",
                "quality": 85,
                "selector": "#hero"
            }),
        ),
        mcp_call(
            4,
            "hand_inspect",
            &json!({ "hand_id": "h1", "kind": "console", "clear": true }),
        ),
        mcp_call(
            5,
            "hand_inspect",
            &json!({ "hand_id": "h2", "kind": "console" }),
        ),
    ]
}

#[tokio::test]
async fn mcp_selector_wait_rejects_invalid_states_before_dispatch() {
    let server = MockUdsServer::start("mcpselstate");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "wait-state", "default");
    let bad = [json!(null), json!(false), json!(""), json!("gone")];
    let frames: Vec<_> = bad.iter().map(|state| mcp_call(1, "hand_act", &json!({
        "hand_id": "h1", "action": "wait_for_selector", "selector": ".ready", "state": state
    }))).collect();
    let resps = run_mcp_session(&frames, McpConfig::default(), &server.client()).await;
    assert_eq!(resps.len(), bad.len());
    for resp in &resps {
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("state")
        );
    }
    assert!(
        !server
            .state
            .lock()
            .await
            .requests
            .iter()
            .any(|req| req.target.ends_with("/act"))
    );
}

fn build_rich_act_mcp_frames() -> Vec<Value> {
    vec![
        mcp_call(
            1,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "selector": "#main" }),
        ),
        mcp_call(
            2,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "hover", "ref": "@h1:e1" }),
        ),
        mcp_call(
            3,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "select", "ref": "@h1:e2", "value": "USD" }),
        ),
        mcp_call(
            4,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "scroll", "delta_x": 10, "delta_y": 500 }),
        ),
        mcp_call(
            5,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "wait_for_text", "text": "Loaded", "absent": false, "timeout_ms": 4000 }),
        ),
        mcp_call(
            6,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "wait_for_url", "pattern": "/dashboard", "timeout_ms": 6000 }),
        ),
        mcp_call(
            7,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "wait_for_selector", "selector": ".ready" }),
        ),
        mcp_call(
            8,
            "hand_batch",
            &json!({
                "hand_id": "h1",
                "steps": [
                    { "action": "hover", "handle": "@h1:e3" },
                    { "action": "select", "handle": "@h1:e4", "text": "Premium" },
                    { "action": "scroll", "ref": "@h1:e5", "dx": -20, "dy": 300 },
                    { "action": "wait_text", "text": "Spinner", "absent": true },
                    { "action": "wait_url", "url": "/checkout" },
                    { "action": "wait_selector", "selector": "#pay-btn", "state": "visible", "timeout_ms": 2000 }
                ]
            }),
        ),
    ]
}

#[tokio::test]
async fn mcp_form_actions_use_native_wire_kinds() {
    let server = MockUdsServer::start("mcpform");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "form-hand", "default");
    let client = server.client();
    let steps = json!([
        { "action": "fill", "ref": "@h1:e1", "value": "" },
        { "kind": "clear", "handle": "@h1:e1" },
        { "action": "check", "handle": "@h1:e2" },
        { "kind": "uncheck", "handle": "@h1:e2" },
        { "action": "focus", "ref": "@h1:e1" },
        { "action": "double_click", "ref": "@h1:e3" },
        { "action": "type", "ref": "@h1:e1", "text": "legacy", "submit": true }
    ]);
    let frames = [
        mcp_call(
            1,
            "hand_act",
            &json!({
                "hand_id": "h1", "action": "fill", "ref": "@h1:e1", "text": "replace"
            }),
        ),
        mcp_call(2, "hand_batch", &json!({ "hand_id": "h1", "steps": steps })),
        mcp_call(
            3,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "check", "ref": " " }),
        ),
        mcp_call(
            4,
            "hand_batch",
            &json!({ "hand_id": "h1", "steps": [
            { "kind": "double_click", "handle": "" }
        ] }),
        ),
        mcp_call(
            5,
            "hand_act",
            &json!({
                "hand_id": "h1", "action": "fill", "ref": "@h1:e1", "text": "replace", "submit": true
            }),
        ),
    ];
    let responses = run_mcp_session(&frames, McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 5);
    for (i, response) in responses.iter().enumerate() {
        assert_eq!(response["result"]["isError"], i >= 2, "{response}");
    }
    let recorded = server.state.lock().await;
    let bodies: Vec<Value> = recorded
        .requests
        .iter()
        .filter(|req| {
            matches!(
                req.target.as_str(),
                "/v1/hands/h1/act" | "/v1/hands/h1/batch"
            )
        })
        .map(|req| serde_json::from_str(&req.body).unwrap())
        .collect();
    assert_eq!(
        bodies,
        [
            json!({ "actions": [{ "kind": "fill", "handle": "@h1:e1", "text": "replace" }] }),
            json!({ "actions": [
            { "kind": "fill", "handle": "@h1:e1", "text": "" },
            { "kind": "clear", "handle": "@h1:e1" },
            { "kind": "check", "handle": "@h1:e2" },
            { "kind": "uncheck", "handle": "@h1:e2" },
            { "kind": "focus", "handle": "@h1:e1" },
            { "kind": "double_click", "handle": "@h1:e3" },
            { "kind": "type", "handle": "@h1:e1", "text": "legacy", "submit": true }
        ] }),
        ]
    );
}

#[tokio::test]
async fn mcp_hand_act_and_batch_parse_all_six_new_actions_and_scoped_snapshot() {
    let server = MockUdsServer::start("mcprichact");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "rich-hand", "default");
    let client = server.client();

    let resps = run_mcp_session(&build_rich_act_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(resps.len(), 8);
    for resp in &resps {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected MCP tool error: {resp}"
        );
    }

    let recorded = server.state.lock().await;
    let snap_req: SnapshotRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/snapshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert_eq!(snap_req.selector.as_deref(), Some("#main"));

    let act_actions: Vec<ActKind> = recorded
        .requests
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/hands/h1/act")
        .flat_map(|r| serde_json::from_str::<ActRequest>(&r.body).unwrap().actions)
        .collect();
    assert_eq!(
        act_actions,
        vec![
            ActKind::Hover {
                handle: "@h1:e1".to_owned(),
            },
            ActKind::Select {
                handle: "@h1:e2".to_owned(),
                value: "USD".to_owned(),
            },
            ActKind::Scroll {
                handle: None,
                delta_x: 10,
                delta_y: 500,
            },
            ActKind::WaitForText {
                text: "Loaded".to_owned(),
                absent: false,
                timeout_ms: 4_000,
            },
            ActKind::WaitForUrl {
                pattern: "/dashboard".to_owned(),
                timeout_ms: 6_000,
            },
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Attached,
                selector: ".ready".to_owned(),
                timeout_ms: 5_000,
            },
        ]
    );

    let batch_actions: Vec<ActKind> = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/batch")
        .map(|r| serde_json::from_str::<ActRequest>(&r.body).unwrap().actions)
        .unwrap();
    assert_eq!(
        batch_actions,
        vec![
            ActKind::Hover {
                handle: "@h1:e3".to_owned(),
            },
            ActKind::Select {
                handle: "@h1:e4".to_owned(),
                value: "Premium".to_owned(),
            },
            ActKind::Scroll {
                handle: Some("@h1:e5".to_owned()),
                delta_x: -20,
                delta_y: 300,
            },
            ActKind::WaitForText {
                text: "Spinner".to_owned(),
                absent: true,
                timeout_ms: 5_000,
            },
            ActKind::WaitForUrl {
                pattern: "/checkout".to_owned(),
                timeout_ms: 5_000,
            },
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Visible,
                selector: "#pay-btn".to_owned(),
                timeout_ms: 2_000,
            },
        ]
    );
}

#[tokio::test]
async fn cli_wave_m_iframe_snapshot_and_upload_e2e() {
    let server = MockUdsServer::start("cliwavemup");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "wavem-hand", "default");
    let sock = server.socket_path().display().to_string();
    let human = OutputConfig::new(false, false, true);

    let snap_out = run_cli_with_sock(
        &sock,
        &["snapshot", "h1", "--include-iframes", "--selector", "#root"],
        human,
    )
    .await;
    assert_eq!(snap_out.exit_code, EXIT_OK);

    let upload_out = run_cli_with_sock(
        &sock,
        &[
            "act",
            "h1",
            "upload",
            "@h1:e7",
            "/tmp/invoice.pdf",
            "/tmp/receipt.png",
        ],
        human,
    )
    .await;
    assert_eq!(upload_out.exit_code, EXIT_OK);

    let recorded = server.state.lock().await;
    let snap_req: SnapshotRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/snapshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert!(snap_req.include_iframes);
    assert_eq!(snap_req.selector.as_deref(), Some("#root"));

    let act_req: ActRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/act")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert_eq!(
        act_req.actions,
        vec![ActKind::Upload {
            handle: "@h1:e7".to_owned(),
            files: vec!["/tmp/invoice.pdf".to_owned(), "/tmp/receipt.png".to_owned()],
        }]
    );
}

#[tokio::test]
async fn cli_wave_m_pdf_out_file_and_metadata_e2e() {
    let server = MockUdsServer::start("cliwavempdf");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "wavem-pdf", "default");
    let sock = server.socket_path().display().to_string();
    let human = OutputConfig::new(false, false, true);
    let json_cfg = OutputConfig::new(true, false, true);

    let out_file = server.dir_path().join("exports/report.pdf");
    let out_file_str = out_file.display().to_string();
    let pdf_out = run_cli_with_sock(
        &sock,
        &[
            "hand",
            "pdf",
            "h1",
            "--out",
            &out_file_str,
            "--landscape",
            "--no-background",
            "--scale",
            "1.25",
            "--page-ranges",
            "1-2",
            "--prefer-css-page-size",
        ],
        human,
    )
    .await;
    assert_eq!(pdf_out.exit_code, EXIT_OK);
    let expected_pdf = b"%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n";
    assert_eq!(
        pdf_out.stdout,
        format!("Saved PDF to {out_file_str} ({} bytes)", expected_pdf.len())
    );
    assert_eq!(std::fs::read(&out_file).unwrap(), expected_pdf);

    let pdf_meta = run_cli_with_sock(&sock, &["pdf", "h1"], human).await;
    assert_eq!(pdf_meta.exit_code, EXIT_OK);
    assert!(pdf_meta.stdout.contains("pdf for hand h1"));
    assert!(pdf_meta.stdout.contains("application/pdf"));

    let pdf_json = run_cli_with_sock(&sock, &["--json", "hand", "pdf", "h1"], json_cfg).await;
    let pdf_env: Value = serde_json::from_str(&pdf_json.stdout).unwrap();
    assert_eq!(pdf_env["ok"], true);
    assert_eq!(pdf_env["data"]["hand_id"], "h1");
    assert_eq!(pdf_env["data"]["mime_type"], "application/pdf");
    assert_eq!(pdf_env["data"]["byte_len"], expected_pdf.len());

    let recorded = server.state.lock().await;
    let pdf_req: PdfExportRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/pdf")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert!(pdf_req.landscape);
    assert!(!pdf_req.print_background);
    assert_eq!(pdf_req.scale, Some(1.25));
    assert_eq!(pdf_req.page_ranges.as_deref(), Some("1-2"));
    assert!(pdf_req.prefer_css_page_size);
}

#[tokio::test]
async fn mcp_wave_m_inspect_pdf_read_only_and_enclave_policy() {
    let server = MockUdsServer::start("mcppdf");
    {
        let mut st = server.state.lock().await;
        st.insert_seed_hand("h1", "pdf-hand", "default");
        st.insert_seed_hand("h2", "blocked-hand", "secret");
    }
    let client = server.client();
    let cfg = McpConfig {
        enclave_allow: vec!["default".to_owned()],
        read_only: true,
        client_name: Some("pdf-agent".to_owned()),
        profile: McpProfile::Core,
    };

    let frames = vec![
        mcp_call(
            1,
            "hand_inspect",
            &json!({
                "hand_id": "h1",
                "kind": "pdf",
                "landscape": true,
                "print_background": false,
                "scale": 0.75,
                "page_ranges": "1-2",
                "prefer_css_page_size": true
            }),
        ),
        mcp_call(
            2,
            "hand_inspect",
            &json!({ "hand_id": "h1", "kind": "pdf", "scale": 3.0 }),
        ),
        mcp_call(
            3,
            "hand_inspect",
            &json!({ "hand_id": "h1", "kind": "pdf", "clear": true }),
        ),
        mcp_call(
            4,
            "hand_inspect",
            &json!({ "hand_id": "h2", "kind": "pdf" }),
        ),
    ];

    let resps = run_mcp_session(&frames, cfg, &client).await;
    assert_eq!(resps.len(), 4);

    assert_eq!(resps[0]["result"]["isError"], false);
    let pdf_val: Value =
        serde_json::from_str(resps[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let expected_pdf = b"%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n";
    assert_eq!(
        pdf_val,
        json!({
            "hand_id": "h1",
            "mime_type": "application/pdf",
            "byte_len": expected_pdf.len(),
            "data_b64": base64::engine::general_purpose::STANDARD.encode(expected_pdf)
        })
    );

    assert_eq!(resps[1]["result"]["isError"], true);
    let scale_err: Value =
        serde_json::from_str(resps[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(scale_err["code"], "INVALID_PARAMS");

    assert_eq!(resps[2]["result"]["isError"], true);
    let clear_err: Value =
        serde_json::from_str(resps[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(clear_err["code"], "INVALID_PARAMS");

    assert_eq!(resps[3]["result"]["isError"], true);
    let enclave_err: Value =
        serde_json::from_str(resps[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(enclave_err["code"], "POLICY_FORBIDDEN");

    let recorded = server.state.lock().await;
    let pdf_req: PdfExportRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/pdf")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert!(pdf_req.landscape);
    assert!(!pdf_req.print_background);
    assert_eq!(pdf_req.scale, Some(0.75));
    assert_eq!(pdf_req.page_ranges.as_deref(), Some("1-2"));
    assert!(pdf_req.prefer_css_page_size);
}

fn build_wave_m_upload_mcp_frames() -> Vec<Value> {
    vec![
        mcp_call(
            1,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "include_iframes": true, "include_text": true }),
        ),
        mcp_call(
            2,
            "hand_act",
            &json!({
                "hand_id": "h1",
                "action": "upload",
                "ref": "@h1:e4",
                "files": ["/tmp/doc.pdf", "/tmp/img.png"]
            }),
        ),
        mcp_call(
            3,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "upload", "handle": "@h1:e5", "file": "/tmp/one.txt" }),
        ),
        mcp_call(
            4,
            "hand_batch",
            &json!({
                "hand_id": "h1",
                "steps": [
                    { "action": "upload", "ref": "@h1:e6", "path": "/tmp/by-path.csv" },
                    { "action": "upload", "ref": "@h1:e7", "files": "/tmp/single-str.pdf" },
                    { "kind": "upload", "handle": "@h1:e8", "files": ["/tmp/wire.pdf"] }
                ]
            }),
        ),
        mcp_call(
            5,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "upload", "ref": "@h1:e9", "files": [] }),
        ),
    ]
}

#[tokio::test]
async fn mcp_wave_m_upload_action_and_include_iframes_forwarding() {
    let server = MockUdsServer::start("mcpupload");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "upload-hand", "default");
    let client = server.client();

    let resps = run_mcp_session(
        &build_wave_m_upload_mcp_frames(),
        McpConfig::default(),
        &client,
    )
    .await;
    assert_eq!(resps.len(), 5);
    for resp in &resps[..4] {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected MCP error: {resp}"
        );
    }
    assert_eq!(resps[4]["result"]["isError"], true);
    let empty_err: Value =
        serde_json::from_str(resps[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(empty_err["code"], "INVALID_PARAMS");

    let recorded = server.state.lock().await;
    let snap_req: SnapshotRequest = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/snapshot")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    assert!(snap_req.include_iframes);
    assert!(snap_req.include_text);

    let act_actions: Vec<ActKind> = recorded
        .requests
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/hands/h1/act")
        .flat_map(|r| serde_json::from_str::<ActRequest>(&r.body).unwrap().actions)
        .collect();
    assert_eq!(
        act_actions,
        vec![
            ActKind::Upload {
                handle: "@h1:e4".to_owned(),
                files: vec!["/tmp/doc.pdf".to_owned(), "/tmp/img.png".to_owned()],
            },
            ActKind::Upload {
                handle: "@h1:e5".to_owned(),
                files: vec!["/tmp/one.txt".to_owned()],
            },
        ]
    );

    let batch_actions: Vec<ActKind> = recorded
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/batch")
        .map(|r| serde_json::from_str::<ActRequest>(&r.body).unwrap().actions)
        .unwrap();
    assert_eq!(
        batch_actions,
        vec![
            ActKind::Upload {
                handle: "@h1:e6".to_owned(),
                files: vec!["/tmp/by-path.csv".to_owned()],
            },
            ActKind::Upload {
                handle: "@h1:e7".to_owned(),
                files: vec!["/tmp/single-str.pdf".to_owned()],
            },
            ActKind::Upload {
                handle: "@h1:e8".to_owned(),
                files: vec!["/tmp/wire.pdf".to_owned()],
            },
        ]
    );
}
