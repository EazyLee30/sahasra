//! Regression & hardening tests for GitHub Issue #43 across `sahasra-cli` and `sahasra mcp`.
//!
//! Covers all 8 findings:
//! 1. Cross-enclave `--enclave-allow` enforcement on `sahasra_schedule_watch`, `sahasra_api_invoke`,
//!    `dag_approve`, and `swarm_status` (including fail-closed when enclave scope is absent/empty).
//! 2. `sahasra mcp --read-only` filtering `tools/list` (7 tools in `full`, 3 tools in `core`).
//! 3. `--enclave-allow` whitespace trimming and fail-closed semantics for `""` / `" , "`.
//! 4. MCP JSON-RPC 2.0 protocol compliance (`-32700` vs `-32600` preserving `id`, `"id": null` vs
//!    omitted `id`, non-object `params.arguments` `-32602`, strict optional arg types, empty `ref`).
//! 5. `sahasra act <hand> upload <relative-path>` resolving relative paths against the CLI's CWD.
//! 6. Consistent `validate_hand_path_segment` across all `/v1/hands/{id}*` `DaemonClient` methods.
//! 7. `sahasra --json` formatting `clap` parse errors as structured JSON envelopes on stdout.
//! 8. MCP `tools/list` `inputSchema` parity (`url`, `include_iframes`, `prefer_css_page_size`)
//!    within compact byte budgets.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{
    ApiResponseResult, CreateScheduleRequestDto, DaemonClient, DagApproveRequest, DagNodeSummary,
    DagRunSummary, InvokeApiHandRequest, MigrateHandRequest, ResumeRequest, ScheduleTaskSummaryDto,
};
use sahasra_cli::error::{EXIT_OK, EXIT_USAGE_OR_CONFIG};
use sahasra_cli::mcp::{
    McpConfig, McpProfile, all_tool_definitions, normalize_enclave_allow, serve_io,
    tool_definitions_for_config, tool_definitions_for_profile,
};
use sahasra_cli::output::OutputConfig;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, BrowserEngine, EngineMode, HandId, HandKind,
    HandState, HandSummary, InteractionMode, SahasraError, SnapshotRequest, SwarmRunStatus,
    SwarmTaskResult, SwarmTaskState, TakeoverRequest,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, oneshot};

static HARDENING_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempSocketDir {
    dir: PathBuf,
    socket: PathBuf,
}

impl TempSocketDir {
    fn new(tag: &str) -> Self {
        let seq = HARDENING_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = PathBuf::from(format!("/tmp/sh43-{pid}-{seq}-{tag}"));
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
struct RecordedReq {
    method: String,
    target: String,
    body: String,
}

#[derive(Debug, Default)]
struct MockHardeningState {
    hands: HashMap<String, HandSummary>,
    dags: HashMap<String, Value>,
    swarms: HashMap<String, Value>,
    requests: Vec<RecordedReq>,
}

impl MockHardeningState {
    fn insert_hand(&mut self, id: &str, name: &str, enclave: &str) {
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
                rss_mb: 120,
                pid: Some(40_001),
                snapshot_rev: 1,
                created_at: now,
                updated_at: now,
            },
        );
    }

    fn insert_dag(&mut self, run_id: &str, enclaves: Option<Vec<&str>>) {
        let mut obj = json!({
            "run_id": run_id,
            "workflow_name": format!("wf-{run_id}"),
            "state": { "state": "paused_for_approval", "pending_gates": ["gate-1"] },
            "pending_gates": ["gate-1"],
            "completed_nodes": 0,
            "total_nodes": 1,
            "nodes": [
                { "id": "gate-1", "status": "waiting_approval", "kind": "approval_gate" }
            ]
        });
        if let Some(list) = enclaves {
            obj["enclaves"] = json!(list);
        }
        self.dags.insert(run_id.to_owned(), obj);
    }

    fn insert_swarm(&mut self, swarm_id: &str, enclaves: Option<Vec<&str>>) {
        let status = SwarmRunStatus {
            swarm_id: swarm_id.to_owned(),
            total: 1,
            completed: 1,
            failed: 0,
            running: 0,
            results: vec![SwarmTaskResult {
                task_id: "t1".to_owned(),
                hand_id: Some(HandId::new("h_sw_1")),
                state: SwarmTaskState::Succeeded,
                url: Some("https://secret.internal/report".to_owned()),
                elapsed_ms: 45,
                snapshot_rev: Some(1),
                output: Some("SENSITIVE_SWARM_OUTPUT".to_owned()),
                error: None,
            }],
        };
        let mut val = serde_json::to_value(status).unwrap();
        if let Some(list) = enclaves {
            val["enclaves"] = json!(list);
        }
        self.swarms.insert(swarm_id.to_owned(), val);
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<MockHardeningState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(MockHardeningState::default()));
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
                            let _ = handle_conn(stream, st).await;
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

