//! End-to-end async integration tests for Phase 7 CLI subcommands (`dag resume`, `engines`,
//! `enclave isolation`, `audit export`, `api`, `desktop`, `license`, `fleet`, `rbac`),
//! `DaemonClient` Phase 7 endpoints (including `call_mcp_hand`), offline Ed25519 dev license
//! issuance, and the 18-tool JSON-RPC 2.0 `stdio` MCP bridge over a real local UDS mock server.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use clap::{CommandFactory as _, Parser as _};
use sahasra_cli::cli::{
    ApiArgs, AuditArgs, AuditCommand, Cli, CliApiHttpMethod, CliAuditFormat, CliBrowserEngine,
    CliCloudNodeHealth, CliEdition, CliOverflowMode, CliRbacRole, Command, DagArgs, DagCommand,
    DesktopArgs, DesktopCommand, EnclaveArgs, EnclaveCommand, FleetArgs, FleetCommand, LicenseArgs,
    LicenseCommand, RbacArgs, RbacCommand,
};
use sahasra_cli::client::{
    ApiHttpMethod, ApiResponseResult, AuditExportResponse, CallMcpHandRequest, DaemonClient,
    DagNodeSummary, DagResumeRequest, DagRunSummary, DesktopAction, DesktopActionRequest,
    DesktopActionResult, DesktopRect, DesktopWindowInfo, EnclaveIsolationReport, EngineMatrixEntry,
    EngineMatrixReport, FleetPlanRequest, InvokeApiHandRequest, L3CapabilityProbeDto,
    L3IsolationPlanDto, LicenseKeyRequest, LicenseVerifyResponse, McpToolCallResult,
    MintTokenRequest, MintTokenResponse, PreflightCheckItemDto, PreflightCheckReportDto,
    RbacStatusResponse, RegisterFleetNodeRequest, RemoveFleetNodeResponse,
};
use sahasra_cli::error::{EXIT_OK, EXIT_USAGE_OR_CONFIG};
use sahasra_cli::license::IssuedDevLicense;
use sahasra_cli::mcp::{
    ALL_TOOL_NAMES, MCP_PROTOCOL_VERSION, MVP_TOOL_NAMES, McpConfig, PHASE7_TOOL_NAMES,
    PHASE456_TOOL_NAMES, WAVE_E_TOOL_NAMES, WAVE_F_TOOL_NAMES, WAVE_G_TOOL_NAMES,
    WAVE_L_TOOL_NAMES, serve_io,
};
use sahasra_cli::output::OutputConfig;
use sahasra_core::{
    ApiEnvelope, BrowserEngine, CloudNodeHealth, CloudNodeSpec, CommercialFeature, Edition,
    EngineMode, EntitlementGate, FleetPlacementDecision, FleetSnapshot, IsolationLevel,
    LICENSE_TEXT_PREFIX, LicenseKeyRing, LicenseStatusResponse, OverflowMode, OverflowTarget,
    RbacRole, RoutingMode, SahasraError,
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
        let dir = PathBuf::from(format!("/tmp/sh7-{pid}-{seq}-{tag}"));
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
struct MockPhase7State {
    requests: Vec<RecordedRequest>,
    dag_resumes: Vec<(String, DagResumeRequest)>,
    audit_queries: Vec<String>,
    api_requests: Vec<InvokeApiHandRequest>,
    mcp_hand_requests: Vec<CallMcpHandRequest>,
    desktop_requests: Vec<DesktopActionRequest>,
    license_status: LicenseStatusResponse,
    activated_keys: Vec<String>,
    verified_keys: Vec<String>,
    rbac_tokens: Vec<MintTokenResponse>,
    mint_requests: Vec<MintTokenRequest>,
    fleet_nodes: BTreeMap<String, CloudNodeSpec>,
    fleet_plan_requests: Vec<FleetPlanRequest>,
    next_token_seq: u64,
}

impl Default for MockPhase7State {
    fn default() -> Self {
        Self {
            requests: Vec::new(),
            dag_resumes: Vec::new(),
            audit_queries: Vec::new(),
            api_requests: Vec::new(),
            mcp_hand_requests: Vec::new(),
            desktop_requests: Vec::new(),
            license_status: EntitlementGate::community().status(None),
            activated_keys: Vec::new(),
            verified_keys: Vec::new(),
            rbac_tokens: Vec::new(),
            mint_requests: Vec::new(),
            fleet_nodes: BTreeMap::new(),
            fleet_plan_requests: Vec::new(),
            next_token_seq: 0,
        }
    }
}

impl MockPhase7State {
    fn seed_fleet_node(&mut self, node_id: &str, region: &str) {
        let mut labels = BTreeMap::new();
        labels.insert("pool".to_owned(), "standard".to_owned());
        self.fleet_nodes.insert(
            node_id.to_owned(),
            CloudNodeSpec {
                node_id: node_id.to_owned(),
                region: region.to_owned(),
                endpoint_url: format!("https://{node_id}.sahasra.cloud"),
                total_ram_mb: 16_384,
                used_ram_mb: 2_048,
                active_hands: 2,
                max_hands: 32,
                supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
                health: CloudNodeHealth::Healthy,
                labels,
                last_heartbeat_at: Utc::now(),
            },
        );
    }
}

struct MockUdsServer {
    temp: TempSocketDir,
    socket: PathBuf,
    state: Arc<Mutex<MockPhase7State>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockUdsServer {
    fn start(tag: &str) -> Self {
        let temp = TempSocketDir::new(tag);
        let socket = temp.socket_path().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(MockPhase7State::default()));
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
    state: Arc<Mutex<MockPhase7State>>,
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

    let (status_code, resp_json) = {
        let mut guard = state.lock().await;
        guard.requests.push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
            headers,
            body: body.clone(),
        });
        route_request(&mut guard, &method, &target, &body)
    };

    let reason = match status_code {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        403 => "Forbidden",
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

fn route_request(
    state: &mut MockPhase7State,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    match (method, path) {
        ("POST", p) if p.starts_with("/v1/dags/runs/") && p.ends_with("/resume") => {
            let run_id = &p["/v1/dags/runs/".len()..p.len() - "/resume".len()];
            handle_dag_resume(state, run_id, body)
        }
        ("GET", "/v1/engines") => handle_engines(),
        ("GET", p) if p.starts_with("/v1/enclaves/") && p.ends_with("/isolation") => {
            let enclave = &p["/v1/enclaves/".len()..p.len() - "/isolation".len()];
            handle_enclave_isolation(enclave)
        }
        ("GET", "/v1/audit/export") => handle_audit_export(state, query),
        ("POST", "/v1/hands/api/invoke") => handle_api_invoke(state, body),
        ("POST", "/v1/hands/mcp/call") => handle_mcp_hand_call(state, body),
        ("POST", "/v1/hands/desktop/action") => handle_desktop_action(state, body),
        ("GET", "/v1/license") => ok_json(200, &state.license_status),
        ("POST", "/v1/license/activate") => handle_license_activate(state, body),
        ("POST", "/v1/license/verify") => handle_license_verify(state, body),
        ("GET", "/v1/rbac/status") => handle_rbac_status(state),
        ("POST", "/v1/rbac/tokens") => handle_rbac_mint(state, body),
        ("GET", "/v1/fleet/nodes") => handle_fleet_list(state),
        ("POST", "/v1/fleet/nodes") => handle_fleet_add(state, body),
        ("DELETE", p) if p.starts_with("/v1/fleet/nodes/") => {
            let node_id = &p["/v1/fleet/nodes/".len()..];
            handle_fleet_remove(state, node_id)
        }
        ("POST", "/v1/fleet/plan") => handle_fleet_plan(state, body),
        _ => err_json(&SahasraError::HandNotFound(format!(
            "unhandled mock route {method} {path}"
        ))),
    }
}

fn handle_dag_resume(state: &mut MockPhase7State, run_id: &str, body: &str) -> (u16, String) {
    let req: DagResumeRequest = serde_json::from_str(body).unwrap_or_default();
    state.dag_resumes.push((run_id.to_owned(), req));
    let summary = DagRunSummary {
        run_id: run_id.to_owned(),
        workflow_name: "resumed-pipeline".to_owned(),
        state: json!("completed"),
        enclaves: vec!["default".to_owned()],
        pending_gates: Vec::new(),
        completed_nodes: 2,
        total_nodes: 2,
        nodes: vec![
            DagNodeSummary {
                id: "fetch".to_owned(),
                status: "succeeded".to_owned(),
                kind: Some("browser".to_owned()),
                error: None,
            },
            DagNodeSummary {
                id: "publish".to_owned(),
                status: "succeeded".to_owned(),
                kind: Some("api".to_owned()),
                error: None,
            },
        ],
    };
    ok_json(200, &summary)
}

fn handle_engines() -> (u16, String) {
    let report = EngineMatrixReport {
        host_os: "macos".to_owned(),
        host_arch: "aarch64".to_owned(),
        default_full_engine: "chromium".to_owned(),
        default_eco_engine: "native_http_eco".to_owned(),
        entries: vec![
            EngineMatrixEntry {
                engine_id: "native_http_eco".to_owned(),
                engine: None,
                engine_mode: EngineMode::Eco,
                available: true,
                built_in: true,
                byob_agpl_external: false,
                binary_path: None,
                discovery_source: None,
                license: "Apache-2.0".to_owned(),
                supports_zero_restart_takeover: false,
                cold_start_class: "<5ms".to_owned(),
                notes: "Built-in HTTP eco engine".to_owned(),
            },
            EngineMatrixEntry {
                engine_id: "chromium".to_owned(),
                engine: Some(BrowserEngine::Chromium),
                engine_mode: EngineMode::Full,
                available: true,
                built_in: false,
                byob_agpl_external: false,
                binary_path: Some(PathBuf::from(
                    "/Applications/Chromium.app/Contents/MacOS/Chromium",
                )),
                discovery_source: Some("system_path".to_owned()),
                license: "BSD-3-Clause".to_owned(),
                supports_zero_restart_takeover: true,
                cold_start_class: "~400ms".to_owned(),
                notes: "Full CDP driver".to_owned(),
            },
            EngineMatrixEntry {
                engine_id: "lightpanda".to_owned(),
                engine: Some(BrowserEngine::Lightpanda),
                engine_mode: EngineMode::Eco,
                available: false,
                built_in: false,
                byob_agpl_external: true,
                binary_path: None,
                discovery_source: None,
                license: "AGPL-3.0-only".to_owned(),
                supports_zero_restart_takeover: false,
                cold_start_class: "~30ms".to_owned(),
                notes: "Optional BYOB binary".to_owned(),
            },
        ],
    };
    ok_json(200, &report)
}

fn handle_enclave_isolation(enclave: &str) -> (u16, String) {
    let report = EnclaveIsolationReport {
        enclave: enclave.to_owned(),
        isolation_level: IsolationLevel::L3Linux,
        host_capabilities: L3CapabilityProbeDto {
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            backend: "linux_netns_nftables".to_owned(),
            kernel_enforcement_ready: true,
            requires_privileged_helper: false,
            unprivileged_userns_available: Some(true),
            nft_binary_available: true,
            unshare_binary_available: true,
            container_runtime_available: Some("docker".to_owned()),
            advisory_notes: vec!["unprivileged userns active".to_owned()],
        },
        preflight: PreflightCheckReportDto {
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            isolation_level: IsolationLevel::L3Linux,
            routing_mode: RoutingMode::Proxy,
            host_isolation: json!({ "status": "supported" }),
            items: vec![PreflightCheckItemDto {
                id: "nft_binary".to_owned(),
                status: "pass".to_owned(),
                message: "nftables binary available".to_owned(),
                remediation: None,
            }],
        },
        l3_plan: L3IsolationPlanDto {
            enclave_name: enclave.to_owned(),
            isolation_level: IsolationLevel::L3Linux,
            routing_mode: RoutingMode::Proxy,
            strict_isolation: true,
            backend: "linux_netns_nftables".to_owned(),
            loopback_proxy_addr: "127.0.0.1:18443".to_owned(),
            linux_nftables_table: format!("sahasra_{enclave}"),
            linux_nftables_ruleset: format!("table inet sahasra_{enclave} {{}}"),
            linux_unshare_args: vec!["--user".to_owned(), "--net".to_owned()],
            macos_advisory: json!({ "pf_anchor": format!("com.sahasra/{enclave}") }),
            windows_wfp_advisory: None,
        },
    };
    ok_json(200, &report)
}

fn handle_audit_export(state: &mut MockPhase7State, query: &str) -> (u16, String) {
    state.audit_queries.push(query.to_owned());
    let mut format = "jsonl";
    let mut enclave = "default";
    let mut limit: usize = 2;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "format" => format = v,
                "enclave" => enclave = v,
                "limit" => limit = v.parse().unwrap_or(2),
                _ => {}
            }
        }
    }

    let count = limit.min(2);
    let content = if format == "csv" {
        format!("seq,enclave,action\n1,{enclave},hand_create\n2,{enclave},api_invoke\n")
    } else {
        format!(
            "{{\"seq\":1,\"enclave\":\"{enclave}\",\"action\":\"hand_create\"}}\n{{\"seq\":2,\"enclave\":\"{enclave}\",\"action\":\"api_invoke\"}}\n"
        )
    };
    let resp = AuditExportResponse {
        format: format.to_owned(),
        count,
        chain_valid: true,
        head_hash: Some("sha256:deadbeef01234567".to_owned()),
        content,
    };
    ok_json(200, &resp)
}

