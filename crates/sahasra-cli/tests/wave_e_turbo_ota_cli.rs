//! Wave E end-to-end integration tests for Turbo/Hybrid Protocol scheduling,
//! zero-disruption OTA updates (`sahasra update ...`), hot-reload (`sahasra reload`),
//! and the 24-tool MCP stdio bridge against a lightweight local HTTP/1.1-over-UDS mock daemon.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{
    ConfigReloadRequest, ConfigReloadResponse, CreateScheduleRequestDto, DaemonClient,
    OtaApplyRequest, OtaApplyResponse, OtaCheckRequest, OtaCheckResponse, OtaRollbackResponse,
    OtaStageRequest, OtaStageResponse, OtaStatusResponse, ScheduleTaskSummaryDto,
};
use sahasra_cli::error::{EXIT_OK, EXIT_USAGE_OR_CONFIG};
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, PHASE7_TOOL_NAMES,
    PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES, WAVE_G_TOOL_NAMES,
    WAVE_L_TOOL_NAMES, serve_io,
};
use sahasra_cli::output::OutputConfig;
use sahasra_core::{ApiEnvelope, SahasraError};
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
        let dir = PathBuf::from(format!("/tmp/shwe-{pid}-{seq}-{tag}"));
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
struct WaveEMockState {
    next_schedule_seq: u64,
    schedules: HashMap<String, ScheduleTaskSummaryDto>,
    created_schedule_reqs: Vec<CreateScheduleRequestDto>,
    requests: Vec<RecordedRequest>,
    hot_reloads_count: u64,
    staged_version: Option<String>,
    deferred_apply: bool,
}

impl WaveEMockState {
    fn new() -> Self {
        Self {
            next_schedule_seq: 1,
            schedules: HashMap::new(),
            created_schedule_reqs: Vec::new(),
            requests: Vec::new(),
            hot_reloads_count: 0,
            staged_version: None,
            deferred_apply: false,
        }
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<WaveEMockState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(WaveEMockState::new()));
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
    state: Arc<Mutex<WaveEMockState>>,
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
        201 => "Created",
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
    state: &mut WaveEMockState,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    let (path, _) = target.split_once('?').unwrap_or((target, ""));
    match (method, path) {
        ("POST", "/v1/schedules") => handle_create_schedule(state, body),
        ("GET", "/v1/schedules") => {
            let mut list: Vec<ScheduleTaskSummaryDto> = state.schedules.values().cloned().collect();
            list.sort_by(|a, b| a.schedule_id.cmp(&b.schedule_id));
            ok_json(200, &list)
        }
        ("GET", p) if p.starts_with("/v1/schedules/") => {
            let id = &p["/v1/schedules/".len()..];
            match state.schedules.get(id) {
                Some(task) => ok_json(200, task),
                None => err_json(&SahasraError::HandNotFound(id.to_owned())),
            }
        }
        ("GET", "/v1/system/update/status") => handle_ota_status(state),
        ("POST", "/v1/system/update/check") => handle_ota_check(body),
        ("POST", "/v1/system/update/stage") => handle_ota_stage(state, body),
        ("POST", "/v1/system/update/apply") => handle_ota_apply(state, body),
        ("POST", "/v1/system/update/rollback") => handle_ota_rollback(body),
        ("POST", "/v1/system/reload") => handle_system_reload(state, body),
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled Wave E mock route {method} {path}"
        ))),
    }
}

