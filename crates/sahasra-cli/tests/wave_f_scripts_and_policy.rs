//! Wave F end-to-end integration tests for `sahasra script` (`list`, `get`, `save`, `run`, `delete`),
//! `sahasra watch --profile script`, `sahasra update policy`, upgraded `sahasra top`,
//! and the 24-tool MCP stdio bridge against a local HTTP/1.1-over-UDS mock daemon.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::client::{
    ConfigReloadRequest, ConfigReloadResponse, CreateScheduleRequestDto, DaemonClient,
    DeleteScriptResponse, HotUpgradeRecoveryReport, OtaAutoPolicy, OtaChannelDto,
    OtaStatusResponse, ScheduleTaskSummaryDto, ScriptKindDto, ScriptRecord, ScriptRunRequest,
    ScriptRunResult, ScriptStepResult, ScriptSummary, UpsertScriptRequest,
};
use sahasra_cli::error::{EXIT_OK, EXIT_USAGE_OR_CONFIG};
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, PHASE7_TOOL_NAMES,
    PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES, WAVE_G_TOOL_NAMES,
    WAVE_L_TOOL_NAMES, serve_io,
};
use sahasra_cli::output::OutputConfig;
use sahasra_cli::top::TopSnapshot;
use sahasra_core::{
    ApiEnvelope, BrowserEngine, Edition, EngineMode, HandId, HandKind, HandState, HandSummary,
    HealthResponse, InteractionMode, SahasraError,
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
        let dir = PathBuf::from(format!("/tmp/shwf-{pid}-{seq}-{tag}"));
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
struct WaveFMockState {
    next_run_seq: u64,
    next_schedule_seq: u64,
    hands: HashMap<String, HandSummary>,
    scripts: BTreeMap<String, ScriptRecord>,
    schedules: HashMap<String, ScheduleTaskSummaryDto>,
    ota_policy: OtaAutoPolicy,
    hot_reloads_count: u64,
    requests: Vec<RecordedRequest>,
}

impl WaveFMockState {
    fn new() -> Self {
        let mut scripts = BTreeMap::new();
        scripts.insert(
            "builtin-drop".to_owned(),
            ScriptRecord {
                name: "builtin-drop".to_owned(),
                kind: ScriptKindDto::ProtocolPipeline,
                description: "Built-in zero-browser restock checkout pipeline".to_owned(),
                source: "builtin".to_owned(),
                path: None,
                content: None,
                pipeline: Some(json!({
                    "steps": [
                        { "name": "reserve", "method": "POST", "url": "https://api.shop.example/reserve" }
                    ]
                })),
                tags: vec!["builtin".to_owned(), "checkout".to_owned()],
                updated_at: "2026-12-03T08:00:00Z".to_owned(),
            },
        );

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
                url: Some("https://shop.example".to_owned()),
                title: Some("Shop".to_owned()),
                rss_mb: 160,
                pid: Some(42_001),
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
                url: Some("https://prod.example".to_owned()),
                title: Some("Prod".to_owned()),
                rss_mb: 180,
                pid: Some(42_002),
                snapshot_rev: 1,
                created_at: now,
                updated_at: now,
            },
        );

        Self {
            next_run_seq: 1,
            next_schedule_seq: 1,
            hands,
            scripts,
            schedules: HashMap::new(),
            ota_policy: OtaAutoPolicy {
                enabled: false,
                check_interval_secs: 3_600,
                auto_stage: false,
                auto_apply_when_idle: false,
                channel: OtaChannelDto::Stable,
                manifest_url: None,
                require_ed25519_signature: true,
            },
            hot_reloads_count: 1,
            requests: Vec::new(),
        }
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<WaveFMockState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(WaveFMockState::new()));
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
    state: Arc<Mutex<WaveFMockState>>,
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
    state: &mut WaveFMockState,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    let (path, _) = target.split_once('?').unwrap_or((target, ""));
    match (method, path) {
        ("GET", "/v1/health") => ok_json(
            200,
            &HealthResponse {
                status: "ok".to_owned(),
                version: "1.2.0".to_owned(),
                pid: 42_000,
                uptime_secs: 600,
                edition: Edition::Community,
                active_hands: state.hands.len(),
                total_rss_mb: 340,
                max_ram_mb: 2048,
                socket_path: "/tmp/sahasrad.sock".to_owned(),
                driver: None,
            },
        ),
        ("GET", "/v1/hands") => {
            let mut list: Vec<HandSummary> = state.hands.values().cloned().collect();
            list.sort_by(|a, b| a.hand_id.as_str().cmp(b.hand_id.as_str()));
            ok_json(200, &list)
        }
        ("GET", p) if p.starts_with("/v1/hands/") => {
            let id = &p["/v1/hands/".len()..];
            match state.hands.get(id) {
                Some(hand) => ok_json(200, hand),
                None => err_json(&SahasraError::HandNotFound(id.to_owned())),
            }
        }
        ("GET", "/v1/scripts") => handle_list_scripts(state),
        ("POST", "/v1/scripts") => handle_save_script(state, body),
        ("GET", p) if p.starts_with("/v1/scripts/") => {
            let name = &p["/v1/scripts/".len()..];
            match state.scripts.get(name) {
                Some(rec) => ok_json(200, rec),
                None => err_json(&SahasraError::HandNotFound(name.to_owned())),
            }
        }
        ("DELETE", p) if p.starts_with("/v1/scripts/") => {
            let name = &p["/v1/scripts/".len()..];
            let deleted = state.scripts.remove(name).is_some();
            ok_json(
                200,
                &DeleteScriptResponse {
                    name: name.to_owned(),
                    deleted,
                },
            )
        }
        ("POST", "/v1/hands/script/run") => handle_run_script(state, body),
        ("GET", "/v1/schedules") => {
            let mut list: Vec<ScheduleTaskSummaryDto> = state.schedules.values().cloned().collect();
            list.sort_by(|a, b| a.schedule_id.cmp(&b.schedule_id));
            ok_json(200, &list)
        }
        ("POST", "/v1/schedules") => handle_create_schedule(state, body),
        ("GET", "/v1/system/update/status") => handle_ota_status(state),
        ("GET", "/v1/system/update/policy") => ok_json(200, &state.ota_policy),
        ("POST", "/v1/system/update/policy") => {
            let updated: OtaAutoPolicy = serde_json::from_str(body).unwrap();
            state.ota_policy = updated.clone();
            ok_json(200, &updated)
        }
        ("POST", "/v1/system/reload") => handle_reload(state, body),
        _ => err_json(&SahasraError::Internal(format!(
            "unhandled Wave F mock route {method} {path}"
        ))),
    }
}