fn handle_api_invoke(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: InvokeApiHandRequest = serde_json::from_str(body).unwrap();
    let enclave = req.enclave.clone().unwrap_or_else(|| "default".to_owned());
    let hand_id = req.hand_id.clone().unwrap_or_else(|| "api-1".to_owned());
    let method = req.request.method;
    let url = req.request.url.clone();
    let echoed = json!({
        "echo_method": method.as_str(),
        "echo_url": url,
        "echo_headers": req.request.headers,
        "echo_body": req.request.body,
        "echo_graphql_query": req.request.graphql_query,
        "echo_graphql_variables": req.request.graphql_variables,
    });
    let mut resp_headers = BTreeMap::new();
    resp_headers.insert("content-type".to_owned(), "application/json".to_owned());
    let resp = ApiResponseResult {
        hand_id,
        enclave,
        method,
        url,
        status_code: 200,
        headers: resp_headers,
        body_text: echoed.to_string(),
        body_json: Some(echoed),
        truncated: false,
        latency_ms: 14,
    };
    state.api_requests.push(req);
    ok_json(200, &resp)
}

fn handle_mcp_hand_call(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: CallMcpHandRequest = serde_json::from_str(body).unwrap();
    let resp = McpToolCallResult {
        hand_id: req.hand_id.clone().unwrap_or_else(|| "mcp-1".to_owned()),
        tool_name: req.tool_name.clone(),
        is_error: false,
        content: json!({
            "ok": true,
            "tool": req.tool_name,
            "arguments": req.arguments,
            "mock": req.mock.unwrap_or(false),
        }),
        latency_ms: 9,
    };
    state.mcp_hand_requests.push(req);
    ok_json(200, &resp)
}