fn handle_ota_status(state: &WaveEMockState) -> (u16, String) {
    let status = OtaStatusResponse {
        current_version: "1.0.1".to_owned(),
        channel: "stable".to_owned(),
        state: if state.staged_version.is_some() {
            "staged".to_owned()
        } else {
            "idle".to_owned()
        },
        available_version: Some("1.1.0".to_owned()),
        staged_version: state.staged_version.clone(),
        staged_path: state
            .staged_version
            .as_ref()
            .map(|v| format!("/var/lib/sahasra/ota/sahasrad-{v}")),
        staged_sha256: state
            .staged_version
            .as_ref()
            .map(|_| "abcdef0123".to_owned()),
        signature_verified: state.staged_version.is_some(),
        busy_sessions: 1,
        busy_reason: Some("1 active checkout watcher".to_owned()),
        deferred_apply: state.deferred_apply,
        rollback_available: true,
        previous_binary_path: Some("/usr/local/bin/sahasrad.prev".to_owned()),
        last_checked_at: Some("2026-12-03T07:40:00Z".to_owned()),
        last_error: None,
        hot_reloads_count: state.hot_reloads_count,
        last_recovery: None,
    };
    ok_json(200, &status)
}

fn handle_ota_check(body: &str) -> (u16, String) {
    let req: OtaCheckRequest = serde_json::from_str(body).unwrap();
    let channel = req
        .channel
        .map_or_else(|| "stable".to_owned(), |c| c.as_str().to_owned());
    let resp = OtaCheckResponse {
        current_version: "1.0.1".to_owned(),
        latest_version: Some("1.1.0".to_owned()),
        update_available: true,
        channel,
        release_notes: Some("Turbo scheduler and zero-disruption OTA".to_owned()),
        artifact_url: Some(
            req.manifest_url
                .unwrap_or_else(|| "https://releases.sahasra.dev/1.1.0".to_owned()),
        ),
        sha256: Some("0123456789abcdef".to_owned()),
        signature_b64: Some("c2lnbmF0dXJl".to_owned()),
        published_at: Some("2026-12-03T07:00:00Z".to_owned()),
        status: "update_available".to_owned(),
    };
    ok_json(200, &resp)
}

fn handle_ota_stage(state: &mut WaveEMockState, body: &str) -> (u16, String) {
    let req: OtaStageRequest = serde_json::from_str(body).unwrap();
    let version = req.version.unwrap_or_else(|| "1.1.0".to_owned());
    state.staged_version = Some(version.clone());
    let resp = OtaStageResponse {
        staged_version: version.clone(),
        staged_path: format!("/var/lib/sahasra/ota/sahasrad-{version}"),
        sha256: req.sha256.unwrap_or_else(|| "0123456789abcdef".to_owned()),
        bytes_written: 18_432_000,
        signature_verified: req.signature_b64.is_some(),
        status: "staged".to_owned(),
    };
    ok_json(200, &resp)
}

fn handle_ota_apply(state: &mut WaveEMockState, body: &str) -> (u16, String) {
    let req: OtaApplyRequest = serde_json::from_str(body).unwrap();
    let defer = req.defer_while_busy.unwrap_or(true) && !req.force.unwrap_or(false);
    let dry_run = req.dry_run.unwrap_or(false);
    let applied = !defer && !dry_run;
    if defer {
        state.deferred_apply = true;
    }
    let target = state
        .staged_version
        .clone()
        .or_else(|| Some("1.1.0".to_owned()));
    let resp = OtaApplyResponse {
        applied,
        deferred: defer,
        dry_run,
        active_version: if applied {
            target.clone().unwrap_or_else(|| "1.1.0".to_owned())
        } else {
            "1.0.1".to_owned()
        },
        target_version: target,
        busy_sessions: 1,
        busy_reason: Some("1 active checkout watcher".to_owned()),
        checkpoint_path: Some("/var/lib/sahasra/checkpoints/pre-ota.json".to_owned()),
        backup_path: Some("/usr/local/bin/sahasrad.prev".to_owned()),
        status: if dry_run {
            "dry_run_ok".to_owned()
        } else if defer {
            "deferred".to_owned()
        } else {
            "applied".to_owned()
        },
    };
    ok_json(200, &resp)
}