    fn client(&self) -> DaemonClient {
        DaemonClient::new(&self.socket)
    }

    fn socket_path(&self) -> &Path {
        &self.socket
    }

    fn dir_path(&self) -> &Path {
        self.temp.dir_path()
    }
}

impl Drop for MockUdsServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_conn(
    mut stream: UnixStream,
    state: Arc<Mutex<MockHardeningState>>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0_u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut content_length = 0_usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse::<usize>().unwrap_or(0);
        }
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body =
        String::from_utf8_lossy(&buf[body_start..(body_start + content_length).min(buf.len())])
            .into_owned();

    let (status, json_body) = {
        let mut st = state.lock().await;
        st.requests.push(RecordedReq {
            method: method.clone(),
            target: target.clone(),
            body: body.clone(),
        });
        dispatch_mock_http(&mut st, &method, &target, &body)
    };

    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
        json_body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

fn ok_json<T: serde::Serialize>(status: u16, data: &T) -> (u16, String) {
    (
        status,
        serde_json::to_string(&ApiEnvelope::ok(data)).unwrap(),
    )
}

fn err_json(err: &SahasraError) -> (u16, String) {
    (
        err.code().http_status(),
        serde_json::to_string(&ApiEnvelope::<()>::err(err)).unwrap(),
    )
}

fn handle_mock_api_invoke(body: &str) -> (u16, String) {
    let req: InvokeApiHandRequest = serde_json::from_str(body).unwrap();
    let result = ApiResponseResult {
        hand_id: req.hand_id.unwrap_or_else(|| "api_1".to_owned()),
        enclave: req.enclave.unwrap_or_else(|| "default".to_owned()),
        method: req.request.method,
        url: req.request.url,
        status_code: 200,
        headers: std::collections::BTreeMap::new(),
        body_text: "{\"ok\":true}".to_owned(),
        body_json: Some(json!({ "ok": true })),
        truncated: false,
        latency_ms: 12,
    };
    ok_json(200, &result)
}

fn handle_mock_schedule(body: &str) -> (u16, String) {
    let req: CreateScheduleRequestDto = serde_json::from_str(body).unwrap();
    let summary = ScheduleTaskSummaryDto {
        schedule_id: "sch-1".to_owned(),
        name: req.name,
        enclave: req.enclave.unwrap_or_else(|| "default".to_owned()),
        url: req.url,
        state: "armed".to_owned(),
        hand_id: req.existing_hand_id,
        takeover_token: None,
        attempts: 0,
        countdown_secs: None,
        last_title: None,
        last_message: None,
        error: None,
        notify_desktop: req.notify_desktop,
        execution_profile: Some("standard_browser".to_owned()),
        clock_offset_ms: None,
        probe_rtt_ms: None,
        trigger_dispatch_latency_ms: None,
        trigger_dispatch_latency_us: None,
        checkout_url: None,
        order_id: None,
        persisted: Some(true),
    };
    ok_json(201, &summary)
}

fn handle_mock_dag_approve(state: &MockHardeningState, run_id: &str, body: &str) -> (u16, String) {
    let req: DagApproveRequest = serde_json::from_str(body).unwrap();
    let Some(dag_val) = state.dags.get(run_id) else {
        return err_json(&SahasraError::HandNotFound(run_id.to_owned()));
    };
    let enclaves: Vec<String> = dag_val
        .get("enclaves")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let summary = DagRunSummary {
        run_id: run_id.to_owned(),
        workflow_name: format!("wf-{run_id}"),
        state: json!(if req.approved {
            "completed"
        } else {
            "rejected"
        }),
        enclaves,
        pending_gates: Vec::new(),
        completed_nodes: usize::from(req.approved),
        total_nodes: 1,
        nodes: vec![DagNodeSummary {
            id: req.node_id,
            status: if req.approved {
                "approved".to_owned()
            } else {
                "rejected".to_owned()
            },
            kind: Some("approval_gate".to_owned()),
            error: None,
        }],
    };
    ok_json(200, &summary)
}