fn handle_desktop_action(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: DesktopActionRequest = serde_json::from_str(body).unwrap();
    let hand_id = req.hand_id.clone().unwrap_or_else(|| "desk-1".to_owned());
    let (action_kind, summary, windows, data) = match &req.action {
        DesktopAction::ListWindows => (
            "list_windows",
            "listed 1 window".to_owned(),
            vec![DesktopWindowInfo {
                window_id: "win-1".to_owned(),
                app_name: "Finder".to_owned(),
                title: "Desktop".to_owned(),
                bounds: DesktopRect {
                    x: 10,
                    y: 20,
                    width: 1280,
                    height: 800,
                },
                focused: true,
            }],
            json!({ "count": 1 }),
        ),
        DesktopAction::FocusWindow { app_name } => (
            "focus_window",
            format!("focused {app_name}"),
            Vec::new(),
            json!({ "app_name": app_name }),
        ),
        DesktopAction::Click { x, y, button } => (
            "click",
            format!("clicked ({x},{y}) with {button}"),
            Vec::new(),
            json!({ "x": x, "y": y, "button": button }),
        ),
        DesktopAction::TypeText { text } => (
            "type_text",
            format!("typed {} chars", text.len()),
            Vec::new(),
            json!({ "text": text }),
        ),
        DesktopAction::PressKey { key, modifiers } => (
            "press_key",
            format!("pressed {key}"),
            Vec::new(),
            json!({ "key": key, "modifiers": modifiers }),
        ),
        DesktopAction::ReadAccessibilityTree {
            app_name,
            max_depth,
        } => (
            "read_accessibility_tree",
            format!("read axtree for {app_name} depth={max_depth}"),
            Vec::new(),
            json!({ "app_name": app_name, "max_depth": max_depth, "role": "AXApplication" }),
        ),
    };
    let resp = DesktopActionResult {
        hand_id,
        action_kind: action_kind.to_owned(),
        ok: true,
        summary,
        windows,
        data,
        latency_ms: 6,
    };
    state.desktop_requests.push(req);
    ok_json(200, &resp)
}

fn handle_license_activate(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: LicenseKeyRequest = serde_json::from_str(body).unwrap();
    state.activated_keys.push(req.license_key);
    let activated = LicenseStatusResponse {
        edition: Edition::Pro,
        valid: true,
        license_id: Some("lic_activated_01".to_owned()),
        holder: Some("pro@sahasra.dev".to_owned()),
        seats: 3,
        issued_at: Some(Utc::now()),
        expires_at: None,
        major_version_cap: Some(1),
        license_path: Some("/tmp/license.key".to_owned()),
        enabled_features: vec![
            CommercialFeature::CoreRuntime,
            CommercialFeature::DeskAdvancedSwarmGrid,
        ],
    };
    state.license_status = activated.clone();
    ok_json(200, &activated)
}

fn handle_license_verify(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: LicenseKeyRequest = serde_json::from_str(body).unwrap();
    let is_valid = req.license_key.starts_with("SAHASRA-LIC-V1.valid");
    state.verified_keys.push(req.license_key);
    let resp = if is_valid {
        LicenseVerifyResponse {
            valid: true,
            edition: Some(Edition::Pro),
            license_id: Some("lic_verified_01".to_owned()),
            holder: Some("pro@sahasra.dev".to_owned()),
            seats: Some(2),
            expires_at: Some("2028-01-01T00:00:00Z".to_owned()),
            enabled_features: vec![CommercialFeature::CoreRuntime],
            error: None,
        }
    } else {
        LicenseVerifyResponse {
            valid: false,
            edition: None,
            license_id: None,
            holder: None,
            seats: None,
            expires_at: None,
            enabled_features: Vec::new(),
            error: Some("invalid Ed25519 signature".to_owned()),
        }
    };
    ok_json(200, &resp)
}

fn handle_rbac_status(state: &MockPhase7State) -> (u16, String) {
    let status = RbacStatusResponse {
        enabled: true,
        mode: "enforced".to_owned(),
        token_count: state.rbac_tokens.len(),
        current_principal: "owner@sahasra.local".to_owned(),
        current_roles: vec!["owner".to_owned(), "admin".to_owned()],
    };
    ok_json(200, &status)
}

fn handle_rbac_mint(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: MintTokenRequest = serde_json::from_str(body).unwrap();
    state.next_token_seq += 1;
    let seq = state.next_token_seq;
    let minted = MintTokenResponse {
        token_id: format!("tok_{seq:03}"),
        principal: req.principal.clone(),
        role: req.role,
        token: format!("shs_tok_secret_{seq:03}"),
        created_at: "2026-12-02T12:00:00Z".to_owned(),
        expires_at: req.ttl_secs.map(|secs| format!("+{secs}s")),
    };
    state.mint_requests.push(req);
    state.rbac_tokens.push(minted.clone());
    ok_json(201, &minted)
}

fn handle_fleet_list(state: &MockPhase7State) -> (u16, String) {
    let nodes: Vec<CloudNodeSpec> = state.fleet_nodes.values().cloned().collect();
    let healthy_nodes = nodes
        .iter()
        .filter(|n| n.health == CloudNodeHealth::Healthy)
        .count();
    let total_ram_mb = nodes.iter().map(|n| n.total_ram_mb).sum();
    let used_ram_mb = nodes.iter().map(|n| n.used_ram_mb).sum();
    let total_active_hands = nodes.iter().map(|n| n.active_hands).sum();
    let snap = FleetSnapshot {
        overflow_mode: OverflowMode::CloudOnPressure,
        total_nodes: nodes.len(),
        healthy_nodes,
        total_ram_mb,
        used_ram_mb,
        total_active_hands,
        nodes,
    };
    ok_json(200, &snap)
}

fn handle_fleet_add(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: RegisterFleetNodeRequest = serde_json::from_str(body).unwrap();
    let spec = CloudNodeSpec {
        node_id: req.node_id.clone(),
        region: req.region,
        endpoint_url: req.endpoint_url,
        total_ram_mb: req.total_ram_mb,
        used_ram_mb: req.used_ram_mb.unwrap_or(0),
        active_hands: req.active_hands.unwrap_or(0),
        max_hands: req.max_hands,
        supported_engines: req.supported_engines,
        health: req.health.unwrap_or(CloudNodeHealth::Healthy),
        labels: req.labels,
        last_heartbeat_at: Utc::now(),
    };
    state.fleet_nodes.insert(req.node_id, spec.clone());
    ok_json(201, &spec)
}

fn handle_fleet_remove(state: &mut MockPhase7State, node_id: &str) -> (u16, String) {
    let removed = state.fleet_nodes.remove(node_id).is_some();
    ok_json(
        200,
        &RemoveFleetNodeResponse {
            removed,
            node_id: node_id.to_owned(),
        },
    )
}