fn handle_ota_rollback(body: &str) -> (u16, String) {
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed, json!({}), "rollback must send empty JSON object");
    let resp = OtaRollbackResponse {
        rolled_back: true,
        restored_version: Some("1.0.1".to_owned()),
        backup_path: Some("/usr/local/bin/sahasrad.prev".to_owned()),
        status: "rolled_back".to_owned(),
    };
    ok_json(200, &resp)
}

fn handle_system_reload(state: &mut WaveEMockState, body: &str) -> (u16, String) {
    let _req: ConfigReloadRequest = serde_json::from_str(body).unwrap();
    state.hot_reloads_count += 1;
    let resp = ConfigReloadResponse {
        reloaded: true,
        max_ram_mb: 4096,
        max_concurrent_hands: 12,
        enclaves_loaded: 4,
        reload_count: state.hot_reloads_count,
        active_hands_preserved: 3,
        reloaded_at: "2026-12-03T07:45:00Z".to_owned(),
        scripts_loaded: 0,
    };
    ok_json(200, &resp)
}

fn handle_create_schedule(state: &mut WaveEMockState, body: &str) -> (u16, String) {
    let req: CreateScheduleRequestDto = serde_json::from_str(body).unwrap();
    let seq = state.next_schedule_seq;
    state.next_schedule_seq += 1;
    let schedule_id = format!("sch-{seq}");
    let profile = req.execution_profile.map(|p| p.as_str().to_owned());
    let has_action = req.protocol_action.is_some();

    let summary = ScheduleTaskSummaryDto {
        schedule_id: schedule_id.clone(),
        name: req.name.clone(),
        enclave: req.enclave.clone().unwrap_or_else(|| "default".to_owned()),
        url: req.url.clone(),
        state: "watching".to_owned(),
        hand_id: Some(format!("h{seq}")),
        takeover_token: Some(format!("tk-{seq}")),
        attempts: 1,
        countdown_secs: Some(5),
        last_title: Some("Product Drop".to_owned()),
        last_message: Some("Armed turbo watch".to_owned()),
        error: None,
        notify_desktop: req.notify_desktop,
        execution_profile: profile,
        clock_offset_ms: req.calibrate_server_clock.filter(|&v| v).map(|_| -18),
        probe_rtt_ms: req.protocol_probe.as_ref().map(|_| 11),
        trigger_dispatch_latency_ms: Some(4),
        trigger_dispatch_latency_us: Some(4_123),
        checkout_url: has_action.then(|| "https://shop.example/checkout/ord-55".to_owned()),
        order_id: has_action.then(|| "ord-55".to_owned()),
        persisted: Some(true),
    };
    state.created_schedule_reqs.push(req);
    state.schedules.insert(schedule_id, summary.clone());
    ok_json(201, &summary)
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

#[tokio::test]
async fn cli_watch_hybrid_protocol_over_uds() {
    let server = MockUdsServer::start("watch");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);

    let watch_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "watch",
        "https://shop.example/item/gpu",
        "--name",
        "gpu-hybrid-drop",
        "--enclave",
        "shop",
        "--profile",
        "hybrid",
        "--calibrate-clock",
        "--protocol-probe-url",
        "https://api.shop.example/stock/gpu",
        "--protocol-probe-json-path",
        "data.in_stock",
        "--protocol-probe-contains",
        "true",
        "--protocol-url",
        "https://api.shop.example/orders",
        "--protocol-method",
        "post",
        "--protocol-body",
        r#"{"sku":"gpu-5090","qty":1}"#,
        "--protocol-header",
        "Authorization: Bearer sec-tok",
        "--protocol-header",
        "Content-Type: application/json",
        "--checkout-json-path",
        "data.checkout_url",
        "--order-id-json-path",
        "data.order_id",
    ])
    .unwrap();

    let watch_res = sahasra_cli::execute(watch_cli, out_human).await.unwrap();
    assert_eq!(watch_res.exit_code, EXIT_OK);
    assert!(watch_res.stdout.contains("profile   : hybrid_protocol"));
    assert!(watch_res.stdout.contains("clock_off : -18ms"));
    assert!(watch_res.stdout.contains("probe_rtt : 11ms"));
    assert!(watch_res.stdout.contains("dispatch  : 4ms"));
    assert!(watch_res.stdout.contains("order_id  : ord-55"));
    assert!(
        watch_res
            .stdout
            .contains("checkout  : https://shop.example/checkout/ord-55")
    );
    assert!(watch_res.stdout.contains("persisted : true"));

    let st = server.state.lock().await;
    assert_eq!(st.created_schedule_reqs.len(), 1);
    let wire: Value = serde_json::from_str(&st.requests[0].body).unwrap();
    assert_eq!(wire["execution_profile"], "hybrid_protocol");
    assert_eq!(wire["calibrate_server_clock"], true);
    assert_eq!(
        wire["protocol_probe"]["url"],
        "https://api.shop.example/stock/gpu"
    );
    assert_eq!(wire["protocol_probe"]["match_json_path"], "data.in_stock");
    assert_eq!(wire["protocol_probe"]["match_contains"], "true");
    assert_eq!(
        wire["protocol_probe"]["headers"]["Authorization"],
        "Bearer sec-tok"
    );
    assert_eq!(
        wire["protocol_action"]["url"],
        "https://api.shop.example/orders"
    );
    assert_eq!(wire["protocol_action"]["method"], "POST");
    assert_eq!(
        wire["protocol_action"]["body"],
        r#"{"sku":"gpu-5090","qty":1}"#
    );
    assert_eq!(
        wire["protocol_action"]["headers"]["Content-Type"],
        "application/json"
    );
    assert_eq!(
        wire["protocol_action"]["extract_checkout_url_json_path"],
        "data.checkout_url"
    );
    assert_eq!(
        wire["protocol_action"]["extract_order_id_json_path"],
        "data.order_id"
    );
}