fn handle_list_scripts(state: &WaveFMockState) -> (u16, String) {
    let summaries: Vec<ScriptSummary> = state
        .scripts
        .values()
        .map(|rec| ScriptSummary {
            name: rec.name.clone(),
            kind: rec.kind,
            description: rec.description.clone(),
            source: rec.source.clone(),
            path: rec.path.clone(),
            hot_reloaded: rec.source == "user",
            updated_at: rec.updated_at.clone(),
            tags: rec.tags.clone(),
        })
        .collect();
    ok_json(200, &summaries)
}

fn handle_save_script(state: &mut WaveFMockState, body: &str) -> (u16, String) {
    let req: UpsertScriptRequest = serde_json::from_str(body).unwrap();
    let rec = ScriptRecord {
        name: req.name.clone(),
        kind: req.kind,
        description: req.description.unwrap_or_default(),
        source: "user".to_owned(),
        path: Some(format!("/home/user/.sahasra/scripts/{}.toml", req.name)),
        content: req.content,
        pipeline: req.pipeline,
        tags: req.tags,
        updated_at: "2026-12-03T09:00:00Z".to_owned(),
    };
    state.scripts.insert(req.name, rec.clone());
    ok_json(201, &rec)
}

fn handle_run_script(state: &mut WaveFMockState, body: &str) -> (u16, String) {
    let req: ScriptRunRequest = serde_json::from_str(body).unwrap();
    let seq = state.next_run_seq;
    state.next_run_seq += 1;
    let kind = req
        .kind
        .or_else(|| {
            req.script_name
                .as_deref()
                .and_then(|name| state.scripts.get(name))
                .map(|rec| rec.kind)
        })
        .unwrap_or(ScriptKindDto::ProtocolPipeline);
    let materialize = req.materialize_browser_on_handoff.unwrap_or(true);
    let sku = req
        .vars
        .get("sku")
        .cloned()
        .unwrap_or_else(|| "default-sku".to_owned());
    let mut extracted_vars = BTreeMap::new();
    extracted_vars.insert("order_id".to_owned(), format!("ord-{seq}-{sku}"));
    extracted_vars.insert(
        "checkout_url".to_owned(),
        format!("https://shop.example/pay/ord-{seq}"),
    );

    let res = ScriptRunResult {
        run_id: format!("srun-{seq}"),
        script_name: req.script_name,
        kind,
        enclave: req.enclave.unwrap_or_else(|| "default".to_owned()),
        ok: true,
        browser_launched: materialize,
        hand_id: materialize.then(|| format!("h-pay-{seq}")),
        takeover_token: materialize.then(|| format!("tk-pay-{seq}")),
        handoff_action: if materialize {
            "wait_for_human_payment".to_owned()
        } else {
            "checkout_url_only".to_owned()
        },
        checkout_url: Some(format!("https://shop.example/pay/ord-{seq}")),
        order_id: Some(format!("ord-{seq}-{sku}")),
        extracted_vars,
        steps: vec![
            ScriptStepResult {
                name: "probe_stock".to_owned(),
                method: "GET".to_owned(),
                url: "https://api.shop.example/stock".to_owned(),
                status_code: Some(200),
                latency_ms: 4,
                extracted_keys: vec!["in_stock".to_owned()],
                error: None,
            },
            ScriptStepResult {
                name: "submit_order".to_owned(),
                method: "POST".to_owned(),
                url: "https://api.shop.example/orders".to_owned(),
                status_code: Some(201),
                latency_ms: 9,
                extracted_keys: vec!["order_id".to_owned(), "checkout_url".to_owned()],
                error: None,
            },
        ],
        stdout: None,
        stderr: None,
        exit_code: None,
        total_latency_ms: 14,
        error: None,
    };
    ok_json(200, &res)
}