fn handle_fleet_plan(state: &mut MockPhase7State, body: &str) -> (u16, String) {
    let req: FleetPlanRequest = serde_json::from_str(body).unwrap();
    let chosen = if req.mode == Some(OverflowMode::LocalOnly) {
        None
    } else {
        req.preferred_region
            .as_deref()
            .and_then(|region| {
                state
                    .fleet_nodes
                    .values()
                    .find(|n| n.region == region && n.can_accept(req.estimated_ram_mb))
            })
            .or_else(|| {
                state
                    .fleet_nodes
                    .values()
                    .find(|n| n.can_accept(req.estimated_ram_mb))
            })
            .cloned()
    };
    let decision = match chosen {
        Some(node) => FleetPlacementDecision {
            target: OverflowTarget::Cloud,
            selected_node_id: Some(node.node_id),
            selected_endpoint: Some(node.endpoint_url),
            reason: "selected healthy cloud node matching capacity".to_owned(),
        },
        None => FleetPlacementDecision {
            target: OverflowTarget::Local,
            selected_node_id: None,
            selected_endpoint: None,
            reason: "scheduled locally".to_owned(),
        },
    };
    state.fleet_plan_requests.push(req);
    ok_json(200, &decision)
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

async fn run_cli(argv: &[&str], out_cfg: OutputConfig) -> sahasra_cli::CommandOutcome {
    let cli = Cli::try_parse_from(argv).unwrap();
    sahasra_cli::execute(cli, out_cfg).await.unwrap()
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

fn assert_parse_dag_engines_isolation_audit_api() {
    let dag_resume =
        Cli::try_parse_from(["sahasra", "dag", "resume", "dag-77", "--concurrency", "4"]).unwrap();
    assert!(matches!(
        dag_resume.command,
        Command::Dag(DagArgs {
            command: DagCommand::Resume {
                ref run_id,
                concurrency: Some(4),
            },
        }) if run_id == "dag-77"
    ));

    let engines = Cli::try_parse_from(["sahasra", "--json", "engines"]).unwrap();
    assert!(engines.json && matches!(engines.command, Command::Engines));

    let iso = Cli::try_parse_from(["sahasra", "enclave", "isolation", "prod"]).unwrap();
    assert!(matches!(
        iso.command,
        Command::Enclave(EnclaveArgs {
            command: EnclaveCommand::Isolation { ref name },
        }) if name == "prod"
    ));

    let audit = Cli::try_parse_from([
        "sahasra",
        "audit",
        "export",
        "--format",
        "csv",
        "--enclave",
        "sec",
        "--limit",
        "10",
        "--out",
        "/tmp/audit.csv",
    ])
    .unwrap();
    assert!(matches!(
        audit.command,
        Command::Audit(AuditArgs {
            command: AuditCommand::Export {
                format: CliAuditFormat::Csv,
                enclave: Some(ref e),
                limit: Some(10),
                out: Some(_),
            },
        }) if e == "sec"
    ));

    let api = Cli::try_parse_from([
        "sahasra",
        "api",
        "post",
        "https://api.example.com/graphql",
        "-H",
        "X-Trace: 1",
        "--json-body",
        r#"{"k":1}"#,
        "--graphql",
        "query { ping }",
        "--graphql-vars",
        r#"{"v":2}"#,
    ])
    .unwrap();
    assert!(matches!(
        api.command,
        Command::Api(ApiArgs {
            method: CliApiHttpMethod::Post,
            ref url,
            ..
        }) if url == "https://api.example.com/graphql"
    ));
}

fn assert_parse_desktop_and_license() {
    for argv in [
        &[
            "sahasra",
            "desktop",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
            "list-windows",
        ][..],
        &[
            "sahasra",
            "desktop",
            "focus",
            "Safari",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
        ][..],
        &[
            "sahasra", "desktop", "click", "-10", "-20", "--button", "right", "--mock",
        ][..],
        &["sahasra", "desktop", "type", "hello", "--approved"][..],
        &["sahasra", "desktop", "key", "s", "--modifiers", "cmd,shift"][..],
        &[
            "sahasra",
            "desktop",
            "read-accessibility-tree",
            "Finder",
            "--max-depth",
            "4",
        ][..],
        &["sahasra", "desktop", "axtree", "Finder", "--max-depth", "2"][..],
    ] {
        let parsed = Cli::try_parse_from(argv).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Desktop(DesktopArgs { .. })
        ));
    }

    let ax = Cli::try_parse_from(["sahasra", "desktop", "axtree", "Finder"]).unwrap();
    assert!(matches!(
        ax.command,
        Command::Desktop(DesktopArgs {
            command: DesktopCommand::ReadAccessibilityTree {
                ref app_name,
                max_depth: 3,
            },
            ..
        }) if app_name == "Finder"
    ));

    for argv in [
        &["sahasra", "license", "status"][..],
        &["sahasra", "license", "activate", "SAHASRA-LIC-V1.k"][..],
        &["sahasra", "license", "verify", "/tmp/dev.key"][..],
    ] {
        let parsed = Cli::try_parse_from(argv).unwrap();
        assert!(matches!(
            parsed.command,
            Command::License(LicenseArgs { .. })
        ));
    }
    let issue_dev = Cli::try_parse_from([
        "sahasra",
        "license",
        "issue-dev",
        "--edition",
        "cloud-hybrid",
        "--holder",
        "qa@sahasra.dev",
        "--seats",
        "4",
        "--days",
        "45",
        "--out",
        "/tmp/dev.key",
    ])
    .unwrap();
    assert!(matches!(
        issue_dev.command,
        Command::License(LicenseArgs {
            command: LicenseCommand::IssueDev {
                edition: CliEdition::CloudHybrid,
                ref holder,
                seats: 4,
                days: 45,
                out: Some(_),
            },
        }) if holder == "qa@sahasra.dev"
    ));
    assert_eq!(Edition::from(CliEdition::CloudHybrid), Edition::CloudHybrid);
}

fn assert_parse_fleet_and_rbac() {
    let add = Cli::try_parse_from([
        "sahasra",
        "fleet",
        "add",
        "--node-id",
        "n1",
        "--region",
        "us-east-1",
        "--endpoint",
        "https://n1.cloud",
        "--total-ram-mb",
        "8192",
        "--max-hands",
        "16",
        "--engines",
        "chromium,obscura",
        "--health",
        "healthy",
        "--label",
        "tier=gpu",
    ])
    .unwrap();
    assert!(matches!(
        add.command,
        Command::Fleet(FleetArgs {
            command: FleetCommand::Add(ref a),
        }) if a.node_id == "n1"
            && a.engines == vec![CliBrowserEngine::Chromium, CliBrowserEngine::Obscura]
            && a.health == Some(CliCloudNodeHealth::Healthy)
    ));
    let plan = Cli::try_parse_from([
        "sahasra",
        "fleet",
        "plan",
        "--enclave",
        "dev",
        "--estimated-ram-mb",
        "512",
        "--mode",
        "cloud-on-pressure",
        "--preferred-region",
        "us-east-1",
    ])
    .unwrap();
    assert!(matches!(
        plan.command,
        Command::Fleet(FleetArgs {
            command: FleetCommand::Plan(ref p),
        }) if p.mode == Some(CliOverflowMode::CloudOnPressure)
    ));
    assert!(matches!(
        Cli::try_parse_from(["sahasra", "fleet", "list"])
            .unwrap()
            .command,
        Command::Fleet(FleetArgs {
            command: FleetCommand::List,
        })
    ));
    assert!(matches!(
        Cli::try_parse_from(["sahasra", "fleet", "remove", "n1"])
            .unwrap()
            .command,
        Command::Fleet(FleetArgs {
            command: FleetCommand::Remove { ref node_id },
        }) if node_id == "n1"
    ));

    assert!(matches!(
        Cli::try_parse_from(["sahasra", "rbac", "status"])
            .unwrap()
            .command,
        Command::Rbac(RbacArgs {
            command: RbacCommand::Status,
        })
    ));
    let mint = Cli::try_parse_from([
        "sahasra",
        "rbac",
        "mint",
        "--principal",
        "ci-bot",
        "--role",
        "admin",
        "--enclaves",
        "dev,ops",
        "--ttl-secs",
        "3600",
    ])
    .unwrap();
    assert!(matches!(
        mint.command,
        Command::Rbac(RbacArgs {
            command: RbacCommand::Mint(ref m),
        }) if m.principal == "ci-bot" && m.role == CliRbacRole::Admin
    ));
}

#[test]
fn cli_debug_assert_and_parses_all_phase7_commands() {
    Cli::command().debug_assert();
    assert_parse_dag_engines_isolation_audit_api();
    assert_parse_desktop_and_license();
    assert_parse_fleet_and_rbac();
}