#[tokio::test]
async fn cli_schedule_toml_hybrid_manifest_and_validation_over_uds() {
    let server = MockUdsServer::start("schedtoml");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    let manifest_path = server.dir_path().join("hybrid-watch.toml");
    std::fs::write(
        &manifest_path,
        r#"
name = "toml-hybrid-watch"
enclave = "shop"
url = "https://shop.example/item/console"
execution_profile = "hybrid_protocol"
calibrate_server_clock = true

[trigger]
kind = "poll"
interval_ms = 500
watch_mode = "eco"

[protocol_probe]
url = "https://api.shop.example/stock/console"
method = "GET"
match_json_path = "stock.ready"
match_contains = "yes"
respect_etag = true

[protocol_action]
url = "https://api.shop.example/cart/checkout"
method = "POST"
body = '{"sku":"console-pro"}'
extract_checkout_url_json_path = "checkout.url"
extract_order_id_json_path = "checkout.order_id"
expected_status_min = 200
expected_status_max = 201
"#,
    )
    .unwrap();

    let run_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "schedule",
        "run",
        manifest_path.to_str().unwrap(),
    ])
    .unwrap();
    let run_res = sahasra_cli::execute(run_cli, out_json).await.unwrap();
    assert_eq!(run_res.exit_code, EXIT_OK);
    let run_env: ApiEnvelope<ScheduleTaskSummaryDto> =
        serde_json::from_str(&run_res.stdout).unwrap();
    let run_data = run_env.data.unwrap();
    assert_eq!(run_data.schedule_id, "sch-1");
    assert_eq!(
        run_data.execution_profile.as_deref(),
        Some("hybrid_protocol")
    );
    assert_eq!(run_data.order_id.as_deref(), Some("ord-55"));

    let list_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "schedule", "list"]).unwrap();
    let list_res = sahasra_cli::execute(list_cli, out_human).await.unwrap();
    assert!(list_res.stdout.contains("profile=hybrid_protocol"));
    assert!(list_res.stdout.contains("order_id=ord-55"));

    let get_cli =
        Cli::try_parse_from(["sahasra", "--socket", &sock, "schedule", "get", "sch-1"]).unwrap();
    let get_res = sahasra_cli::execute(get_cli, out_human).await.unwrap();
    assert!(get_res.stdout.contains("profile   : hybrid_protocol"));

    let invalid_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "watch",
        "https://shop.example/item/1",
        "--protocol-body",
        "{}",
    ])
    .unwrap();
    let err = sahasra_cli::execute(invalid_cli, out_human)
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
}

