//! Wave G end-to-end integration tests for Zero-Browser Recorder CLI (`sahasra script record`
//! `start` / `status` / `stop --out <PATH.toml>`), `DaemonClient` recorder endpoints, and the
//! 24-tool MCP stdio bridge (`sahasra_script_record`) against a local HTTP/1.1-over-UDS mock daemon.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{
    CapturedHttpExchangeSummary, DaemonClient, ScriptRecordingStatus, StartScriptRecordingRequest,
    StopScriptRecordingRequest, StopScriptRecordingResponse,
};
use sahasra_cli::error::{EXIT_OK, EXIT_USAGE_OR_CONFIG};
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, PHASE7_TOOL_NAMES,
    PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES, WAVE_G_TOOL_NAMES,
    WAVE_L_TOOL_NAMES, serve_io,
};
use sahasra_cli::output::OutputConfig;
use sahasra_core::{
    ApiEnvelope, BrowserEngine, EngineMode, HandId, HandKind, HandState, HandSummary,
    InteractionMode, SahasraError,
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
        let dir = PathBuf::from(format!("/tmp/shwg-{pid}-{seq}-{tag}"));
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
    body: String,
}

#[derive(Debug)]
struct WaveGMockState {
    hands: HashMap<String, HandSummary>,
    recordings: HashMap<String, ScriptRecordingStatus>,
    requests: Vec<RecordedRequest>,
}

impl WaveGMockState {
    fn new() -> Self {
        let now = Utc::now();
        let mut hands = HashMap::new();
        hands.insert(
            "h1".to_owned(),
            HandSummary {
                hand_id: HandId::new("h1"),
                name: "shop-session".to_owned(),
                enclave: "shop".to_owned(),
                kind: HandKind::Browser,
                engine_mode: EngineMode::Full,
                engine: BrowserEngine::Chromium,
                interaction_mode: InteractionMode::Headless,
                state: HandState::Running,
                url: Some("https://shop.example.com".to_owned()),
                title: Some("Shop".to_owned()),
                rss_mb: 165,
                pid: Some(43_001),
                snapshot_rev: 1,
                created_at: now,
                updated_at: now,
            },
        );
        hands.insert(
            "h_prod".to_owned(),
            HandSummary {
                hand_id: HandId::new("h_prod"),
                name: "prod-session".to_owned(),
                enclave: "prod".to_owned(),
                kind: HandKind::Browser,
                engine_mode: EngineMode::Full,
                engine: BrowserEngine::Chromium,
                interaction_mode: InteractionMode::Headless,
                state: HandState::Running,
                url: Some("https://prod.example.com".to_owned()),
                title: Some("Prod".to_owned()),
                rss_mb: 180,
                pid: Some(43_002),
                snapshot_rev: 1,
                created_at: now,
                updated_at: now,
            },
        );
        Self {
            hands,
            recordings: HashMap::new(),
            requests: Vec::new(),
        }
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<WaveGMockState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(WaveGMockState::new()));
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
    state: Arc<Mutex<WaveGMockState>>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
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
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_json}",
        resp_json.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

fn route_mock_request(
    state: &mut WaveGMockState,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    let (path, _) = target.split_once('?').unwrap_or((target, ""));
    let rest = path.strip_prefix("/v1/hands/");
    if let Some(rest) = rest {
        if let Some(hand_id) = rest.strip_suffix("/record/start")
            && method == "POST"
        {
            return handle_record_start(state, hand_id, body);
        }
        if let Some(hand_id) = rest.strip_suffix("/record/status")
            && method == "GET"
        {
            return handle_record_status(state, hand_id);
        }
        if let Some(hand_id) = rest.strip_suffix("/record/stop")
            && method == "POST"
        {
            return handle_record_stop(state, hand_id, body);
        }
        if !rest.contains('/') && method == "GET" {
            return match state.hands.get(rest) {
                Some(hand) => ok_json(200, hand),
                None => err_json(&SahasraError::HandNotFound(rest.to_owned())),
            };
        }
    }

    err_json(&SahasraError::Internal(format!(
        "unhandled Wave G mock route {method} {path}"
    )))
}