async fn assert_engines_and_isolation(sock: &str, out_human: OutputConfig, out_json: OutputConfig) {
    let eng_human = run_cli(&["sahasra", "--socket", sock, "engines"], out_human).await;
    assert_eq!(eng_human.exit_code, EXIT_OK);
    assert!(
        eng_human
            .stdout
            .contains("Sahasra Engine Matrix (macos/aarch64)")
    );
    assert!(eng_human.stdout.contains("native_http_eco"));
    assert!(eng_human.stdout.contains("lightpanda"));

    let eng_json = run_cli(
        &["sahasra", "--socket", sock, "--json", "engines"],
        out_json,
    )
    .await;
    let matrix = serde_json::from_str::<ApiEnvelope<EngineMatrixReport>>(&eng_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(matrix.entries.len(), 3);
    assert_eq!(matrix.default_full_engine, "chromium");

    let iso_human = run_cli(
        &["sahasra", "--socket", sock, "enclave", "isolation", "prod"],
        out_human,
    )
    .await;
    assert_eq!(iso_human.exit_code, EXIT_OK);
    assert!(
        iso_human
            .stdout
            .contains("enclave prod isolation (l3_linux)")
    );
    assert!(iso_human.stdout.contains("nftables_table   : sahasra_prod"));

    let iso_json = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "enclave",
            "isolation",
            "prod",
        ],
        out_json,
    )
    .await;
    let iso_report = serde_json::from_str::<ApiEnvelope<EnclaveIsolationReport>>(&iso_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(iso_report.enclave, "prod");
    assert!(iso_report.host_capabilities.kernel_enforcement_ready);
}

#[tokio::test]
async fn cli_dag_resume_engines_and_enclave_isolation_over_uds() {
    let server = MockUdsServer::start("core7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let resume_human = run_cli(
        &["sahasra", "--socket", &sock, "dag", "resume", "dag-42"],
        out_human,
    )
    .await;
    assert_eq!(resume_human.exit_code, EXIT_OK);
    assert!(
        resume_human
            .stdout
            .contains("dag run dag-42 (workflow: resumed-pipeline)")
    );
    assert!(resume_human.stdout.contains("state    : completed"));

    let resume_json = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "dag",
            "resume",
            "dag-42",
            "--concurrency",
            "6",
        ],
        out_json,
    )
    .await;
    assert_eq!(resume_json.exit_code, EXIT_OK);
    let resumed = serde_json::from_str::<ApiEnvelope<DagRunSummary>>(&resume_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(resumed.run_id, "dag-42");
    assert_eq!(resumed.completed_nodes, 2);

    let bad_resume = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "dag",
        "resume",
        "dag-42",
        "--concurrency",
        "0",
    ])
    .unwrap();
    assert_eq!(
        sahasra_cli::execute(bad_resume, out_json)
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );

    assert_engines_and_isolation(&sock, out_human, out_json).await;

    let st = server.state.lock().await;
    assert_eq!(
        st.dag_resumes,
        vec![
            ("dag-42".to_owned(), DagResumeRequest { concurrency: None }),
            (
                "dag-42".to_owned(),
                DagResumeRequest {
                    concurrency: Some(6)
                }
            ),
        ]
    );
    let targets: Vec<&str> = st.requests.iter().map(|r| r.target.as_str()).collect();
    assert!(targets.contains(&"/v1/dags/runs/dag-42/resume"));
    assert!(targets.contains(&"/v1/engines"));
    assert!(targets.contains(&"/v1/enclaves/prod/isolation"));
}

#[tokio::test]
async fn cli_audit_export_jsonl_csv_and_out_file_over_uds() {
    let server = MockUdsServer::start("audit7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    // JSONL export (human)
    let jsonl_res = run_cli(
        &["sahasra", "--socket", &sock, "audit", "export"],
        out_human,
    )
    .await;
    assert_eq!(jsonl_res.exit_code, EXIT_OK);
    assert!(
        jsonl_res
            .stdout
            .contains("format=jsonl, count=2, chain_valid=true")
    );
    assert!(jsonl_res.stdout.contains(r#""action":"api_invoke""#));

    // CSV export with `--enclave`, `--limit`, and `--out` file persistence (`--json`)
    let export_file = server.dir_path().join("exports").join("audit.csv");
    let export_str = export_file.to_str().unwrap();
    let csv_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "audit",
            "export",
            "--format",
            "csv",
            "--enclave",
            "team/a b",
            "--limit",
            "25",
            "--out",
            export_str,
        ],
        out_json,
    )
    .await;
    assert_eq!(csv_res.exit_code, EXIT_OK);
    let csv_data = serde_json::from_str::<ApiEnvelope<AuditExportResponse>>(&csv_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(csv_data.format, "csv");
    assert!(csv_data.chain_valid);
    assert!(export_file.is_file());
    let disk_content = std::fs::read_to_string(&export_file).unwrap();
    assert_eq!(disk_content, csv_data.content);
    assert!(disk_content.starts_with("seq,enclave,action\n"));

    // `--limit 0` fails with exit code 2
    let bad_limit = Cli::try_parse_from([
        "sahasra", "--socket", &sock, "audit", "export", "--limit", "0",
    ])
    .unwrap();
    assert_eq!(
        sahasra_cli::execute(bad_limit, out_json)
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );

    let st = server.state.lock().await;
    assert_eq!(
        st.audit_queries,
        vec![
            "format=jsonl".to_owned(),
            "format=csv&enclave=team%2Fa%20b&limit=25".to_owned(),
        ]
    );
}

async fn assert_api_validation_and_mcp_hand(
    server: &MockUdsServer,
    sock: &str,
    out_json: OutputConfig,
) {
    for bad_argv in [
        &[
            "sahasra",
            "--socket",
            sock,
            "api",
            "GET",
            "https://x.io",
            "-H",
            "MissingColon",
        ][..],
        &[
            "sahasra",
            "--socket",
            sock,
            "api",
            "POST",
            "https://x.io",
            "--body",
            "{bad",
        ][..],
    ] {
        let cli = Cli::try_parse_from(bad_argv).unwrap();
        assert_eq!(
            sahasra_cli::execute(cli, out_json)
                .await
                .unwrap_err()
                .exit_code(),
            EXIT_USAGE_OR_CONFIG
        );
    }

    let client = server.client();
    let mcp_req = CallMcpHandRequest {
        enclave: Some("dev".to_owned()),
        hand_id: Some("mcp-h1".to_owned()),
        server_command: Some("npx".to_owned()),
        server_args: vec![
            "-y".to_owned(),
            "@modelcontextprotocol/server-memory".to_owned(),
        ],
        allowed_tools: vec!["read_graph".to_owned()],
        mock: Some(true),
        tool_name: "read_graph".to_owned(),
        arguments: Some(json!({ "limit": 5 })),
    };
    let mcp_resp = client.call_mcp_hand(&mcp_req).await.unwrap();
    assert_eq!(mcp_resp.hand_id, "mcp-h1");
    assert_eq!(mcp_resp.tool_name, "read_graph");
    assert!(!mcp_resp.is_error);
    assert_eq!(mcp_resp.content["mock"], true);
    assert_eq!(mcp_resp.content["arguments"]["limit"], 5);
    assert_eq!(server.state.lock().await.mcp_hand_requests, vec![mcp_req]);
}

#[tokio::test]
async fn cli_api_invoke_rest_and_graphql_plus_mcp_hand_client_over_uds() {
    let server = MockUdsServer::start("api7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let rest_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "api",
            "POST",
            "https://api.example.com/v1/items",
            "--enclave",
            "dev",
            "--hand-id",
            "api-1",
            "-H",
            "Authorization: Bearer tok123",
            "-H",
            "X-Trace: abc",
            "--body",
            r#"{"name":"widget","qty":3}"#,
            "--timeout-ms",
            "3000",
            "--max-response-bytes",
            "4096",
        ],
        out_json,
    )
    .await;
    assert_eq!(rest_res.exit_code, EXIT_OK);
    let rest_data = serde_json::from_str::<ApiEnvelope<ApiResponseResult>>(&rest_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(rest_data.method, ApiHttpMethod::Post);
    assert_eq!(rest_data.status_code, 200);
    assert_eq!(rest_data.enclave, "dev");
    assert_eq!(rest_data.hand_id, "api-1");
    assert_eq!(rest_data.body_json.as_ref().unwrap()["echo_body"]["qty"], 3);

    let gql_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "api",
            "post",
            "https://api.example.com/graphql",
            "--enclave",
            "corp",
            "--graphql",
            "query($id: ID!) { node(id: $id) { id } }",
            "--graphql-vars",
            r#"{"id":"42"}"#,
        ],
        out_human,
    )
    .await;
    assert_eq!(gql_res.exit_code, EXIT_OK);
    assert!(
        gql_res
            .stdout
            .contains("POST https://api.example.com/graphql -> HTTP 200")
    );
    assert!(gql_res.stdout.contains("enclave   : corp"));
    assert!(gql_res.stdout.contains("echo_graphql_query"));

    assert_api_validation_and_mcp_hand(&server, &sock, out_json).await;

    let st = server.state.lock().await;
    assert_eq!(st.api_requests.len(), 2);
    assert_eq!(
        st.api_requests[0]
            .request
            .headers
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer tok123")
    );
    assert_eq!(st.api_requests[0].request.timeout_ms, Some(3000));
    assert_eq!(st.api_requests[0].request.max_response_bytes, Some(4096));
    assert_eq!(
        st.api_requests[1].request.graphql_query.as_deref(),
        Some("query($id: ID!) { node(id: $id) { id } }")
    );
}