fn dispatch_mock_http(
    state: &mut MockHardeningState,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    match (method, path) {
        ("GET", "/v1/hands") => {
            let mut list: Vec<HandSummary> = state.hands.values().cloned().collect();
            list.sort_by(|a, b| a.hand_id.as_str().cmp(b.hand_id.as_str()));
            ok_json(200, &list)
        }
        ("POST", "/v1/hands/api/invoke") => handle_mock_api_invoke(body),
        ("POST", "/v1/schedules") => handle_mock_schedule(body),
        ("GET", p) if p.starts_with("/v1/hands/") && !p["/v1/hands/".len()..].contains('/') => {
            let hand_id = &p["/v1/hands/".len()..];
            state.hands.get(hand_id).map_or_else(
                || err_json(&SahasraError::HandNotFound(hand_id.to_owned())),
                |hand| ok_json(200, hand),
            )
        }
        ("POST", p) if p.starts_with("/v1/hands/") && p.ends_with("/act") => {
            let hand_id = &p["/v1/hands/".len()..p.len() - "/act".len()];
            let req: ActRequest = serde_json::from_str(body).unwrap();
            let Some(hand) = state.hands.get_mut(hand_id) else {
                return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
            };
            hand.snapshot_rev += 1;
            let resp = ActResponse {
                hand_id: hand.hand_id.clone(),
                applied: req.actions.len(),
                url: hand.url.clone().unwrap_or_default(),
                snapshot_rev: hand.snapshot_rev,
                eval_results: Vec::new(),
            };
            ok_json(200, &resp)
        }
        ("GET", p)
            if p.starts_with("/v1/dags/runs/") && !p["/v1/dags/runs/".len()..].contains('/') =>
        {
            let run_id = &p["/v1/dags/runs/".len()..];
            state.dags.get(run_id).map_or_else(
                || err_json(&SahasraError::HandNotFound(run_id.to_owned())),
                |dag| ok_json(200, dag),
            )
        }
        ("POST", p) if p.starts_with("/v1/dags/runs/") && p.ends_with("/approve") => {
            let run_id = &p["/v1/dags/runs/".len()..p.len() - "/approve".len()];
            handle_mock_dag_approve(state, run_id, body)
        }
        ("GET", p) if p.starts_with("/v1/swarms/") => {
            let swarm_id = &p["/v1/swarms/".len()..];
            state.swarms.get(swarm_id).map_or_else(
                || err_json(&SahasraError::HandNotFound(swarm_id.to_owned())),
                |swarm| ok_json(200, swarm),
            )
        }
        _ => err_json(&SahasraError::HandNotFound(format!(
            "unhandled route {method} {target}"
        ))),
    }
}

async fn run_mcp_raw_lines(
    raw_lines: &[&str],
    config: McpConfig,
    client: &DaemonClient,
) -> Vec<Value> {
    let mut input = String::new();
    for line in raw_lines {
        input.push_str(line);
        input.push('\n');
    }
    let mut out = Vec::new();
    serve_io(BufReader::new(input.as_bytes()), &mut out, config, client)
        .await
        .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect()
}

async fn run_mcp_frames(frames: &[Value], config: McpConfig, client: &DaemonClient) -> Vec<Value> {
    let encoded: Vec<String> = frames
        .iter()
        .map(|f| serde_json::to_string(f).unwrap())
        .collect();
    let refs: Vec<&str> = encoded.iter().map(String::as_str).collect();
    run_mcp_raw_lines(&refs, config, client).await
}

fn mcp_call(id: i64, name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments
        }
    })
}

fn parse_tool_error_code(resp: &Value) -> String {
    assert_eq!(resp["result"]["isError"], true, "expected error: {resp}");
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    payload["code"].as_str().unwrap().to_owned()
}

// =========================================================================
// Item 1: Cross-enclave --enclave-allow bypass hardening
// =========================================================================