#[tokio::test]
async fn cli_update_status_check_and_stage_over_uds() {
    let server = MockUdsServer::start("otastage");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    let status_cli =
        Cli::try_parse_from(["sahasra", "--socket", &sock, "update", "status"]).unwrap();
    let status_res = sahasra_cli::execute(status_cli, out_human).await.unwrap();
    assert_eq!(status_res.exit_code, EXIT_OK);
    assert!(status_res.stdout.contains("current_version    : 1.0.1"));
    assert!(status_res.stdout.contains("available_version  : 1.1.0"));

    let check_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "update",
        "check",
        "--channel",
        "beta",
        "--manifest-url",
        "https://releases.sahasra.dev/beta.json",
    ])
    .unwrap();
    let check_res = sahasra_cli::execute(check_cli, out_json).await.unwrap();
    assert_eq!(check_res.exit_code, EXIT_OK);
    let check_env: ApiEnvelope<OtaCheckResponse> = serde_json::from_str(&check_res.stdout).unwrap();
    let check_data = check_env.data.unwrap();
    assert!(check_data.update_available);
    assert_eq!(check_data.channel, "beta");
    assert_eq!(check_data.latest_version.as_deref(), Some("1.1.0"));

    let stage_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "update",
        "stage",
        "--version",
        "1.1.0",
        "--artifact-url",
        "https://releases.sahasra.dev/sahasrad-1.1.0",
        "--sha256",
        "0123456789abcdef",
        "--signature",
        "c2lnbmF0dXJl",
        "--manifest-url",
        "https://releases.sahasra.dev/stable.json",
        "--public-key",
        "cHVibGlja2V5",
    ])
    .unwrap();
    let stage_res = sahasra_cli::execute(stage_cli, out_human).await.unwrap();
    assert_eq!(stage_res.exit_code, EXIT_OK);
    assert!(
        stage_res
            .stdout
            .contains("Staged Sahasra OTA update 1.1.0 (staged)")
    );
    assert!(stage_res.stdout.contains("signature_verified : true"));

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 3);
    assert_eq!(st.requests[0].target, "/v1/system/update/status");
    assert_eq!(st.requests[1].target, "/v1/system/update/check");
    assert_eq!(st.requests[2].target, "/v1/system/update/stage");
    let stage_wire: Value = serde_json::from_str(&st.requests[2].body).unwrap();
    assert_eq!(stage_wire["signature_b64"], "c2lnbmF0dXJl");
    assert_eq!(stage_wire["public_key_b64"], "cHVibGlja2V5");
}