async fn run_desktop_input_cmds(sock: &str, out_json: OutputConfig, out_human: OutputConfig) {
    let click_res = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "desktop",
            "click",
            "-120",
            "45",
            "--button",
            "right",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
        ],
        out_json,
    )
    .await;
    assert_eq!(click_res.exit_code, EXIT_OK);

    let type_res = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "desktop",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
            "type",
            "hello sahasra",
        ],
        out_human,
    )
    .await;
    assert!(type_res.stdout.contains("desktop type_text [ok]"));

    let key_res = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "desktop",
            "key",
            "s",
            "--modifiers",
            "cmd,shift",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
        ],
        out_json,
    )
    .await;
    assert_eq!(key_res.exit_code, EXIT_OK);
}

async fn run_desktop_axtree_cmds(sock: &str, out_json: OutputConfig, out_human: OutputConfig) {
    let ax_alias_res = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "desktop",
            "axtree",
            "Finder",
            "--max-depth",
            "4",
            "--enclave",
            "ops",
            "--mock",
        ],
        out_json,
    )
    .await;
    let ax_data = serde_json::from_str::<ApiEnvelope<DesktopActionResult>>(&ax_alias_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(ax_data.action_kind, "read_accessibility_tree");

    let ax_full_res = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "desktop",
            "--enclave",
            "ops",
            "--mock",
            "read-accessibility-tree",
            "Safari",
            "--max-depth",
            "2",
        ],
        out_human,
    )
    .await;
    assert!(
        ax_full_res
            .stdout
            .contains("read axtree for Safari depth=2")
    );
}

fn assert_recorded_desktop_actions(reqs: &[DesktopActionRequest]) {
    assert_eq!(reqs.len(), 7);
    assert_eq!(reqs[0].enclave.as_deref(), Some("ops"));
    assert_eq!(reqs[0].hand_id.as_deref(), Some("d1"));
    assert_eq!(reqs[0].approved, Some(true));
    assert_eq!(reqs[0].use_mock, Some(true));
    assert_eq!(reqs[0].action, DesktopAction::ListWindows);
    assert_eq!(
        reqs[1].action,
        DesktopAction::FocusWindow {
            app_name: "Safari".to_owned(),
        }
    );
    assert_eq!(
        reqs[2].action,
        DesktopAction::Click {
            x: -120,
            y: 45,
            button: "right".to_owned(),
        }
    );
    assert_eq!(
        reqs[3].action,
        DesktopAction::TypeText {
            text: "hello sahasra".to_owned(),
        }
    );
    assert_eq!(
        reqs[4].action,
        DesktopAction::PressKey {
            key: "s".to_owned(),
            modifiers: vec!["cmd".to_owned(), "shift".to_owned()],
        }
    );
    assert_eq!(
        reqs[5].action,
        DesktopAction::ReadAccessibilityTree {
            app_name: "Finder".to_owned(),
            max_depth: 4,
        }
    );
    assert_eq!(
        reqs[6].action,
        DesktopAction::ReadAccessibilityTree {
            app_name: "Safari".to_owned(),
            max_depth: 2,
        }
    );
}

#[tokio::test]
async fn cli_desktop_all_actions_with_flags_before_and_after_subcommand() {
    let server = MockUdsServer::start("desk7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let list_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "desktop",
            "--enclave",
            "ops",
            "--hand-id",
            "d1",
            "--approved",
            "--mock",
            "list-windows",
        ],
        out_human,
    )
    .await;
    assert_eq!(list_res.exit_code, EXIT_OK);
    assert!(
        list_res
            .stdout
            .contains("desktop list_windows [ok] (hand=d1, 6ms)")
    );
    assert!(
        list_res
            .stdout
            .contains("win-1 (Finder) \"Desktop\" (10,20 1280x800) [focused]")
    );

    let focus_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "desktop",
            "focus",
            "Safari",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
        ],
        out_json,
    )
    .await;
    let focus_data = serde_json::from_str::<ApiEnvelope<DesktopActionResult>>(&focus_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(focus_data.action_kind, "focus_window");

    run_desktop_input_cmds(&sock, out_json, out_human).await;
    run_desktop_axtree_cmds(&sock, out_json, out_human).await;

    let st = server.state.lock().await;
    assert_recorded_desktop_actions(&st.desktop_requests);
}

#[tokio::test]
async fn cli_license_daemon_status_activate_verify_and_file_loading() {
    let server = MockUdsServer::start("lic7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    // 1. `GET /v1/license`
    let status_res = run_cli(
        &["sahasra", "--socket", &sock, "--json", "license", "status"],
        out_json,
    )
    .await;
    assert_eq!(status_res.exit_code, EXIT_OK);
    let initial = serde_json::from_str::<ApiEnvelope<LicenseStatusResponse>>(&status_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(initial.edition, Edition::Community);

    // 2. Write a license key file on disk and test file-path loading for `activate` and `verify`
    let lic_file = server.dir_path().join("pro.key");
    let file_key_text = "SAHASRA-LIC-V1.valid.payload.sig";
    std::fs::write(&lic_file, format!("  {file_key_text}\n")).unwrap();
    let lic_file_str = lic_file.to_str().unwrap();

    let act_res = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "license",
            "activate",
            lic_file_str,
        ],
        out_json,
    )
    .await;
    assert_eq!(act_res.exit_code, EXIT_OK);
    let activated = serde_json::from_str::<ApiEnvelope<LicenseStatusResponse>>(&act_res.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(activated.edition, Edition::Pro);
    assert_eq!(activated.seats, 3);

    let status_after = run_cli(
        &["sahasra", "--socket", &sock, "license", "status"],
        out_human,
    )
    .await;
    assert!(status_after.stdout.contains("edition           : Pro"));

    // 3. `POST /v1/license/verify` valid (from file path) -> EXIT_OK
    let verify_ok = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "license",
            "verify",
            lic_file_str,
        ],
        out_json,
    )
    .await;
    assert_eq!(verify_ok.exit_code, EXIT_OK);
    let ok_data = serde_json::from_str::<ApiEnvelope<LicenseVerifyResponse>>(&verify_ok.stdout)
        .unwrap()
        .data
        .unwrap();
    assert!(ok_data.valid);
    assert_eq!(ok_data.edition, Some(Edition::Pro));

    // 4. `POST /v1/license/verify` invalid (inline string) -> EXIT_USAGE_OR_CONFIG
    let verify_bad = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "license",
            "verify",
            "SAHASRA-LIC-V1.bad.key.sig",
        ],
        out_human,
    )
    .await;
    assert_eq!(verify_bad.exit_code, EXIT_USAGE_OR_CONFIG);
    assert!(verify_bad.stdout.contains("valid            : false"));
    assert!(verify_bad.stdout.contains("invalid Ed25519 signature"));

    let st = server.state.lock().await;
    assert_eq!(st.activated_keys, vec![file_key_text.to_owned()]);
    assert_eq!(
        st.verified_keys,
        vec![
            file_key_text.to_owned(),
            "SAHASRA-LIC-V1.bad.key.sig".to_owned(),
        ]
    );
}