#[tokio::test]
async fn issue_43_item1_schedule_watch_and_api_invoke_enforce_hand_id_enclave() {
    let server = MockUdsServer::start("item1hand");
    {
        let mut st = server.state.lock().await;
        st.insert_hand("h_work", "work-hand", "work");
        st.insert_hand("h_secret", "restricted-hand", "restricted");
    }
    let client = server.client();
    let cfg = McpConfig {
        enclave_allow: vec!["work".to_owned()],
        ..McpConfig::default()
    };

    let blocked = run_mcp_frames(
        &[
            mcp_call(
                1,
                "sahasra_schedule_watch",
                &json!({
                    "enclave": "work",
                    "hand_id": "h_secret",
                    "url": "http://127.0.0.1:9999/hijacked"
                }),
            ),
            mcp_call(
                2,
                "sahasra_api_invoke",
                &json!({
                    "enclave": "work",
                    "hand_id": "h_secret",
                    "url": "http://127.0.0.1:9999/exfil"
                }),
            ),
        ],
        cfg.clone(),
        &client,
    )
    .await;

    assert_eq!(blocked.len(), 2);
    assert_eq!(parse_tool_error_code(&blocked[0]), "POLICY_FORBIDDEN");
    assert_eq!(parse_tool_error_code(&blocked[1]), "POLICY_FORBIDDEN");

    {
        let reqs = &server.state.lock().await.requests;
        assert!(
            !reqs.iter().any(|r| r.method == "POST"),
            "cross-enclave hand_id must never reach POST /v1/schedules or /v1/hands/api/invoke: {reqs:?}"
        );
    }

    // Positive control: allowed enclave hand succeeds on both tools.
    let allowed = run_mcp_frames(
        &[
            mcp_call(
                3,
                "sahasra_schedule_watch",
                &json!({
                    "enclave": "work",
                    "hand_id": "h_work",
                    "url": "https://shop.example/item"
                }),
            ),
            mcp_call(
                4,
                "sahasra_api_invoke",
                &json!({
                    "enclave": "work",
                    "hand_id": "h_work",
                    "url": "https://api.example/me"
                }),
            ),
        ],
        cfg,
        &client,
    )
    .await;
    assert_eq!(allowed[0]["result"]["isError"], false, "{:?}", allowed[0]);
    assert_eq!(allowed[1]["result"]["isError"], false, "{:?}", allowed[1]);
}

#[tokio::test]
async fn issue_43_item1_dag_approve_and_swarm_status_fail_closed_under_enclave_allow() {
    let server = MockUdsServer::start("item1dagsw");
    {
        let mut st = server.state.lock().await;
        st.insert_dag("dag-work", Some(vec!["work"]));
        st.insert_dag("dag-restricted", Some(vec!["restricted"]));
        st.insert_dag("dag-mixed", Some(vec!["work", "restricted"]));
        st.insert_dag("dag-empty", Some(vec![]));
        st.insert_dag("dag-legacy", None);

        st.insert_swarm("sw-work", Some(vec!["work"]));
        st.insert_swarm("sw-restricted", Some(vec!["restricted"]));
        st.insert_swarm("sw-mixed", Some(vec!["work", "restricted"]));
        st.insert_swarm("sw-empty", Some(vec![]));
        st.insert_swarm("sw-legacy", None);
    }
    let client = server.client();
    let cfg = McpConfig {
        enclave_allow: vec!["work".to_owned()],
        ..McpConfig::default()
    };

    let blocked = run_mcp_frames(
        &[
            mcp_call(
                1,
                "dag_approve",
                &json!({ "run_id": "dag-restricted", "node_id": "gate-1" }),
            ),
            mcp_call(
                2,
                "dag_approve",
                &json!({ "run_id": "dag-mixed", "node_id": "gate-1" }),
            ),
            mcp_call(
                3,
                "dag_approve",
                &json!({ "run_id": "dag-empty", "node_id": "gate-1" }),
            ),
            mcp_call(
                4,
                "dag_approve",
                &json!({ "run_id": "dag-legacy", "node_id": "gate-1" }),
            ),
            mcp_call(5, "swarm_status", &json!({ "swarm_id": "sw-restricted" })),
            mcp_call(6, "swarm_status", &json!({ "swarm_id": "sw-mixed" })),
            mcp_call(7, "swarm_status", &json!({ "swarm_id": "sw-empty" })),
            mcp_call(8, "swarm_status", &json!({ "swarm_id": "sw-legacy" })),
        ],
        cfg.clone(),
        &client,
    )
    .await;

    assert_eq!(blocked.len(), 8);
    for resp in &blocked {
        assert_eq!(parse_tool_error_code(resp), "POLICY_FORBIDDEN");
        let serialized = serde_json::to_string(resp).unwrap();
        assert!(
            !serialized.contains("SENSITIVE_SWARM_OUTPUT"),
            "restricted swarm output must never leak: {serialized}"
        );
    }
    {
        let reqs = &server.state.lock().await.requests;
        assert!(
            !reqs
                .iter()
                .any(|r| r.method == "POST" && r.target.ends_with("/approve")),
            "disallowed/unscoped DAG approve must never reach POST /approve: {reqs:?}"
        );
    }

    // Allowed enclave succeeds on both dag_approve and swarm_status.
    let allowed = run_mcp_frames(
        &[
            mcp_call(
                9,
                "dag_approve",
                &json!({ "run_id": "dag-work", "node_id": "gate-1" }),
            ),
            mcp_call(10, "swarm_status", &json!({ "swarm_id": "sw-work" })),
        ],
        cfg,
        &client,
    )
    .await;
    assert_eq!(allowed[0]["result"]["isError"], false, "{:?}", allowed[0]);
    assert_eq!(allowed[1]["result"]["isError"], false, "{:?}", allowed[1]);

    // Unrestricted session still allows legacy runs without `enclaves` field.
    let unrestricted = run_mcp_frames(
        &[
            mcp_call(
                11,
                "dag_approve",
                &json!({ "run_id": "dag-legacy", "node_id": "gate-1" }),
            ),
            mcp_call(12, "swarm_status", &json!({ "swarm_id": "sw-legacy" })),
        ],
        McpConfig::default(),
        &client,
    )
    .await;
    assert_eq!(unrestricted[0]["result"]["isError"], false);
    assert_eq!(unrestricted[1]["result"]["isError"], false);
}