#[tokio::test]
async fn cli_update_apply_rollback_and_reload_over_uds() {
    let server = MockUdsServer::start("otaapply");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    let apply_defer_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "update",
        "apply",
        "--defer-while-busy=true",
    ])
    .unwrap();
    let apply_defer_res = sahasra_cli::execute(apply_defer_cli, out_json)
        .await
        .unwrap();
    let defer_env: ApiEnvelope<OtaApplyResponse> =
        serde_json::from_str(&apply_defer_res.stdout).unwrap();
    let defer_data = defer_env.data.unwrap();
    assert!(defer_data.deferred);
    assert!(!defer_data.applied);
    assert_eq!(defer_data.status, "deferred");

    let apply_dry_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "update",
        "apply",
        "--defer-while-busy=false",
        "--force",
        "--dry-run",
    ])
    .unwrap();
    let apply_dry_res = sahasra_cli::execute(apply_dry_cli, out_human)
        .await
        .unwrap();
    assert!(apply_dry_res.stdout.contains("dry_run        : true"));
    assert!(apply_dry_res.stdout.contains("dry_run_ok"));

    let rollback_cli =
        Cli::try_parse_from(["sahasra", "--socket", &sock, "update", "rollback"]).unwrap();
    let rollback_res = sahasra_cli::execute(rollback_cli, out_human).await.unwrap();
    assert_eq!(rollback_res.exit_code, EXIT_OK);
    assert!(rollback_res.stdout.contains("rolled_back      : true"));
    assert!(rollback_res.stdout.contains("restored_version : 1.0.1"));

    let reload_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "reload",
        "--config",
        "/tmp/sahasra/config.toml",
        "--enclaves-dir",
        "/tmp/sahasra/enclaves",
    ])
    .unwrap();
    let reload_res = sahasra_cli::execute(reload_cli, out_human).await.unwrap();
    assert_eq!(reload_res.exit_code, EXIT_OK);
    assert!(
        reload_res
            .stdout
            .contains("Sahasra Hot-Reload (reloaded=true)")
    );
    assert!(reload_res.stdout.contains("active_hands_preserved : 3"));
    assert!(reload_res.stdout.contains("reload_count           : 1"));

    let st = server.state.lock().await;
    let routes: Vec<(&str, &str)> = st
        .requests
        .iter()
        .map(|r| (r.method.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(
        routes,
        vec![
            ("POST", "/v1/system/update/apply"),
            ("POST", "/v1/system/update/apply"),
            ("POST", "/v1/system/update/rollback"),
            ("POST", "/v1/system/reload"),
        ]
    );
    let apply_dry_wire: Value = serde_json::from_str(&st.requests[1].body).unwrap();
    assert_eq!(apply_dry_wire["defer_while_busy"], false);
    assert_eq!(apply_dry_wire["force"], true);
    assert_eq!(apply_dry_wire["dry_run"], true);

    let reload_wire: Value = serde_json::from_str(&st.requests[3].body).unwrap();
    assert_eq!(reload_wire["config_path"], "/tmp/sahasra/config.toml");
    assert_eq!(reload_wire["enclaves_dir"], "/tmp/sahasra/enclaves");
}

fn build_wave_e_mcp_frames() -> Vec<Value> {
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
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        mcp_call(
            3,
            "sahasra_schedule_watch",
            &json!({
                "name": "mcp-hybrid",
                "url": "https://shop.example/item/77",
                "enclave": "shop",
                "execution_profile": "hybrid_protocol",
                "calibrate_server_clock": true,
                "protocol_probe": {
                    "url": "https://api.shop.example/stock/77",
                    "method": "GET",
                    "headers": { "Accept": "application/json" },
                    "match_json_path": "available",
                    "match_contains": "true",
                    "respect_etag": true
                },
                "protocol_action": {
                    "url": "https://api.shop.example/order",
                    "method": "POST",
                    "headers": { "Content-Type": "application/json" },
                    "body": "{\"sku\":\"77\"}",
                    "extract_checkout_url_json_path": "checkout_url",
                    "extract_order_id_json_path": "order_id",
                    "expected_status_min": 200,
                    "expected_status_max": 299
                }
            }),
        ),
        mcp_call(4, "sahasra_system_update", &json!({ "action": "status" })),
        mcp_call(
            5,
            "sahasra_system_update",
            &json!({
                "action": "check",
                "channel": "nightly",
                "manifest_url": "https://releases.sahasra.dev/nightly.json"
            }),
        ),
        mcp_call(
            6,
            "sahasra_system_update",
            &json!({
                "action": "stage",
                "version": "1.2.0-nightly",
                "artifact_url": "https://releases.sahasra.dev/sahasrad-nightly",
                "sha256": "deadbeef",
                "signature_b64": "c2ln"
            }),
        ),
        mcp_call(
            7,
            "sahasra_system_update",
            &json!({
                "action": "apply",
                "defer_while_busy": false,
                "force": true,
                "dry_run": false
            }),
        ),
        mcp_call(8, "sahasra_system_update", &json!({ "action": "rollback" })),
        mcp_call(
            9,
            "sahasra_system_reload",
            &json!({
                "config_path": "/etc/sahasra/config.toml",
                "enclaves_dir": "/etc/sahasra/enclaves"
            }),
        ),
    ]
}