fn handle_create_schedule(state: &mut WaveFMockState, body: &str) -> (u16, String) {
    let req: CreateScheduleRequestDto = serde_json::from_str(body).unwrap();
    let seq = state.next_schedule_seq;
    state.next_schedule_seq += 1;
    let schedule_id = format!("sch-{seq}");
    let summary = ScheduleTaskSummaryDto {
        schedule_id: schedule_id.clone(),
        name: req.name,
        enclave: req.enclave.unwrap_or_else(|| "default".to_owned()),
        url: req.url,
        state: "watching".to_owned(),
        hand_id: None,
        takeover_token: None,
        attempts: 1,
        countdown_secs: Some(3),
        last_title: None,
        last_message: Some("Armed script pipeline watcher".to_owned()),
        error: None,
        notify_desktop: req.notify_desktop,
        execution_profile: req.execution_profile.map(|p| p.as_str().to_owned()),
        clock_offset_ms: Some(-6),
        probe_rtt_ms: Some(5),
        trigger_dispatch_latency_ms: Some(3),
        trigger_dispatch_latency_us: None,
        checkout_url: None,
        order_id: None,
        persisted: Some(true),
    };
    state.schedules.insert(schedule_id, summary.clone());
    ok_json(201, &summary)
}

fn handle_ota_status(state: &WaveFMockState) -> (u16, String) {
    let status = OtaStatusResponse {
        current_version: "1.2.0".to_owned(),
        channel: state.ota_policy.channel.as_str().to_owned(),
        state: "idle".to_owned(),
        available_version: None,
        staged_version: None,
        staged_path: None,
        staged_sha256: None,
        signature_verified: true,
        busy_sessions: 0,
        busy_reason: None,
        deferred_apply: false,
        rollback_available: true,
        previous_binary_path: Some("/usr/local/bin/sahasrad.prev".to_owned()),
        last_checked_at: Some("2026-12-03T08:50:00Z".to_owned()),
        last_error: None,
        hot_reloads_count: state.hot_reloads_count,
        last_recovery: Some(HotUpgradeRecoveryReport {
            recovered: true,
            from_version: "1.1.0".to_owned(),
            to_version: "1.2.0".to_owned(),
            hands_restored: 2,
            hands_failed: 0,
            schedules_restored: 1,
            recovered_at: "2026-12-03T08:45:00Z".to_owned(),
        }),
    };
    ok_json(200, &status)
}