fn handle_record_start(state: &mut WaveGMockState, hand_id: &str, body: &str) -> (u16, String) {
    if !state.hands.contains_key(hand_id) {
        return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
    }
    let req: StartScriptRecordingRequest = serde_json::from_str(body).unwrap();
    let status = ScriptRecordingStatus {
        hand_id: hand_id.to_owned(),
        recording: true,
        started_at: Some("2026-12-03T03:20:00Z".to_owned()),
        captured_count: 2,
        ignored_static_count: if req.ignore_static_assets { 7 } else { 0 },
        include_hosts: req.include_hosts,
        ignore_static_assets: req.ignore_static_assets,
        max_entries: req.max_entries.unwrap_or(200),
        captured_requests: vec![
            CapturedHttpExchangeSummary {
                seq: 1,
                method: "GET".to_owned(),
                url: "https://shop.example.com/api/csrf".to_owned(),
                status: Some(200),
                content_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(9),
                captured_at: Some("2026-12-03T03:20:01Z".to_owned()),
            },
            CapturedHttpExchangeSummary {
                seq: 2,
                method: "POST".to_owned(),
                url: "https://shop.example.com/api/order".to_owned(),
                status: Some(201),
                content_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(18),
                captured_at: Some("2026-12-03T03:20:02Z".to_owned()),
            },
        ],
    };
    state.recordings.insert(hand_id.to_owned(), status.clone());
    ok_json(200, &status)
}

fn handle_record_status(state: &WaveGMockState, hand_id: &str) -> (u16, String) {
    if !state.hands.contains_key(hand_id) {
        return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
    }
    let status = state
        .recordings
        .get(hand_id)
        .cloned()
        .unwrap_or_else(|| ScriptRecordingStatus {
            hand_id: hand_id.to_owned(),
            recording: false,
            started_at: None,
            captured_count: 0,
            ignored_static_count: 0,
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: 200,
            captured_requests: Vec::new(),
        });
    ok_json(200, &status)
}