#[tokio::test]
async fn mcp_wave_e_tools_list_21_and_calls() {
    let server = MockUdsServer::start("mcpwe");
    let client = server.client();
    let responses =
        run_mcp_session(&build_wave_e_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 9);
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

    let watch_schema = tools
        .iter()
        .find(|t| t["name"] == "sahasra_schedule_watch")
        .unwrap();
    let watch_props = &watch_schema["inputSchema"]["properties"];
    assert!(watch_props.get("execution_profile").is_some());
    assert!(watch_props.get("calibrate_server_clock").is_some());
    assert!(watch_props.get("protocol_probe").is_some());
    assert!(watch_props.get("protocol_action").is_some());

    for resp in &responses[2..] {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected MCP error: {resp}"
        );
    }

    let watch_payload = parse_mcp_text_json(&responses[2]);
    assert_eq!(watch_payload["execution_profile"], "hybrid_protocol");
    assert_eq!(watch_payload["clock_offset_ms"], -18);
    assert_eq!(watch_payload["probe_rtt_ms"], 11);
    assert_eq!(watch_payload["trigger_dispatch_latency_ms"], 4);
    assert_eq!(watch_payload["trigger_dispatch_latency_us"], 4_123);
    assert_eq!(watch_payload["order_id"], "ord-55");
    assert_eq!(
        watch_payload["checkout_url"],
        "https://shop.example/checkout/ord-55"
    );
    assert_eq!(watch_payload["persisted"], true);

    assert_eq!(
        parse_mcp_text_json(&responses[3])["current_version"],
        "1.0.1"
    );
    assert_eq!(parse_mcp_text_json(&responses[4])["channel"], "nightly");
    assert_eq!(
        parse_mcp_text_json(&responses[5])["staged_version"],
        "1.2.0-nightly"
    );
    assert_eq!(parse_mcp_text_json(&responses[6])["applied"], true);
    assert_eq!(parse_mcp_text_json(&responses[7])["rolled_back"], true);
    assert_eq!(parse_mcp_text_json(&responses[8])["reloaded"], true);
    assert_eq!(parse_mcp_text_json(&responses[8])["reload_count"], 1);

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 7);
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
async fn mcp_wave_e_read_only_and_validation_guards() {
    let server = MockUdsServer::start("mcpwero");
    let client = server.client();

    let ro_resps = run_mcp_session(
        &[
            mcp_call(10, "sahasra_system_update", &json!({ "action": "apply" })),
            mcp_call(11, "sahasra_system_reload", &json!({})),
        ],
        McpConfig {
            enclave_allow: Vec::new(),
            read_only: true,
            client_name: Some("codex".to_owned()),
            ..McpConfig::default()
        },
        &client,
    )
    .await;
    for blocked in &ro_resps {
        assert_eq!(blocked["result"]["isError"], true);
        assert_eq!(parse_mcp_text_json(blocked)["code"], "POLICY_FORBIDDEN");
    }

    let bad_args = run_mcp_session(
        &[
            mcp_call(12, "sahasra_system_update", &json!({ "action": "bogus" })),
            mcp_call(
                13,
                "sahasra_schedule_watch",
                &json!({
                    "url": "https://shop.example/item/1",
                    "execution_profile": "unsupported_mode"
                }),
            ),
        ],
        McpConfig::default(),
        &client,
    )
    .await;
    for invalid in &bad_args {
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(parse_mcp_text_json(invalid)["code"], "INVALID_PARAMS");
    }
    assert!(server.state.lock().await.requests.is_empty());
}