fn handle_reload(state: &mut WaveFMockState, body: &str) -> (u16, String) {
    let _req: ConfigReloadRequest = serde_json::from_str(body).unwrap();
    state.hot_reloads_count += 1;
    let resp = ConfigReloadResponse {
        reloaded: true,
        max_ram_mb: 4096,
        max_concurrent_hands: 16,
        enclaves_loaded: 3,
        reload_count: state.hot_reloads_count,
        active_hands_preserved: state.hands.len(),
        reloaded_at: "2026-12-03T09:05:00Z".to_owned(),
        scripts_loaded: state.scripts.len(),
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
async fn cli_script_list_save_get_run_delete_over_uds() {
    let server = MockUdsServer::start("scripts");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    // 1. `sahasra script list`
    let list_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "script", "list"]).unwrap();
    let list_res = sahasra_cli::execute(list_cli, out_human).await.unwrap();
    assert_eq!(list_res.exit_code, EXIT_OK);
    assert!(list_res.stdout.contains("builtin-drop"));
    assert!(list_res.stdout.contains("protocol_pipeline"));

    // 2. `sahasra script save` from a TOML pipeline file
    let toml_pipeline = server.dir_path().join("flash-drop.toml");
    std::fs::write(
        &toml_pipeline,
        r#"
name = "flash-drop"
handoff_mode = "wait_for_human_payment"

[[steps]]
name = "submit_order"
method = "POST"
url = "https://api.shop.example/orders/{{sku}}"
"#,
    )
    .unwrap();
    let save_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "script",
        "save",
        "flash-drop",
        "--kind",
        "protocol_pipeline",
        "--pipeline-file",
        toml_pipeline.to_str().unwrap(),
        "--description",
        "TOML flash drop",
        "--tag",
        "checkout",
        "--tag",
        "turbo",
    ])
    .unwrap();
    let save_res = sahasra_cli::execute(save_cli, out_human).await.unwrap();
    assert_eq!(save_res.exit_code, EXIT_OK);
    assert!(
        save_res
            .stdout
            .contains("Script flash-drop (protocol_pipeline)")
    );
    assert!(save_res.stdout.contains("tags        : checkout, turbo"));

    // 3. `sahasra script get --json`
    let get_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "--json",
        "script",
        "get",
        "flash-drop",
    ])
    .unwrap();
    let get_res = sahasra_cli::execute(get_cli, out_json).await.unwrap();
    let get_env: ApiEnvelope<ScriptRecord> = serde_json::from_str(&get_res.stdout).unwrap();
    let rec = get_env.data.unwrap();
    assert_eq!(rec.name, "flash-drop");
    assert_eq!(
        rec.pipeline.as_ref().unwrap()["steps"][0]["name"],
        "submit_order"
    );

    // 4. `sahasra script delete`
    let del_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "script",
        "delete",
        "flash-drop",
    ])
    .unwrap();
    let del_res = sahasra_cli::execute(del_cli, out_human).await.unwrap();
    assert_eq!(del_res.exit_code, EXIT_OK);
    assert_eq!(del_res.stdout, "deleted script flash-drop");
}