// =========================================================================
// Item 2: --read-only tools/list filtering (7 in full, 3 in core)
// =========================================================================

#[tokio::test]
async fn issue_43_item2_read_only_tools_list_filters_full_to_7_and_core_to_3() {
    let server = MockUdsServer::start("item2ro");
    let client = server.client();

    let full_ro = McpConfig {
        profile: McpProfile::Full,
        read_only: true,
        ..McpConfig::default()
    };
    let full_resps = run_mcp_frames(
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            mcp_call(2, "hand_create", &json!({ "name": "mutating" })),
        ],
        full_ro.clone(),
        &client,
    )
    .await;
    let full_tools = full_resps[0]["result"]["tools"].as_array().unwrap();
    let full_names: Vec<&str> = full_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        full_names.len(),
        7,
        "full --read-only tools: {full_names:?}"
    );
    assert_eq!(
        full_names,
        vec![
            "hand_list",
            "hand_snapshot",
            "swarm_status",
            "sahasra_engines_matrix",
            "sahasra_audit_export",
            "sahasra_fleet_status",
            "hand_inspect",
        ]
    );
    for tool in full_tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
    assert_eq!(parse_tool_error_code(&full_resps[1]), "POLICY_FORBIDDEN");
    assert_eq!(tool_definitions_for_config(&full_ro).len(), 7);

    let core_ro = McpConfig {
        profile: McpProfile::Core,
        read_only: true,
        ..McpConfig::default()
    };
    let core_resps = run_mcp_frames(
        &[json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" })],
        core_ro.clone(),
        &client,
    )
    .await;
    let core_tools = core_resps[0]["result"]["tools"].as_array().unwrap();
    let core_names: Vec<&str> = core_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        core_names,
        vec!["hand_list", "hand_snapshot", "hand_inspect"]
    );
    assert_eq!(tool_definitions_for_config(&core_ro).len(), 3);
}

// =========================================================================
// Item 3: --enclave-allow trimming & fail-closed empty/comma-only semantics
// =========================================================================