#[tokio::test]
async fn cli_license_issue_dev_offline_and_verifies_with_keyring() {
    let temp = TempSocketDir::new("devlic");
    let out_key = temp.dir_path().join("nested").join("dev.key");
    let out_pub = PathBuf::from(format!("{}.pub", out_key.display()));
    let out_key_str = out_key.to_str().unwrap();
    let missing_sock = "/tmp/sh7-offline-definitely-missing.sock";

    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    // 1. `--json` envelope output + `--out` persistence with NO running daemon
    let res_json = run_cli(
        &[
            "sahasra",
            "--socket",
            missing_sock,
            "--json",
            "license",
            "issue-dev",
            "--edition",
            "pro",
            "--holder",
            "qa@sahasra.dev",
            "--seats",
            "3",
            "--days",
            "45",
            "--out",
            out_key_str,
        ],
        out_json,
    )
    .await;
    assert_eq!(res_json.exit_code, EXIT_OK);
    let env: ApiEnvelope<IssuedDevLicense> = serde_json::from_str(&res_json.stdout).unwrap();
    assert!(env.ok);
    let issued = env.data.unwrap();
    assert_eq!(issued.edition, Edition::Pro);
    assert_eq!(issued.holder, "qa@sahasra.dev");
    assert_eq!(issued.seats, 3);
    assert!(issued.license_key.starts_with(LICENSE_TEXT_PREFIX));
    assert_eq!(issued.output_path.as_deref(), Some(out_key_str));
    assert_eq!(
        issued.verifying_key_path.as_deref(),
        Some(out_pub.to_string_lossy().as_ref())
    );
    assert!(out_key.is_file());
    assert!(out_pub.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&out_key).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Cryptographically verify the on-disk license text + `.pub` verifying key using LicenseKeyRing
    let disk_lic = std::fs::read_to_string(&out_key).unwrap();
    let disk_pub = std::fs::read_to_string(&out_pub).unwrap();
    assert_eq!(disk_lic.trim(), issued.license_key);
    assert_eq!(disk_pub.trim(), issued.verifying_key_b64);

    let mut ring = LicenseKeyRing::new();
    ring.register_key_b64(&issued.key_id, disk_pub.trim())
        .unwrap();
    let claims = ring.verify_text(disk_lic.trim(), issued.issued_at).unwrap();
    assert_eq!(claims.license_id, issued.license_id);
    assert_eq!(claims.edition, Edition::Pro);
    assert_eq!(claims.holder, "qa@sahasra.dev");
    assert_eq!(claims.seats, 3);
    assert_eq!(claims.major_version_cap, Some(1));

    // 2. Human output with no `--socket` and no `--out`
    let res_human = run_cli(
        &[
            "sahasra",
            "license",
            "issue-dev",
            "--edition",
            "team",
            "--holder",
            "team@sahasra.dev",
            "--seats",
            "5",
            "--days",
            "15",
        ],
        out_human,
    )
    .await;
    assert_eq!(res_human.exit_code, EXIT_OK);
    assert!(res_human.stdout.contains("Issued offline dev license"));
    assert!(res_human.stdout.contains("edition            : Team"));
    assert!(
        res_human
            .stdout
            .contains("holder             : team@sahasra.dev")
    );
    assert!(res_human.stdout.contains(LICENSE_TEXT_PREFIX));
}

#[tokio::test]
async fn cli_rbac_status_and_mint_over_uds() {
    let server = MockUdsServer::start("rbac7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let status0 = run_cli(&["sahasra", "--socket", &sock, "rbac", "status"], out_human).await;
    assert_eq!(status0.exit_code, EXIT_OK);
    assert!(status0.stdout.contains("enabled           : true"));
    assert!(status0.stdout.contains("token_count       : 0"));

    let mint_json = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "rbac",
            "mint",
            "--principal",
            "ci-bot",
            "--role",
            "admin",
            "--enclaves",
            "dev,staging",
            "--ttl-secs",
            "3600",
        ],
        out_json,
    )
    .await;
    assert_eq!(mint_json.exit_code, EXIT_OK);
    let minted = serde_json::from_str::<ApiEnvelope<MintTokenResponse>>(&mint_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(minted.token_id, "tok_001");
    assert_eq!(minted.principal, "ci-bot");
    assert_eq!(minted.role, RbacRole::Admin);
    assert_eq!(minted.expires_at.as_deref(), Some("+3600s"));

    let mint_human = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "rbac",
            "mint",
            "--principal",
            "viewer-1",
            "--role",
            "viewer",
        ],
        out_human,
    )
    .await;
    assert!(mint_human.stdout.contains("Minted RBAC API token tok_002"));
    assert!(mint_human.stdout.contains("role       : viewer"));

    let status_after = run_cli(
        &["sahasra", "--socket", &sock, "--json", "rbac", "status"],
        out_json,
    )
    .await;
    let st_data = serde_json::from_str::<ApiEnvelope<RbacStatusResponse>>(&status_after.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(st_data.token_count, 2);

    // `--ttl-secs 0` fails locally with EXIT_USAGE_OR_CONFIG
    let bad_ttl = Cli::try_parse_from([
        "sahasra",
        "--socket",
        &sock,
        "rbac",
        "mint",
        "--principal",
        "x",
        "--ttl-secs",
        "0",
    ])
    .unwrap();
    assert_eq!(
        sahasra_cli::execute(bad_ttl, out_json)
            .await
            .unwrap_err()
            .exit_code(),
        EXIT_USAGE_OR_CONFIG
    );

    let st = server.state.lock().await;
    assert_eq!(st.mint_requests.len(), 2);
    assert_eq!(st.mint_requests[0].allowed_enclaves, vec!["dev", "staging"]);
    assert_eq!(st.mint_requests[0].ttl_secs, Some(3600));
}

async fn assert_fleet_plan_and_remove(sock: &str, out_json: OutputConfig, out_human: OutputConfig) {
    let plan_json = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "fleet",
            "plan",
            "--enclave",
            "scrape",
            "--estimated-ram-mb",
            "512",
            "--mode",
            "cloud-on-pressure",
            "--preferred-region",
            "us-east-1",
        ],
        out_json,
    )
    .await;
    let decision = serde_json::from_str::<ApiEnvelope<FleetPlacementDecision>>(&plan_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(decision.target, OverflowTarget::Cloud);
    assert_eq!(decision.selected_node_id.as_deref(), Some("node-us-1"));

    let plan_human = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "fleet",
            "plan",
            "--mode",
            "local-only",
        ],
        out_human,
    )
    .await;
    assert!(plan_human.stdout.contains("target   : local"));

    let rem1 = run_cli(
        &[
            "sahasra",
            "--socket",
            sock,
            "--json",
            "fleet",
            "remove",
            "node-us-1",
        ],
        out_json,
    )
    .await;
    let rem1_data = serde_json::from_str::<ApiEnvelope<RemoveFleetNodeResponse>>(&rem1.stdout)
        .unwrap()
        .data
        .unwrap();
    assert!(rem1_data.removed);

    let rem2 = run_cli(
        &["sahasra", "--socket", sock, "fleet", "remove", "node-us-1"],
        out_human,
    )
    .await;
    assert!(
        rem2.stdout
            .contains("fleet node node-us-1 was not registered")
    );
}