#[tokio::test]
async fn cli_script_run_and_validation_over_uds() {
    let server = MockUdsServer::start("scrrun");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    // 1. Named 0-browser run (`--no-handoff --no-notify`)
    let run_res = exec_cli(
        &sock,
        &[
            "script",
            "run",
            "builtin-drop",
            "--enclave",
            "shop",
            "--source-hand",
            "h1",
            "--var",
            "sku=5090",
            "--var",
            "qty=1",
            "--timeout-ms",
            "5000",
            "--no-handoff",
            "--no-notify",
        ],
        out_human,
    )
    .await
    .unwrap();
    assert_eq!(run_res.exit_code, EXIT_OK);
    assert!(run_res.stdout.contains("browser_launched : false"));
    assert!(
        run_res
            .stdout
            .contains("handoff_action   : checkout_url_only")
    );
    assert!(run_res.stdout.contains("order_id         : ord-1-5090"));
    assert!(
        run_res
            .stdout
            .contains("checkout_url     : https://shop.example/pay/ord-1")
    );
    assert!(run_res.stdout.contains("(4ms)"));
    assert!(run_res.stdout.contains("(9ms)"));

    // 2. Inline JSON `--pipeline-file` run
    let json_pipeline = server.dir_path().join("inline.json");
    std::fs::write(
        &json_pipeline,
        r#"{"steps":[{"name":"ping","method":"GET","url":"https://api.shop.example/ping"}]}"#,
    )
    .unwrap();
    let inline_res = exec_cli(
        &sock,
        &[
            "script",
            "run",
            "--pipeline-file",
            json_pipeline.to_str().unwrap(),
            "--enclave",
            "shop",
        ],
        out_json,
    )
    .await
    .unwrap();
    let inline_data = serde_json::from_str::<ApiEnvelope<ScriptRunResult>>(&inline_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert!(inline_data.ok);
    assert!(inline_data.browser_launched);
    assert_eq!(inline_data.handoff_action, "wait_for_human_payment");

    // Verify wire payload sent to daemon
    let st = server.state.lock().await;
    let run_wire: Value = serde_json::from_str(&st.requests[0].body).unwrap();
    assert_eq!(run_wire["script_name"], "builtin-drop");
    assert_eq!(run_wire["enclave"], "shop");
    assert_eq!(run_wire["source_hand_id"], "h1");
    assert_eq!(run_wire["vars"]["sku"], "5090");
    assert_eq!(run_wire["timeout_ms"], 5000);
    assert_eq!(run_wire["materialize_browser_on_handoff"], false);
    assert_eq!(run_wire["notify_desktop"], false);
    drop(st);

    // 3. Validation guards (no daemon calls)
    for bad_args in [
        &["script", "save", "x", "--kind", "python"][..],
        &["script", "run"][..],
        &["script", "run", "builtin-drop", "--var", "missing_eq"][..],
        &["script", "run", "builtin-drop", "--timeout-ms", "0"][..],
    ] {
        let err = exec_cli(&sock, bad_args, out_human).await.unwrap_err();
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
    }
}

#[tokio::test]
async fn cli_watch_script_pipeline_and_top_snapshot_over_uds() {
    let server = MockUdsServer::start("watchscr");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    // 1. `sahasra watch --profile script --script builtin-drop --var sku=5090`
    let watch_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "watch",
        "https://shop.example/item/5090",
        "--name",
        "script-drop",
        "--enclave",
        "shop",
        "--profile",
        "script",
        "--script",
        "builtin-drop",
        "--var",
        "sku=5090",
        "--var",
        "region=us",
    ])
    .unwrap();
    let watch_res = sahasra_cli::execute(watch_cli, out_human).await.unwrap();
    assert_eq!(watch_res.exit_code, EXIT_OK);
    assert!(watch_res.stdout.contains("profile   : script_pipeline"));

    // 2. `sahasra watch --profile script_pipeline --pipeline-file <TOML>`
    let pipe_path = server.dir_path().join("watch-pipe.toml");
    std::fs::write(
        &pipe_path,
        "[[steps]]\nname = \"check\"\nmethod = \"GET\"\nurl = \"https://api.shop.example/check\"\n",
    )
    .unwrap();
    let watch_pipe_cli = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "watch",
        "https://shop.example/item/2",
        "--profile",
        "script_pipeline",
        "--pipeline-file",
        pipe_path.to_str().unwrap(),
    ])
    .unwrap();
    let watch_pipe_res = sahasra_cli::execute(watch_pipe_cli, out_human)
        .await
        .unwrap();
    assert_eq!(watch_pipe_res.exit_code, EXIT_OK);

    // 3. `sahasra update status` displays `last_recovery`, `sahasra reload` displays `scripts_loaded`
    let status_cli =
        Cli::try_parse_from(["sahasra", "--socket", &sock, "update", "status"]).unwrap();
    let status_res = sahasra_cli::execute(status_cli, out_human).await.unwrap();
    assert!(
        status_res
            .stdout
            .contains("last_recovery      : recovered=true (1.1.0 -> 1.2.0")
    );
    assert!(status_res.stdout.contains("hands_restored=2"));
    assert!(status_res.stdout.contains("schedules_restored=1"));

    let reload_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "reload"]).unwrap();
    let reload_res = sahasra_cli::execute(reload_cli, out_human).await.unwrap();
    assert!(reload_res.stdout.contains("scripts_loaded         : 1"));

    // 4. `sahasra top --json` returns upgraded snapshot with schedules, scripts, and OTA summary
    let top_cli = Cli::try_parse_from(["sahasra", "--socket", &sock, "--json", "top"]).unwrap();
    let top_res = sahasra_cli::execute(top_cli, out_json).await.unwrap();
    let top_snap: TopSnapshot = serde_json::from_str::<ApiEnvelope<TopSnapshot>>(&top_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(top_snap.active_schedules_count, Some(2));
    assert_eq!(top_snap.loaded_scripts_count, Some(1));
    let ota = top_snap.ota.unwrap();
    assert_eq!(ota.current_version, "1.2.0");
    assert_eq!(ota.state, "idle");
    assert_eq!(ota.hot_reloads_count, 2);

    let st = server.state.lock().await;
    let watch_wire: Value = serde_json::from_str(&st.requests[0].body).unwrap();
    assert_eq!(watch_wire["execution_profile"], "script_pipeline");
    assert_eq!(watch_wire["script_name"], "builtin-drop");
    assert_eq!(watch_wire["script_vars"]["sku"], "5090");
    assert_eq!(watch_wire["script_vars"]["region"], "us");

    let watch_pipe_wire: Value = serde_json::from_str(&st.requests[1].body).unwrap();
    assert_eq!(
        watch_pipe_wire["script_pipeline"]["steps"][0]["name"],
        "check"
    );
}