#[tokio::test]
async fn issue_43_item3_enclave_allow_trims_whitespace_and_stays_fail_closed() {
    let server = MockUdsServer::start("item3trim");
    {
        let mut st = server.state.lock().await;
        st.insert_hand("h_work", "work-hand", "work");
        st.insert_hand("h_def", "default-hand", "default");
        st.insert_hand("h_sec", "secret-hand", "restricted");
    }
    let client = server.client();

    // 1. `print-config` trims comma-separated entries cleanly.
    let cli = Cli::try_parse_from([
        "sahasra",
        "mcp",
        "--enclave-allow",
        " work , default ",
        "print-config",
        "--client",
        "codex",
    ])
    .unwrap();
    let out = sahasra_cli::execute(cli, OutputConfig::new(false, false, true))
        .await
        .unwrap();
    assert_eq!(out.exit_code, EXIT_OK);
    let parsed: Value = serde_json::from_str(&out.stdout).unwrap();
    let args = parsed["mcpServers"]["sahasra"]["args"].as_array().unwrap();
    let pos = args.iter().position(|v| v == "--enclave-allow").unwrap();
    assert_eq!(args[pos + 1], "work,default");

    // 2. `print-config` with empty/comma-only `--enclave-allow` preserves fail-closed marker.
    for raw_flag in ["", " , ", "   "] {
        let cli_empty = Cli::try_parse_from([
            "sahasra",
            "mcp",
            "--enclave-allow",
            raw_flag,
            "print-config",
            "--client",
            "claude-code",
        ])
        .unwrap();
        let out_empty = sahasra_cli::execute(cli_empty, OutputConfig::new(false, false, true))
            .await
            .unwrap();
        let parsed_empty: Value = serde_json::from_str(&out_empty.stdout).unwrap();
        let empty_args = parsed_empty["mcpServers"]["sahasra"]["args"]
            .as_array()
            .unwrap();
        let flag_idx = empty_args
            .iter()
            .position(|v| v == "--enclave-allow")
            .expect("explicit empty --enclave-allow must stay present (fail-closed)");
        assert_eq!(empty_args[flag_idx + 1], "");
    }

    // 3. Trimmed allowlist permits both `work` and `default` and denies `restricted`.
    let trimmed_cfg = McpConfig {
        enclave_allow: vec!["work".to_owned(), " default ".to_owned()],
        ..McpConfig::default()
    };
    assert!(trimmed_cfg.is_enclave_allowed("work"));
    assert!(trimmed_cfg.is_enclave_allowed("default"));
    assert!(!trimmed_cfg.is_enclave_allowed("restricted"));

    // 4. Explicit empty / whitespace / comma-only allowlist MUST fail closed!
    for raw_list in [
        vec![String::new()],
        vec![" ".to_owned(), " ".to_owned()],
        normalize_enclave_allow(&[String::new()]),
        normalize_enclave_allow(&[" ".to_owned(), " ".to_owned()]),
    ] {
        let closed_cfg = McpConfig {
            enclave_allow: raw_list,
            ..McpConfig::default()
        };
        assert!(closed_cfg.has_enclave_policy());
        assert!(!closed_cfg.is_enclave_allowed("default"));
        assert!(!closed_cfg.is_enclave_allowed("work"));
        assert!(!closed_cfg.is_enclave_allowed(""));

        let resps = run_mcp_frames(
            &[
                mcp_call(1, "hand_list", &json!({})),
                mcp_call(
                    2,
                    "hand_create",
                    &json!({ "name": "nope", "enclave": "default" }),
                ),
                mcp_call(
                    3,
                    "sahasra_api_invoke",
                    &json!({ "enclave": "work", "url": "https://a.test" }),
                ),
            ],
            closed_cfg,
            &client,
        )
        .await;
        let list_payload: Value =
            serde_json::from_str(resps[0]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(list_payload["hands"].as_array().unwrap().len(), 0);
        assert_eq!(parse_tool_error_code(&resps[1]), "POLICY_FORBIDDEN");
        assert_eq!(parse_tool_error_code(&resps[2]), "POLICY_FORBIDDEN");
    }
}

// =========================================================================
// Item 4: MCP JSON-RPC 2.0 protocol compliance & strict argument validation
// =========================================================================

#[tokio::test]
async fn issue_43_item4_jsonrpc_2_0_framing_id_null_and_arguments_validation() {
    let server = MockUdsServer::start("item4rpc");
    let client = server.client();

    let raw_frames = [
        // Invalid JSON syntax -> -32700, id: null
        "{broken json",
        // Non-object JSON -> -32600, id: null
        "123",
        "[\"not-an-object\"]",
        // Missing method with numeric id -> -32600 preserving id: 99
        r#"{"jsonrpc":"2.0","id":99}"#,
        // Non-string method with string id -> -32600 preserving id: "req-7"
        r#"{"jsonrpc":"2.0","id":"req-7","method":42}"#,
        // Notification (omitted id) -> NO response
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        // Explicit "id": null -> valid request, MUST respond with "id": null
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
        // Non-object params.arguments -> -32602
        r#"{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"hand_list","arguments":"not-an-object"}}"#,
        r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"hand_list","arguments":[1,2,3]}}"#,
    ];

    let resps = run_mcp_raw_lines(&raw_frames, McpConfig::default(), &client).await;
    // 9 input frames minus 1 notification = 8 responses.
    assert_eq!(resps.len(), 8, "unexpected responses: {resps:#?}");

    assert_eq!(resps[0]["error"]["code"], -32_700);
    assert_eq!(resps[0]["id"], Value::Null);

    assert_eq!(resps[1]["error"]["code"], -32_600);
    assert_eq!(resps[1]["id"], Value::Null);

    assert_eq!(resps[2]["error"]["code"], -32_600);
    assert_eq!(resps[2]["id"], Value::Null);

    assert_eq!(resps[3]["error"]["code"], -32_600);
    assert_eq!(resps[3]["id"], 99);

    assert_eq!(resps[4]["error"]["code"], -32_600);
    assert_eq!(resps[4]["id"], "req-7");

    // Notification was skipped; index 5 is the explicit `"id": null` ping response!
    assert_eq!(resps[5]["id"], Value::Null);
    assert_eq!(resps[5]["result"], json!({}));

    assert_eq!(resps[6]["error"]["code"], -32_602);
    assert_eq!(resps[6]["id"], 20);

    assert_eq!(resps[7]["error"]["code"], -32_602);
    assert_eq!(resps[7]["id"], 21);
}