#[tokio::test]
async fn cli_fleet_list_add_plan_and_remove_over_uds() {
    let server = MockUdsServer::start("fleet7");
    let sock = server.socket_str();
    let out_json = OutputConfig::new(true, false, true);
    let out_human = OutputConfig::new(false, false, true);

    let empty_list = run_cli(&["sahasra", "--socket", &sock, "fleet", "list"], out_human).await;
    assert!(empty_list.stdout.contains("No fleet nodes registered."));

    let add_json = run_cli(
        &[
            "sahasra",
            "--socket",
            &sock,
            "--json",
            "fleet",
            "add",
            "--node-id",
            "node-us-1",
            "--region",
            "us-east-1",
            "--endpoint",
            "https://node1.sahasra.cloud",
            "--total-ram-mb",
            "16384",
            "--used-ram-mb",
            "2048",
            "--active-hands",
            "3",
            "--max-hands",
            "32",
            "--engines",
            "chromium,obscura",
            "--health",
            "healthy",
            "--label",
            "tier=gpu",
            "--label",
            "az=1a",
        ],
        out_json,
    )
    .await;
    assert_eq!(add_json.exit_code, EXIT_OK);
    let node = serde_json::from_str::<ApiEnvelope<CloudNodeSpec>>(&add_json.stdout)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(node.node_id, "node-us-1");
    assert_eq!(node.labels.get("tier").map(String::as_str), Some("gpu"));

    let list_human = run_cli(&["sahasra", "--socket", &sock, "fleet", "list"], out_human).await;
    assert!(list_human.stdout.contains("node-us-1"));
    assert!(list_human.stdout.contains("3/32"));

    assert_fleet_plan_and_remove(&sock, out_json, out_human).await;
}

fn parse_mcp_text_json(resp: &Value) -> Value {
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn build_phase7_mcp_frames() -> Vec<Value> {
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
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        mcp_call(3, "sahasra_engines_matrix", &json!({})),
        mcp_call(
            4,
            "sahasra_audit_export",
            &json!({ "format": "csv", "enclave": "research", "limit": 10 }),
        ),
        mcp_call(
            5,
            "sahasra_api_invoke",
            &json!({
                "enclave": "research",
                "hand_id": "api-mcp-1",
                "method": "POST",
                "url": "https://api.example.com/v1/echo",
                "headers": { "X-Agent": "mcp" },
                "body": { "hello": "world" },
                "timeout_ms": 2000,
                "max_response_bytes": 4096
            }),
        ),
        mcp_call(6, "sahasra_fleet_status", &json!({})),
    ]
}

#[tokio::test]
async fn mcp_phase7_all_18_tools_list_and_live_calls_over_uds() {
    let server = MockUdsServer::start("mcp7");
    server
        .state
        .lock()
        .await
        .seed_fleet_node("node-eu-1", "eu-west-1");
    let client = server.client();

    let responses =
        run_mcp_session(&build_phase7_mcp_frames(), McpConfig::default(), &client).await;
    assert_eq!(responses.len(), 6);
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

    assert_eq!(
        parse_mcp_text_json(&responses[2])["entries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let audit_payload = parse_mcp_text_json(&responses[3]);
    assert_eq!(audit_payload["format"], "csv");
    assert_eq!(audit_payload["chain_valid"], true);

    let api_payload = parse_mcp_text_json(&responses[4]);
    assert_eq!(api_payload["hand_id"], "api-mcp-1");
    assert_eq!(api_payload["body_json"]["echo_body"]["hello"], "world");

    let fleet_payload = parse_mcp_text_json(&responses[5]);
    assert_eq!(fleet_payload["total_nodes"], 1);
    assert_eq!(fleet_payload["nodes"][0]["node_id"], "node-eu-1");

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 4);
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
async fn mcp_phase7_enforces_read_only_mode() {
    let server = MockUdsServer::start("mcpro7");
    let client = server.client();
    let ro_cfg = McpConfig {
        enclave_allow: Vec::new(),
        read_only: true,
        client_name: Some("codex".to_owned()),
        ..McpConfig::default()
    };

    let responses = run_mcp_session(
        &[
            mcp_call(1, "sahasra_engines_matrix", &json!({})),
            mcp_call(2, "sahasra_audit_export", &json!({ "format": "jsonl" })),
            mcp_call(3, "sahasra_fleet_status", &json!({})),
            mcp_call(
                4,
                "sahasra_api_invoke",
                &json!({ "url": "https://api.example.com/v1/write", "method": "POST" }),
            ),
        ],
        ro_cfg,
        &client,
    )
    .await;

    assert_eq!(responses.len(), 4);
    for allowed in &responses[0..3] {
        assert_eq!(
            allowed["result"]["isError"], false,
            "read-only tool should be allowed: {allowed}"
        );
    }

    assert_eq!(responses[3]["result"]["isError"], true);
    let blocked_payload: Value = serde_json::from_str(
        responses[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(blocked_payload["code"], "POLICY_FORBIDDEN");

    let st = server.state.lock().await;
    assert_eq!(st.requests.len(), 3);
    assert!(!st.requests.iter().any(|r| r.method == "POST"));
}

#[tokio::test]
async fn mcp_phase7_enforces_enclave_allowlist() {
    let server = MockUdsServer::start("mcpenc7");
    let client = server.client();
    let allow_cfg = McpConfig {
        enclave_allow: vec!["research".to_owned()],
        read_only: false,
        client_name: Some("codex".to_owned()),
        ..McpConfig::default()
    };

    let blocked = run_mcp_session(
        &[
            mcp_call(
                1,
                "sahasra_api_invoke",
                &json!({ "enclave": "prod", "url": "https://api.example.com/v1" }),
            ),
            mcp_call(
                2,
                "sahasra_api_invoke",
                &json!({ "url": "https://api.example.com/v1" }),
            ),
            mcp_call(
                3,
                "sahasra_audit_export",
                &json!({ "enclave": "prod", "format": "jsonl" }),
            ),
            mcp_call(4, "sahasra_audit_export", &json!({ "format": "jsonl" })),
        ],
        allow_cfg.clone(),
        &client,
    )
    .await;
    assert_eq!(blocked.len(), 4);
    for resp in &blocked {
        assert_eq!(resp["result"]["isError"], true);
        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["code"], "POLICY_FORBIDDEN");
    }
    assert!(server.state.lock().await.requests.is_empty());

    let allowed = run_mcp_session(
        &[
            mcp_call(
                10,
                "sahasra_api_invoke",
                &json!({ "enclave": "research", "url": "https://api.example.com/v1" }),
            ),
            mcp_call(
                11,
                "sahasra_audit_export",
                &json!({ "enclave": "research", "format": "jsonl" }),
            ),
        ],
        allow_cfg,
        &client,
    )
    .await;
    assert_eq!(allowed.len(), 2);
    for resp in &allowed {
        assert_eq!(resp["result"]["isError"], false, "unexpected error: {resp}");
    }
    assert_eq!(server.state.lock().await.requests.len(), 2);
}