#[tokio::test]
async fn cli_update_policy_get_set_and_validation_over_uds() {
    let server = MockUdsServer::start("policy");
    let sock = server.socket_path().to_string_lossy().into_owned();
    let out_human = OutputConfig::new(false, false, true);
    let out_json = OutputConfig::new(true, false, true);

    // 1. `sahasra update policy` (no flags -> GET only)
    let fetch_out = exec_cli(&sock, &["update", "policy"], out_human)
        .await
        .unwrap();
    assert_eq!(fetch_out.exit_code, EXIT_OK);
    assert!(
        fetch_out
            .stdout
            .contains("enabled                   : false")
    );
    assert!(
        fetch_out
            .stdout
            .contains("check_interval_secs       : 3600")
    );

    // 2. `sahasra update policy` with overrides -> GET + POST merged policy
    let mutate_out = exec_cli(
        &sock,
        &[
            "update",
            "policy",
            "--enable",
            "--interval-secs",
            "900",
            "--auto-stage",
            "true",
            "--auto-apply-when-idle=false",
            "--channel",
            "beta",
            "--manifest-url",
            "https://releases.sahasra.dev/beta.json",
            "--require-signature",
            "true",
        ],
        out_json,
    )
    .await
    .unwrap();
    let policy: OtaAutoPolicy =
        serde_json::from_str::<ApiEnvelope<OtaAutoPolicy>>(&mutate_out.stdout)
            .unwrap()
            .data
            .unwrap();
    assert!(policy.enabled);
    assert_eq!(policy.check_interval_secs, 900);
    assert!(policy.auto_stage);
    assert!(!policy.auto_apply_when_idle);
    assert_eq!(policy.channel, OtaChannelDto::Beta);
    assert_eq!(
        policy.manifest_url.as_deref(),
        Some("https://releases.sahasra.dev/beta.json")
    );
    assert!(policy.require_ed25519_signature);

    // 3. Partial override `--disable` preserves existing fields from GET
    let disable_res = exec_cli(&sock, &["update", "policy", "--disable"], out_json)
        .await
        .unwrap();
    let disabled: OtaAutoPolicy =
        serde_json::from_str::<ApiEnvelope<OtaAutoPolicy>>(&disable_res.stdout)
            .unwrap()
            .data
            .unwrap();
    assert!(!disabled.enabled);
    assert_eq!(disabled.check_interval_secs, 900);
    assert!(disabled.auto_stage);
    assert_eq!(disabled.channel, OtaChannelDto::Beta);

    // Verify exact HTTP sequence: GET (read-only), GET+POST (enable), GET+POST (disable)
    let st = server.state.lock().await;
    let routes: Vec<(&str, &str)> = st
        .requests
        .iter()
        .map(|r| (r.method.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(
        routes,
        vec![
            ("GET", "/v1/system/update/policy"),
            ("GET", "/v1/system/update/policy"),
            ("POST", "/v1/system/update/policy"),
            ("GET", "/v1/system/update/policy"),
            ("POST", "/v1/system/update/policy"),
        ]
    );
    drop(st);

    // 4. Invalid interval rejected client-side
    let err = exec_cli(
        &sock,
        &["update", "policy", "--interval-secs", "0"],
        out_human,
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
}

fn build_wave_f_mcp_frames() -> Vec<Value> {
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
        mcp_call(3, "sahasra_script_manage", &json!({ "action": "list" })),
        mcp_call(
            4,
            "sahasra_script_manage",
            &json!({
                "action": "save",
                "name": "mcp-drop",
                "kind": "protocol_pipeline",
                "description": "Saved via MCP",
                "pipeline": { "steps": [{ "name": "order", "method": "POST", "url": "https://api.shop.example/order" }] },
                "tags": ["mcp", "turbo"]
            }),
        ),
        mcp_call(
            5,
            "sahasra_script_manage",
            &json!({ "action": "get", "name": "mcp-drop" }),
        ),
        mcp_call(
            6,
            "sahasra_script_run",
            &json!({
                "script_name": "mcp-drop",
                "enclave": "shop",
                "source_hand_id": "h1",
                "vars": { "sku": "gpu-5090" },
                "timeout_ms": 4000,
                "materialize_browser_on_handoff": false,
                "notify_desktop": false
            }),
        ),
        mcp_call(
            7,
            "sahasra_script_manage",
            &json!({ "action": "delete", "name": "mcp-drop" }),
        ),
        mcp_call(
            8,
            "sahasra_schedule_watch",
            &json!({
                "name": "mcp-script-watch",
                "url": "https://shop.example/item/5090",
                "enclave": "shop",
                "execution_profile": "script_pipeline",
                "script_name": "builtin-drop",
                "script_vars": { "sku": "5090" }
            }),
        ),
        mcp_call(
            9,
            "sahasra_system_update",
            &json!({ "action": "policy_get" }),
        ),
        mcp_call(
            10,
            "sahasra_system_update",
            &json!({
                "action": "policy_set",
                "enabled": true,
                "check_interval_secs": 1200,
                "auto_stage": true,
                "channel": "nightly"
            }),
        ),
    ]
}

#[tokio::test]
async fn mcp_wave_f_23_tools_scripts_watch_and_policy_roundtrip() {
    let server = MockUdsServer::start("mcpwf");
    let client = server.client();
    let responses =
        run_mcp_session(&build_wave_f_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 10);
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

    // Verify upgraded schemas on `sahasra_schedule_watch` and `sahasra_system_update`
    let watch_schema = tools
        .iter()
        .find(|t| t["name"] == "sahasra_schedule_watch")
        .unwrap();
    let watch_props = &watch_schema["inputSchema"]["properties"];
    assert!(
        watch_props["execution_profile"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "script_pipeline")
    );
    assert!(watch_props.get("script_name").is_some());
    assert!(watch_props.get("script_pipeline").is_some());
    assert!(watch_props.get("script_vars").is_some());

    let update_schema = tools
        .iter()
        .find(|t| t["name"] == "sahasra_system_update")
        .unwrap();
    let update_actions = update_schema["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap();
    assert!(update_actions.iter().any(|v| v == "policy_get"));
    assert!(update_actions.iter().any(|v| v == "policy_set"));

    for resp in &responses[2..] {
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected MCP error: {resp}"
        );
    }

    assert_eq!(
        parse_mcp_text_json(&responses[2]).as_array().unwrap().len(),
        1
    );
    assert_eq!(parse_mcp_text_json(&responses[3])["name"], "mcp-drop");
    assert_eq!(parse_mcp_text_json(&responses[4])["source"], "user");
    let run_payload = parse_mcp_text_json(&responses[5]);
    assert_eq!(run_payload["ok"], true);
    assert_eq!(run_payload["browser_launched"], false);
    assert_eq!(run_payload["order_id"], "ord-1-gpu-5090");
    assert_eq!(parse_mcp_text_json(&responses[6])["deleted"], true);
    assert_eq!(
        parse_mcp_text_json(&responses[7])["execution_profile"],
        "script_pipeline"
    );
    assert_eq!(parse_mcp_text_json(&responses[8])["enabled"], false);
    let updated_policy = parse_mcp_text_json(&responses[9]);
    assert_eq!(updated_policy["enabled"], true);
    assert_eq!(updated_policy["check_interval_secs"], 1200);
    assert_eq!(updated_policy["auto_stage"], true);
    assert_eq!(updated_policy["channel"], "nightly");
    assert_eq!(updated_policy["require_ed25519_signature"], true);

    let st = server.state.lock().await;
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
async fn mcp_wave_f_guards_read_only_enclave_and_validation() {
    let server = MockUdsServer::start("mcpwfguard");
    let client = server.client();

    let ro_resps = run_mcp_session(
        &[
            mcp_call(
                1,
                "sahasra_script_run",
                &json!({ "script_name": "builtin-drop" }),
            ),
            mcp_call(2, "sahasra_script_manage", &json!({ "action": "list" })),
            mcp_call(
                3,
                "sahasra_system_update",
                &json!({ "action": "policy_set", "enabled": true }),
            ),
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
    assert!(server.state.lock().await.requests.is_empty());

    let invalid_resps = run_mcp_session(
        &[
            mcp_call(4, "sahasra_script_run", &json!({ "enclave": "shop" })),
            mcp_call(
                5,
                "sahasra_script_manage",
                &json!({ "action": "save", "name": "no-kind", "content": "echo hi" }),
            ),
            mcp_call(6, "sahasra_script_manage", &json!({ "action": "bogus" })),
            mcp_call(
                7,
                "sahasra_system_update",
                &json!({ "action": "policy_set", "check_interval_secs": 0 }),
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

    // Enclave allowlist blocks disallowed enclave & disallowed source_hand_id
    let enclave_resps = run_mcp_session(
        &[
            mcp_call(
                8,
                "sahasra_script_run",
                &json!({ "script_name": "builtin-drop", "enclave": "prod" }),
            ),
            mcp_call(
                9,
                "sahasra_script_run",
                &json!({
                    "script_name": "builtin-drop",
                    "enclave": "shop",
                    "source_hand_id": "h_prod"
                }),
            ),
        ],
        McpConfig {
            enclave_allow: vec!["shop".to_owned()],
            read_only: false,
            client_name: Some("codex".to_owned()),
            ..McpConfig::default()
        },
        &client,
    )
    .await;
    for denied in &enclave_resps {
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(parse_mcp_text_json(denied)["code"], "POLICY_FORBIDDEN");
    }
}