#[tokio::test]
async fn issue_43_item4_strict_optional_argument_types_and_empty_ref_rejection() {
    let server = MockUdsServer::start("item4args");
    server
        .state
        .lock()
        .await
        .insert_hand("h1", "main-hand", "default");
    let client = server.client();

    let bad_arg_frames = vec![
        mcp_call(
            100,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "mode": 123 }),
        ),
        mcp_call(
            101,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "include_text": "yes" }),
        ),
        mcp_call(
            102,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "max_nodes": "abc" }),
        ),
        mcp_call(
            103,
            "hand_snapshot",
            &json!({ "hand_id": "h1", "since_rev": -5 }),
        ),
        mcp_call(
            104,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "wait", "ms": "notanumber" }),
        ),
        mcp_call(
            105,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "click", "ref": "" }),
        ),
        mcp_call(
            106,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "click", "ref": "   " }),
        ),
        mcp_call(
            107,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "type", "ref": "", "text": "hi" }),
        ),
        mcp_call(
            108,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "fill", "ref": " ", "text": "hi" }),
        ),
        mcp_call(
            109,
            "hand_act",
            &json!({ "hand_id": "h1", "action": "type", "ref": "@h1:e1", "text": "hi", "submit": "yes" }),
        ),
        mcp_call(
            110,
            "hand_act",
            &json!({ "hand_id": "h1", "kind": "click", "handle": "" }),
        ),
        mcp_call(
            111,
            "hand_navigate",
            &json!({ "hand_id": "h1", "action": "reload", "return_snapshot": "yes" }),
        ),
        mcp_call(112, "hand_list", &json!({ "include_hibernated": "no" })),
        mcp_call(
            113,
            "sahasra_schedule_watch",
            &json!({ "url": "https://a.test", "interval_ms": "fast" }),
        ),
        mcp_call(
            114,
            "swarm_status",
            &json!({ "swarm_id": "sw-1", "include_results": "nope" }),
        ),
    ];
    let bad_arg_resps = run_mcp_frames(&bad_arg_frames, McpConfig::default(), &client).await;
    assert_eq!(bad_arg_resps.len(), bad_arg_frames.len());
    for resp in &bad_arg_resps {
        assert_eq!(
            parse_tool_error_code(resp),
            "INVALID_PARAMS",
            "expected INVALID_PARAMS for {resp}"
        );
    }
    assert!(
        server.state.lock().await.requests.is_empty(),
        "invalid MCP tool arguments must never dispatch HTTP requests to daemon"
    );
}

// =========================================================================
// Item 5: `act <hand> upload <relative-path>` resolved against CLI CWD
// =========================================================================