fn handle_record_stop(state: &mut WaveGMockState, hand_id: &str, body: &str) -> (u16, String) {
    let Some(hand) = state.hands.get(hand_id).cloned() else {
        return err_json(&SahasraError::HandNotFound(hand_id.to_owned()));
    };
    let req: StopScriptRecordingRequest = serde_json::from_str(body).unwrap();
    let captured_count = state
        .recordings
        .remove(hand_id)
        .map_or(0, |s| s.captured_count);

    let effective_name = req
        .script_name
        .clone()
        .unwrap_or_else(|| format!("recorded-{hand_id}"));
    let pipeline_toml = format!(
        "# Generated by Sahasra Zero-Browser Recorder\nname = \"{effective_name}\"\nhandoff_mode = \"wait_for_human_payment\"\n\n[[steps]]\nname = \"step_1_csrf\"\nmethod = \"GET\"\nurl = \"https://shop.example.com/api/csrf\"\n\n[[steps]]\nname = \"step_2_order\"\nmethod = \"POST\"\nurl = \"https://shop.example.com/api/order\"\n"
    );

    let resp = StopScriptRecordingResponse {
        hand_id: hand_id.to_owned(),
        enclave: hand.enclave,
        captured_count,
        synthesized_steps: 2,
        extracted_variables: vec![
            "step1_token".to_owned(),
            "order_id".to_owned(),
            "checkout_url".to_owned(),
        ],
        cookies_captured: 3,
        cookies_saved_to_vault: req.save_cookies_to_vault,
        vault_session_key: req.save_cookies_to_vault.then(|| {
            req.vault_session_key
                .unwrap_or_else(|| "default".to_owned())
        }),
        saved_script_name: req.save_script.then_some(effective_name.clone()),
        pipeline: json!({
            "name": effective_name,
            "description": req.description,
            "steps": [
                { "name": "step_1_csrf", "method": "GET", "url": "https://shop.example.com/api/csrf" },
                { "name": "step_2_order", "method": "POST", "url": "https://shop.example.com/api/order" }
            ]
        }),
        pipeline_toml,
        warnings: vec!["Dropped 1 preflight OPTIONS exchange".to_owned()],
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

fn mcp_call(id: i32, name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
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

fn parse_mcp_text_json(resp: &Value) -> Value {
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn exec_cli(
    sock: &str,
    extra_args: &[&str],
    out_cfg: OutputConfig,
) -> Result<sahasra_cli::CommandOutcome, sahasra_cli::error::CliError> {
    let mut argv = vec!["sahasra", "--socket", sock];
    if out_cfg.json {
        argv.push("--json");
    }
    argv.extend_from_slice(extra_args);
    let cli = Cli::try_parse_from(argv).unwrap();
    sahasra_cli::execute(cli, out_cfg).await
}

#[tokio::test]
async fn cli_script_record_start_status_stop_and_out_file_over_uds() {
    let server = MockUdsServer::start("reccli");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    // 1. `sahasra script record start h1 --host shop.example.com --max-entries 200`
    let start_res = exec_cli(
        &sock,
        &[
            "script",
            "record",
            "start",
            "h1",
            "--host",
            "shop.example.com",
            "--max-entries",
            "200",
        ],
        out_human,
    )
    .await
    .unwrap();
    assert_eq!(start_res.exit_code, EXIT_OK);
    assert!(
        start_res
            .stdout
            .contains("Script recorder for hand h1 [recording]")
    );
    assert!(start_res.stdout.contains("captured_count       : 2"));
    assert!(start_res.stdout.contains("ignored_static_count : 7"));
    assert!(
        start_res
            .stdout
            .contains("https://shop.example.com/api/order")
    );

    // 2. `sahasra script record status h1 --json`
    let status_res = exec_cli(&sock, &["script", "record", "status", "h1"], out_json)
        .await
        .unwrap();
    let status_env: ApiEnvelope<ScriptRecordingStatus> =
        serde_json::from_str(&status_res.stdout).unwrap();
    let status = status_env.data.unwrap();
    assert!(status.recording);
    assert_eq!(status.captured_count, 2);
    assert_eq!(status.captured_requests.len(), 2);
    assert_eq!(status.include_hosts, vec!["shop.example.com"]);
    assert!(status.ignore_static_assets);

    // 3. `sahasra script record stop h1 ... --out <nested/recorded.toml>`
    let out_toml = server
        .dir_path()
        .join("generated")
        .join("my-checkout-flow.toml");
    let out_toml_str = out_toml.to_string_lossy().into_owned();
    let stop_res = exec_cli(
        &sock,
        &[
            "script",
            "record",
            "stop",
            "h1",
            "--name",
            "my-checkout-flow",
            "--description",
            "Recorded from browser hand",
            "--save-script",
            "--vault-session-key",
            "shop-auth",
            "--min-status",
            "200",
            "--max-status",
            "399",
            "--out",
            &out_toml_str,
        ],
        out_human,
    )
    .await
    .unwrap();
    assert_eq!(stop_res.exit_code, EXIT_OK);
    assert_stop_human_output(&stop_res.stdout, &out_toml);

    // Verify TOML file written cleanly to disk
    let written_content = std::fs::read_to_string(&out_toml).unwrap();
    assert!(written_content.contains("# Generated by Sahasra Zero-Browser Recorder"));
    assert!(written_content.contains("name = \"my-checkout-flow\""));
    assert!(written_content.contains("url = \"https://shop.example.com/api/order\""));

    let st = server.state.lock().await;
    assert_cli_recorder_wire_requests(&st.requests);
}

fn assert_stop_human_output(stdout: &str, out_toml: &Path) {
    for expected in [
        "Stopped script recording for hand h1 (enclave=shop)",
        "synthesized_steps      : 2",
        "extracted_variables    : step1_token, order_id, checkout_url",
        "cookies_captured       : 3",
        "cookies_saved_to_vault : true",
        "vault_session_key      : shop-auth",
        "saved_script_name      : my-checkout-flow",
        "Dropped 1 preflight OPTIONS exchange",
    ] {
        assert!(
            stdout.contains(expected),
            "missing `{expected}` in:\n{stdout}"
        );
    }
    assert!(stdout.contains(&format!("written_toml           : {}", out_toml.display())));
}

fn assert_cli_recorder_wire_requests(requests: &[RecordedRequest]) {
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/v1/hands/h1/record/start");
    let start_wire: Value = serde_json::from_str(&requests[0].body).unwrap();
    assert_eq!(start_wire["include_hosts"], json!(["shop.example.com"]));
    assert_eq!(start_wire["ignore_static_assets"], true);
    assert_eq!(start_wire["max_entries"], 200);

    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/v1/hands/h1/record/status");

    assert_eq!(requests[2].method, "POST");
    assert_eq!(requests[2].target, "/v1/hands/h1/record/stop");
    let stop_wire: Value = serde_json::from_str(&requests[2].body).unwrap();
    assert_eq!(stop_wire["script_name"], "my-checkout-flow");
    assert_eq!(stop_wire["description"], "Recorded from browser hand");
    assert_eq!(stop_wire["save_script"], true);
    assert_eq!(stop_wire["save_cookies_to_vault"], true);
    assert_eq!(stop_wire["vault_session_key"], "shop-auth");
    assert_eq!(stop_wire["min_status"], 200);
    assert_eq!(stop_wire["max_status"], 399);
}

#[tokio::test]
async fn cli_script_record_include_static_and_no_save_cookies_over_uds() {
    let server = MockUdsServer::start("recflags");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_json = OutputConfig::new(true, false, true);

    exec_cli(
        &sock,
        &["script", "record", "start", "h1", "--include-static"],
        out_json,
    )
    .await
    .unwrap();
    let stop_json_res = exec_cli(
        &sock,
        &["script", "record", "stop", "h1", "--no-save-cookies"],
        out_json,
    )
    .await
    .unwrap();
    let stop_data =
        serde_json::from_str::<ApiEnvelope<StopScriptRecordingResponse>>(&stop_json_res.stdout)
            .unwrap()
            .data
            .unwrap();
    assert!(!stop_data.cookies_saved_to_vault);
    assert!(stop_data.vault_session_key.is_none());
    assert!(stop_data.saved_script_name.is_none());
    assert_eq!(stop_data.pipeline["steps"].as_array().unwrap().len(), 2);

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 2);
    let include_static_wire: Value = serde_json::from_str(&st.requests[0].body).unwrap();
    assert_eq!(include_static_wire["ignore_static_assets"], false);

    let no_cookies_wire: Value = serde_json::from_str(&st.requests[1].body).unwrap();
    assert_eq!(no_cookies_wire["save_script"], false);
    assert_eq!(no_cookies_wire["save_cookies_to_vault"], false);
}

#[tokio::test]
async fn cli_and_client_script_record_validation_guards_prevent_bad_requests() {
    let server = MockUdsServer::start("recguard");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);

    for bad_args in [
        &["script", "record", "start", "../escape"][..],
        &["script", "record", "status", "a/b"][..],
        &["script", "record", "stop", ".."][..],
        &["script", "record", "start", "h1", "--max-entries", "0"][..],
        &["script", "record", "stop", "h1", "--min-status", "99"][..],
        &["script", "record", "stop", "h1", "--max-status", "600"][..],
        &[
            "script",
            "record",
            "stop",
            "h1",
            "--min-status",
            "400",
            "--max-status",
            "200",
        ][..],
        &["script", "record", "stop", "h1", "--name", "   "][..],
        &["script", "record", "stop", "h1", "--out", "   "][..],
    ] {
        let err = exec_cli(&sock, bad_args, out_human).await.unwrap_err();
        assert_eq!(
            err.exit_code(),
            EXIT_USAGE_OR_CONFIG,
            "expected usage error for {bad_args:?}"
        );
    }

    // Empty `--out ""` is rejected directly by clap's `PathBuf` parser.
    assert!(
        Cli::try_parse_from(["sahasra", "script", "record", "stop", "h1", "--out", ""]).is_err()
    );

    // Direct `DaemonClient` calls also enforce hand_id path-traversal safety
    let client = server.client();
    assert_eq!(
        client
            .start_script_recording("../bad", &StartScriptRecordingRequest::default())
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .get_script_recording_status("h1/../../etc")
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );
    assert_eq!(
        client
            .stop_script_recording("   ", &StopScriptRecordingRequest::default())
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );

    assert!(server.state.lock().await.requests.is_empty());
}

fn build_wave_g_mcp_frames() -> Vec<Value> {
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
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        mcp_call(
            3,
            "sahasra_script_record",
            &json!({
                "action": "start",
                "hand_id": "h1",
                "include_hosts": ["shop.example.com"],
                "ignore_static_assets": true,
                "max_entries": 200
            }),
        ),
        mcp_call(
            4,
            "sahasra_script_record",
            &json!({
                "action": "status",
                "hand_id": "h1"
            }),
        ),
        mcp_call(
            5,
            "sahasra_script_record",
            &json!({
                "action": "stop",
                "hand_id": "h1",
                "script_name": "mcp-recorded-flow",
                "description": "Synthesized via MCP",
                "save_script": true,
                "save_cookies_to_vault": true,
                "vault_session_key": "default",
                "min_status": 200,
                "max_status": 399
            }),
        ),
    ]
}

fn assert_script_record_schema(tools: &[Value]) {
    let rec_tool = tools
        .iter()
        .find(|t| t["name"] == "sahasra_script_record")
        .unwrap();
    assert_eq!(rec_tool["inputSchema"]["type"], "object");
    assert_eq!(
        rec_tool["inputSchema"]["required"],
        json!(["action", "hand_id"])
    );
    let props = &rec_tool["inputSchema"]["properties"];
    assert_eq!(props["action"]["enum"], json!(["start", "status", "stop"]));
    for field in [
        "hand_id",
        "include_hosts",
        "ignore_static_assets",
        "max_entries",
        "script_name",
        "description",
        "save_script",
        "save_cookies_to_vault",
        "vault_session_key",
        "min_status",
        "max_status",
    ] {
        assert!(
            props.get(field).is_some(),
            "missing schema property `{field}` on `sahasra_script_record`"
        );
    }
}

#[tokio::test]
async fn mcp_wave_g_24_tools_and_script_record_roundtrip() {
    let server = MockUdsServer::start("mcpwg");
    let client = server.client();

    let responses =
        run_mcp_session(&build_wave_g_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 5);
    assert_eq!(
        responses[0]["result"]["protocolVersion"],
        MCP_PROTOCOL_VERSION
    );

    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 25);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ALL_TOOL_NAMES);
    for expected in MVP_TOOL_NAMES
        .iter()
        .chain(PHASE456_TOOL_NAMES.iter())
        .chain(PHASE7_TOOL_NAMES.iter())
        .chain(WAVE_E_TOOL_NAMES.iter())
        .chain(WAVE_F_TOOL_NAMES.iter())
        .chain(WAVE_G_TOOL_NAMES.iter())
        .chain(WAVE_L_TOOL_NAMES.iter())
    {
        assert!(names.contains(expected), "missing MCP tool `{expected}`");
    }
    assert_script_record_schema(tools);

    for resp in &responses[2..] {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected MCP error: {resp}"
        );
    }

    let start_payload = parse_mcp_text_json(&responses[2]);
    assert_eq!(start_payload["hand_id"], "h1");
    assert_eq!(start_payload["recording"], true);
    assert_eq!(start_payload["max_entries"], 200);

    let status_payload = parse_mcp_text_json(&responses[3]);
    assert_eq!(status_payload["captured_count"], 2);
    assert_eq!(
        status_payload["captured_requests"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let stop_payload = parse_mcp_text_json(&responses[4]);
    assert_eq!(stop_payload["synthesized_steps"], 2);
    assert_eq!(stop_payload["saved_script_name"], "mcp-recorded-flow");
    assert_eq!(stop_payload["cookies_saved_to_vault"], true);
    assert!(
        stop_payload["pipeline_toml"]
            .as_str()
            .unwrap()
            .contains("mcp-recorded-flow")
    );

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 3);
    for req in &st.requests {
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
async fn mcp_wave_g_guards_read_only_enclave_and_validation() {
    let server = MockUdsServer::start("mcpwgguard");
    let client = server.client();

    // 1. `--read-only` blocks `sahasra_script_record`
    let ro_resps = run_mcp_session(
        &[mcp_call(
            1,
            "sahasra_script_record",
            &json!({ "action": "status", "hand_id": "h1" }),
        )],
        McpConfig {
            enclave_allow: Vec::new(),
            read_only: true,
            client_name: Some("codex".to_owned()),
            ..McpConfig::default()
        },
        &client,
    )
    .await;
    assert_eq!(ro_resps[0]["result"]["isError"], true);
    assert_eq!(
        parse_mcp_text_json(&ro_resps[0])["code"],
        "POLICY_FORBIDDEN"
    );
    assert!(server.state.lock().await.requests.is_empty());

    // 2. Validation guards (zero daemon requests)
    let invalid_resps = run_mcp_session(
        &[
            mcp_call(
                2,
                "sahasra_script_record",
                &json!({ "action": "bogus", "hand_id": "h1" }),
            ),
            mcp_call(3, "sahasra_script_record", &json!({ "action": "start" })),
            mcp_call(
                4,
                "sahasra_script_record",
                &json!({ "action": "start", "hand_id": "../escape" }),
            ),
            mcp_call(
                5,
                "sahasra_script_record",
                &json!({ "action": "start", "hand_id": "h1", "max_entries": 0 }),
            ),
            mcp_call(
                6,
                "sahasra_script_record",
                &json!({ "action": "stop", "hand_id": "h1", "min_status": 400, "max_status": 200 }),
            ),
            mcp_call(
                7,
                "sahasra_script_record",
                &json!({ "action": "stop", "hand_id": "h1", "min_status": 99 }),
            ),
        ],
        McpConfig::default(),
        &client,
    )
    .await;
    for invalid in &invalid_resps {
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(parse_mcp_text_json(invalid)["code"], "INVALID_PARAMS");
    }
    assert!(server.state.lock().await.requests.is_empty());

    // 3. Enclave allowlist blocks hands outside allowed enclaves
    let enclave_resps = run_mcp_session(
        &[mcp_call(
            8,
            "sahasra_script_record",
            &json!({ "action": "start", "hand_id": "h_prod" }),
        )],
        McpConfig {
            enclave_allow: vec!["shop".to_owned()],
            read_only: false,
            client_name: Some("codex".to_owned()),
            ..McpConfig::default()
        },
        &client,
    )
    .await;
    assert_eq!(enclave_resps[0]["result"]["isError"], true);
    assert_eq!(
        parse_mcp_text_json(&enclave_resps[0])["code"],
        "POLICY_FORBIDDEN"
    );
}