#[tokio::test]
async fn issue_43_item5_cli_act_upload_resolves_relative_paths_against_cli_cwd() {
    let server = MockUdsServer::start("item5up");
    server
        .state
        .lock()
        .await
        .insert_hand("h1", "upload-hand", "default");

    let fixture_dir = server.dir_path().join("cli-cwd-fixtures");
    let nested_dir = fixture_dir.join("nested");
    std::fs::create_dir_all(&nested_dir).unwrap();
    std::fs::write(fixture_dir.join("doc1.txt"), "hello").unwrap();
    std::fs::write(nested_dir.join("doc2.txt"), "world").unwrap();

    let sock_str = server.socket_path().display().to_string();
    let cwd_for_spawn = fixture_dir.clone();
    let output = tokio::task::spawn_blocking(move || {
        StdCommand::new(env!("CARGO_BIN_EXE_sahasra"))
            .current_dir(&cwd_for_spawn)
            .args([
                "--socket",
                &sock_str,
                "--json",
                "act",
                "h1",
                "upload",
                "@h1:e4",
                "doc1.txt",
                "./nested/doc2.txt",
                "/tmp/already-absolute.pdf",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert_eq!(
        output.status.code(),
        Some(EXIT_OK),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let canonical_fixture_dir = std::fs::canonicalize(&fixture_dir).unwrap();
    let expected_doc1 = canonical_fixture_dir.join("doc1.txt");
    let expected_doc2 = canonical_fixture_dir.join("nested/doc2.txt");

    let st = server.state.lock().await;
    let act_req: ActRequest = st
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.target == "/v1/hands/h1/act")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .unwrap();
    let [ActKind::Upload { handle, files }] = act_req.actions.as_slice() else {
        panic!("expected single Upload action, got: {:?}", act_req.actions);
    };
    assert_eq!(handle, "@h1:e4");
    assert_eq!(files.len(), 3);
    assert!(Path::new(&files[0]).is_absolute(), "files[0]={}", files[0]);
    assert!(Path::new(&files[1]).is_absolute(), "files[1]={}", files[1]);
    assert_eq!(std::fs::canonicalize(&files[0]).unwrap(), expected_doc1);
    assert_eq!(std::fs::canonicalize(&files[1]).unwrap(), expected_doc2);
    assert_eq!(files[2], "/tmp/already-absolute.pdf");
}

// =========================================================================
// Item 6: Consistent validate_hand_path_segment across /v1/hands/{id}*
// =========================================================================

#[tokio::test]
async fn issue_43_item6_daemon_client_validates_hand_segment_on_all_hand_methods() {
    let server = MockUdsServer::start("item6seg");
    let client = server.client();
    let bad = "../escape";

    assert_eq!(
        client.get_hand(bad).await.unwrap_err().exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client.delete_hand(bad).await.unwrap_err().exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .snapshot_hand(bad, &SnapshotRequest::default())
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .act_hand(
                bad,
                &ActRequest {
                    actions: Vec::new()
                }
            )
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .batch_hand(
                bad,
                &ActRequest {
                    actions: Vec::new()
                }
            )
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .takeover_hand(bad, &TakeoverRequest { reason: None })
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .resume_hand(bad, &ResumeRequest::default())
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client.hibernate_hand(bad).await.unwrap_err().exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .migrate_hand(
                bad,
                &MigrateHandRequest {
                    target_mode: EngineMode::Eco,
                    target_engine: None,
                    reason: None,
                },
            )
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );

    assert!(
        server.state.lock().await.requests.is_empty(),
        "invalid hand path segment must be rejected client-side before any UDS traffic"
    );
}

// =========================================================================
// Item 7: `sahasra --json` structured JSON errors on clap parse failure
// =========================================================================

#[test]
fn issue_43_item7_json_flag_formats_clap_parse_errors_as_json_envelope() {
    let bin = env!("CARGO_BIN_EXE_sahasra");

    for args in [
        &["--json", "nonexistent-subcommand"][..],
        &["hand", "inspect", "--json"][..],
        &["--json"][..],
    ] {
        let out = StdCommand::new(bin).args(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(EXIT_USAGE_OR_CONFIG),
            "args={args:?} stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "expected empty stderr for --json clap error on {args:?}, got: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let env: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "expected valid JSON stdout for {args:?}: {err}; stdout={}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(env["ok"], false);
        assert_eq!(env["data"], Value::Null);
        assert_eq!(env["error"]["code"], "INVALID_CONFIG");
        assert_eq!(env["error"]["retryable"], false);
        assert!(!env["error"]["message"].as_str().unwrap_or("").is_empty());
    }

    // --help and --version remain normal exit 0 even when --json is present.
    let help = StdCommand::new(bin)
        .args(["--json", "--help"])
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(EXIT_OK));
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage:"));

    let version = StdCommand::new(bin)
        .args(["--json", "--version"])
        .output()
        .unwrap();
    assert_eq!(version.status.code(), Some(EXIT_OK));
    assert!(String::from_utf8_lossy(&version.stdout).contains("sahasra"));

    // Without --json, clap still writes plain-text error to stderr and exits 2.
    let plain = StdCommand::new(bin)
        .args(["nonexistent-subcommand"])
        .output()
        .unwrap();
    assert_eq!(plain.status.code(), Some(EXIT_USAGE_OR_CONFIG));
    assert!(plain.stdout.is_empty());
    assert!(!plain.stderr.is_empty());
}

// =========================================================================
// Item 8: MCP tools/list inputSchema parity within byte budgets
// =========================================================================

#[test]
fn issue_43_item8_mcp_input_schema_parity_and_compact_byte_budgets() {
    let full = all_tool_definitions();
    let core = tool_definitions_for_profile(McpProfile::Core);

    let full_bytes = serde_json::to_string(&full).unwrap().len();
    let core_bytes = serde_json::to_string(&core).unwrap().len();
    assert!(
        full_bytes < 14_500,
        "full schema size {full_bytes} >= 14500"
    );
    assert!(core_bytes < 5_650, "core schema size {core_bytes} >= 5650");

    let find = |name: &str| {
        full.iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };

    let act_props = &find("hand_act")["inputSchema"]["properties"];
    assert_eq!(act_props["url"]["type"], "string");
    assert_eq!(act_props["include_iframes"]["type"], "boolean");

    let nav_props = &find("hand_navigate")["inputSchema"]["properties"];
    assert_eq!(nav_props["include_iframes"]["type"], "boolean");

    let batch_props = &find("hand_batch")["inputSchema"]["properties"];
    assert_eq!(batch_props["include_iframes"]["type"], "boolean");

    let inspect_props = &find("hand_inspect")["inputSchema"]["properties"];
    assert_eq!(inspect_props["prefer_css_page_size"]["type"], "boolean");
}
