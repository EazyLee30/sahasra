//! Phase 5 & Phase 7 integration tests exercising all four newly wired `sahasra-runtime`
//! modules strictly through top-level `sahasra_runtime::*` re-exports:
//! - [`ApiHand`] (real local HTTP/1.1 REST + GraphQL + bounded streaming + fail-closed [`DomainFilter`])
//! - [`McpHand`] ([`MockMcpTransport`] + fail-closed allowlist + `HumanOnly` + `#[cfg(unix)]` [`StdioMcpTransport`])
//! - [`DesktopHand`] ([`MockDesktopBackend`] + `Supervised`/`HumanOnly` gates + [`OsDesktopBackend`] safety defaults)
//! - [`probe_engine_matrix_with`] (Phase 5 Multi-Engine Capability Matrix probing and JSON round-trip)

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sahasra_core::{
    BrowserEngine, CallerSource, EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, HandId,
    SahasraError,
};
use sahasra_runtime::{
    ApiHand, ApiHttpMethod, ApiRequestSpec, DEFAULT_API_MAX_RESPONSE_BYTES, DEFAULT_API_TIMEOUT_MS,
    DEFAULT_MCP_REQUEST_TIMEOUT_MS, DesktopAction, DesktopBackend, DesktopHand, DesktopRect,
    DesktopWindowInfo, DiscoverySource, DomainFilter, EcoDiscoveryEnv, EngineMatrixReport,
    HARD_CAP_API_MAX_RESPONSE_BYTES, MAX_MCP_LINE_BYTES, McpHand, McpServerConfig, McpToolInfo,
    McpTransport, MockDesktopBackend, MockMcpTransport, NATIVE_HTTP_ECO_ENGINE_ID,
    OsDesktopBackend, probe_engine_matrix_with,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn create_fake_executable(
    dir: &Path,
    name: &str,
    executable: bool,
) -> Result<PathBuf, std::io::Error> {
    let path = dir.join(name);
    fs::write(&path, b"#!/bin/sh\nexit 0\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(path)
}

async fn read_http1_request(
    stream: &mut tokio::net::TcpStream,
) -> Result<(String, String, BTreeMap<String, String>, Vec<u8>), std::io::Error> {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "EOF while reading HTTP request headers",
            ));
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Ok((method, path, headers, body))
}

async fn spawn_local_api_server(
    expected_requests: usize,
) -> Result<(String, tokio::task::JoinHandle<()>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base_url = format!("http://{addr}");

    let handle = tokio::spawn(async move {
        for _ in 0..expected_requests {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let Ok((method, path, headers, body)) = read_http1_request(&mut stream).await else {
                continue;
            };

            let (status, content_type, resp_body) = match (method.as_str(), path.as_str()) {
                ("GET", "/v1/status") => {
                    let trace = headers
                        .get("x-enclave-trace")
                        .cloned()
                        .unwrap_or_else(|| "missing".to_owned());
                    let payload = json!({
                        "service": "sahasra",
                        "ok": true,
                        "trace": trace,
                    })
                    .to_string();
                    ("200 OK", "application/json", payload)
                }
                ("POST", "/graphql") => {
                    let ct_ok = headers
                        .get("content-type")
                        .is_some_and(|val| val.to_ascii_lowercase().contains("application/json"));
                    let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                    let query = parsed
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let enclave_var = parsed
                        .get("variables")
                        .and_then(|vars| vars.get("enclave"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let payload = json!({
                        "data": {
                            "contentTypeJson": ct_ok,
                            "queryReceived": query,
                            "enclave": enclave_var,
                        }
                    })
                    .to_string();
                    ("200 OK", "application/json", payload)
                }
                ("GET", "/large") => ("200 OK", "text/plain", "A".repeat(256)),
                _ => (
                    "404 Not Found",
                    "application/json",
                    json!({ "error": "not found" }).to_string(),
                ),
            };

            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    Ok((base_url, handle))
}

#[tokio::test]
async fn api_hand_local_http_rest_graphql_truncation_and_domain_fail_closed() -> TestResult {
    assert_eq!(DEFAULT_API_TIMEOUT_MS, 30_000);
    assert_eq!(DEFAULT_API_MAX_RESPONSE_BYTES, 2 * 1024 * 1024);
    assert_eq!(HARD_CAP_API_MAX_RESPONSE_BYTES, 8 * 1024 * 1024);

    let (base_url, server_handle) = spawn_local_api_server(3).await?;

    let mut enclave = EnclaveConfig::default_for("api-lab");
    enclave.network.allow_domains = vec!["127.0.0.1".to_owned()];
    enclave.network.deny_domains = vec!["blocked.example.com".to_owned()];

    let filter = DomainFilter::from_network(enclave.network.clone());
    assert!(filter.is_allowed("127.0.0.1", 80));
    assert!(!filter.is_allowed("blocked.example.com", 443));
    assert!(!filter.is_allowed("unlisted.example.org", 80));

    let hand = ApiHand::new(HandId::new("api-h1"), enclave);

    // 1. Real HTTP/1.1 GET with custom header and JSON body parsing
    let get_spec = ApiRequestSpec::get(format!("{base_url}/v1/status"))
        .with_header("X-Enclave-Trace", "trace-57");
    let get_res = hand.execute(&get_spec).await?;
    assert_eq!(get_res.hand_id, HandId::new("api-h1"));
    assert_eq!(get_res.enclave, "api-lab");
    assert_eq!(get_res.method, ApiHttpMethod::Get);
    assert_eq!(get_res.status_code, 200);
    assert!(!get_res.truncated);
    assert_eq!(
        get_res.body_json,
        Some(json!({
            "service": "sahasra",
            "ok": true,
            "trace": "trace-57",
        }))
    );

    // 2. Real HTTP/1.1 GraphQL POST verifying query + variables + JSON Content-Type
    let gql_spec = ApiRequestSpec::graphql(
        format!("{base_url}/graphql"),
        "query Viewer($enclave: String!) { viewer(enclave: $enclave) { ok } }",
        Some(json!({ "enclave": "api-lab" })),
    );
    let gql_res = hand.execute(&gql_spec).await?;
    assert_eq!(gql_res.status_code, 200);
    assert_eq!(gql_res.method, ApiHttpMethod::Post);
    assert!(!gql_res.truncated);
    let gql_json = gql_res
        .body_json
        .ok_or("expected parsed GraphQL JSON response")?;
    assert_eq!(gql_json["data"]["contentTypeJson"], json!(true));
    assert_eq!(gql_json["data"]["enclave"], json!("api-lab"));
    assert!(
        gql_json["data"]["queryReceived"]
            .as_str()
            .is_some_and(|query| query.contains("query Viewer"))
    );

    // 3. Bounded response body truncation
    let large_spec = ApiRequestSpec::get(format!("{base_url}/large")).with_max_response_bytes(32);
    let large_res = hand.execute(&large_spec).await?;
    assert_eq!(large_res.status_code, 200);
    assert!(large_res.truncated);
    assert_eq!(large_res.body_text.len(), 32);
    assert!(large_res.body_json.is_none());

    // 4. Fail-closed domain blocking before opening sockets or TLS checks
    let blocked_http = hand
        .execute(&ApiRequestSpec::get("http://blocked.example.com/secret"))
        .await;
    assert!(matches!(blocked_http, Err(SahasraError::NetworkBlocked(_))));

    let blocked_https = hand
        .execute(&ApiRequestSpec::get("https://unlisted.example.org/data"))
        .await;
    assert!(matches!(
        blocked_https,
        Err(SahasraError::NetworkBlocked(_))
    ));

    // 5. Scheme validation rejects non-HTTP(S) schemes cleanly
    let bad_scheme = hand
        .execute(&ApiRequestSpec::get("file:///etc/hosts"))
        .await;
    assert!(matches!(bad_scheme, Err(SahasraError::InvalidConfig(_))));

    server_handle.await?;
    Ok(())
}

#[tokio::test]
async fn mcp_hand_mock_transport_allowlist_and_human_only_enforcement() -> TestResult {
    assert_eq!(DEFAULT_MCP_REQUEST_TIMEOUT_MS, 15_000);
    assert_eq!(MAX_MCP_LINE_BYTES, 1024 * 1024);

    let transport = Arc::new(MockMcpTransport::new().with_tools([
        McpToolInfo {
            name: "query_kb".to_owned(),
            description: Some("Query internal knowledge base".to_owned()),
            input_schema: json!({ "type": "object" }),
        },
        McpToolInfo {
            name: "drop_table".to_owned(),
            description: Some("Destructive SQL tool".to_owned()),
            input_schema: json!({ "type": "object" }),
        },
    ]));
    transport.set_tool_response(
        "query_kb",
        false,
        json!([{ "type": "text", "text": "matched 3 docs" }]),
    );

    let enclave = EnclaveConfig::default_for("mcp-lab");
    let hand = McpHand::new(
        HandId::new("mcp-h1"),
        enclave,
        vec!["query_kb".to_owned()],
        Arc::clone(&transport) as Arc<dyn McpTransport>,
    );

    let init = hand.initialize().await?;
    assert!(init.get("protocolVersion").is_some());

    let visible_tools = hand.list_tools().await?;
    assert_eq!(visible_tools.len(), 1);
    assert_eq!(visible_tools[0].name, "query_kb");

    let call_res = hand
        .call_tool("query_kb", json!({ "query": "enclave isolation" }))
        .await?;
    assert_eq!(call_res.hand_id, HandId::new("mcp-h1"));
    assert_eq!(call_res.tool_name, "query_kb");
    assert!(!call_res.is_error);
    assert_eq!(call_res.content[0]["text"], json!("matched 3 docs"));

    // Unlisted tool fails closed BEFORE touching the transport
    let denied = hand.call_tool("drop_table", json!({})).await;
    let Err(denied_err) = denied else {
        return Err("expected PolicyDenied for unlisted MCP tool".into());
    };
    assert_eq!(denied_err.code(), ErrorCode::PolicyDenied);

    let recorded_methods: Vec<String> = transport
        .recorded_requests()
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(
        recorded_methods,
        vec!["initialize", "tools/list", "tools/call"]
    );

    // HumanOnly enclave blocks all MCP operations without invoking transport
    transport.clear_recorded_requests();
    let mut human_only_enclave = EnclaveConfig::default_for("vault-human");
    human_only_enclave.policy.mode = EnclavePolicyMode::HumanOnly;
    let human_hand = McpHand::new(
        HandId::new("mcp-human"),
        human_only_enclave,
        vec!["query_kb".to_owned()],
        Arc::clone(&transport) as Arc<dyn McpTransport>,
    );
    let Err(init_err) = human_hand.initialize().await else {
        return Err("expected PolicyDenied on HumanOnly MCP initialize".into());
    };
    assert_eq!(init_err.code(), ErrorCode::PolicyDenied);
    assert!(transport.recorded_requests().is_empty());

    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn mcp_hand_stdio_transport_real_subprocess_jsonrpc_roundtrip() -> TestResult {
    let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"ping","description":"Ping tool","inputSchema":{"type":"object"}},{"name":"forbidden","description":"Blocked","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","method":"notifications/progress","params":{"step":1}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":false,"content":[{"type":"text","text":"pong-stdio"}]}}\n' "$id"
      ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id"
      ;;
  esac
done
"#;

    let config = McpServerConfig {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        env: BTreeMap::new(),
        enclave: "mcp-stdio".to_owned(),
        request_timeout_ms: 5_000,
        allowed_tools: vec!["ping".to_owned()],
    };
    let enclave = EnclaveConfig::default_for("mcp-stdio");
    let hand = McpHand::from_stdio_config(HandId::new("mcp-stdio-1"), enclave, &config)?;

    let init = hand.initialize().await?;
    assert_eq!(init["protocolVersion"], json!("2024-11-05"));

    let tools = hand.list_tools().await?;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "ping");

    let ping = hand.call_tool("ping", json!({ "seq": 1 })).await?;
    assert_eq!(ping.hand_id, HandId::new("mcp-stdio-1"));
    assert_eq!(ping.tool_name, "ping");
    assert!(!ping.is_error);
    assert_eq!(ping.content[0]["text"], json!("pong-stdio"));

    let Err(blocked) = hand.call_tool("forbidden", json!({})).await else {
        return Err("expected PolicyDenied for forbidden stdio MCP tool".into());
    };
    assert_eq!(blocked.code(), ErrorCode::PolicyDenied);

    Ok(())
}

fn sample_mock_desktop_backend() -> Arc<MockDesktopBackend> {
    let backend = Arc::new(MockDesktopBackend::with_windows(vec![
        DesktopWindowInfo {
            window_id: "notes:0".to_owned(),
            app_name: "Notes".to_owned(),
            title: "Sprint Plan".to_owned(),
            bounds: DesktopRect {
                x: 10,
                y: 20,
                width: 800,
                height: 600,
            },
            focused: true,
        },
        DesktopWindowInfo {
            window_id: "term:1".to_owned(),
            app_name: "Terminal".to_owned(),
            title: "zsh".to_owned(),
            bounds: DesktopRect {
                x: 840,
                y: 20,
                width: 720,
                height: 540,
            },
            focused: false,
        },
    ]));
    backend.set_accessibility_tree(
        "Notes",
        json!({
            "role": "AXApplication",
            "name": "Notes",
            "children": [
                {
                    "role": "AXWindow",
                    "title": "Sprint Plan",
                    "children": [
                        { "role": "AXButton", "title": "Save", "children": [] }
                    ]
                }
            ]
        }),
    );
    backend
}

#[tokio::test]
async fn desktop_hand_mock_and_supervised_approval_gating() -> TestResult {
    let backend = sample_mock_desktop_backend();

    let mut supervised_enclave = EnclaveConfig::default_for("desk-supervised");
    supervised_enclave.policy.mode = EnclavePolicyMode::Supervised;
    let supervised_hand = DesktopHand::new(
        HandId::new("desk-1"),
        supervised_enclave,
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
    );

    let list_res = supervised_hand
        .execute(CallerSource::McpAgent, &DesktopAction::ListWindows, false)
        .await?;
    assert!(list_res.ok);
    assert_eq!(list_res.windows.len(), 2);

    let focus_res = supervised_hand
        .execute(
            CallerSource::McpAgent,
            &DesktopAction::FocusWindow {
                app_name: "Terminal".to_owned(),
            },
            false,
        )
        .await?;
    assert!(focus_res.ok);
    assert_eq!(backend.focused_app().as_deref(), Some("Terminal"));

    let ax_res = supervised_hand
        .execute(
            CallerSource::McpAgent,
            &DesktopAction::ReadAccessibilityTree {
                app_name: "Notes".to_owned(),
                max_depth: 1,
            },
            false,
        )
        .await?;
    assert!(ax_res.ok);
    assert_eq!(ax_res.data["children"][0]["truncated"], json!(true));

    // Unapproved mutations are denied without recording anything on backend
    for mutating in [
        DesktopAction::Click {
            x: 120,
            y: 240,
            button: "left".to_owned(),
        },
        DesktopAction::TypeText {
            text: "hello".to_owned(),
        },
        DesktopAction::PressKey {
            key: "Enter".to_owned(),
            modifiers: vec!["cmd".to_owned()],
        },
    ] {
        let Err(err) = supervised_hand
            .execute(CallerSource::McpAgent, &mutating, false)
            .await
        else {
            return Err("expected PolicyDenied for unapproved supervised mutation".into());
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
    }
    assert!(backend.recorded_clicks().is_empty());
    assert!(backend.typed_texts().is_empty());
    assert!(backend.pressed_keys().is_empty());

    // Approved mutations succeed and record on mock backend
    let click_res = supervised_hand
        .execute(
            CallerSource::McpAgent,
            &DesktopAction::Click {
                x: 120,
                y: 240,
                button: "left".to_owned(),
            },
            true,
        )
        .await?;
    assert!(click_res.ok);
    assert_eq!(
        backend.recorded_clicks(),
        vec![(120, 240, "left".to_owned())]
    );

    Ok(())
}

#[tokio::test]
async fn desktop_hand_human_only_and_os_backend_safety_defaults() -> TestResult {
    let backend = sample_mock_desktop_backend();

    // 1. HumanOnly enclave blocks non-human callers AND live OS mutations
    let mut human_only_enclave = EnclaveConfig::default_for("desk-human");
    human_only_enclave.policy.mode = EnclavePolicyMode::HumanOnly;
    let human_mock_hand = DesktopHand::new(
        HandId::new("desk-human-mock"),
        human_only_enclave.clone(),
        Arc::clone(&backend) as Arc<dyn DesktopBackend>,
    );
    let Err(mcp_denied) = human_mock_hand
        .execute(CallerSource::McpAgent, &DesktopAction::ListWindows, true)
        .await
    else {
        return Err("expected PolicyDenied for McpAgent on HumanOnly DesktopHand".into());
    };
    assert_eq!(mcp_denied.code(), ErrorCode::PolicyDenied);

    let human_list = human_mock_hand
        .execute(CallerSource::HumanLocal, &DesktopAction::ListWindows, false)
        .await?;
    assert!(human_list.ok);

    let opt_in_os = Arc::new(OsDesktopBackend::with_live_os_mutations(true));
    assert!(opt_in_os.is_live_os_backend());
    let human_os_hand = DesktopHand::new(
        HandId::new("desk-human-os"),
        human_only_enclave,
        opt_in_os as Arc<dyn DesktopBackend>,
    );
    let Err(live_human_denied) = human_os_hand
        .execute(
            CallerSource::HumanLocal,
            &DesktopAction::Click {
                x: 1,
                y: 1,
                button: "left".to_owned(),
            },
            true,
        )
        .await
    else {
        return Err("expected PolicyDenied for live OS mutation on HumanOnly enclave".into());
    };
    assert_eq!(live_human_denied.code(), ErrorCode::PolicyDenied);

    // 2. OsDesktopBackend default has live OS mutations disabled and fails closed
    let safe_os = OsDesktopBackend::new();
    assert!(!safe_os.allow_live_os_mutations());
    assert!(safe_os.is_live_os_backend());
    let auto_enclave = EnclaveConfig::default_for("desk-auto");
    let safe_os_hand = DesktopHand::new(
        HandId::new("desk-safe-os"),
        auto_enclave,
        Arc::new(safe_os) as Arc<dyn DesktopBackend>,
    );
    for action in [
        DesktopAction::Click {
            x: 5,
            y: 5,
            button: "left".to_owned(),
        },
        DesktopAction::TypeText {
            text: "never-typed".to_owned(),
        },
        DesktopAction::PressKey {
            key: "a".to_owned(),
            modifiers: Vec::new(),
        },
        DesktopAction::FocusWindow {
            app_name: "Finder".to_owned(),
        },
    ] {
        let Err(err) = safe_os_hand
            .execute(CallerSource::HumanLocal, &action, true)
            .await
        else {
            return Err("expected PolicyDenied from safe default OsDesktopBackend".into());
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
    }

    Ok(())
}

#[test]
fn engine_matrix_probe_reexports_precedence_and_roundtrip() -> TestResult {
    let empty_report = probe_engine_matrix_with(&EcoDiscoveryEnv::default());
    assert_eq!(empty_report.entries.len(), 6);
    assert_eq!(empty_report.default_eco_engine, NATIVE_HTTP_ECO_ENGINE_ID);
    assert_eq!(empty_report.default_full_engine, "none");
    assert_eq!(empty_report.available_entries().len(), 1);
    assert!(
        empty_report
            .entry("lightpanda")
            .ok_or("missing lightpanda entry")?
            .byob_agpl_external
    );

    let bin_dir = tempdir()?;
    let chromium_bin = create_fake_executable(bin_dir.path(), "chromium", true)?;
    let moli_bin = create_fake_executable(bin_dir.path(), "moli", true)?;
    let lightpanda_bin = create_fake_executable(bin_dir.path(), "lightpanda", true)?;
    let camoufox_bin = create_fake_executable(bin_dir.path(), "camoufox", true)?;
    let path_env = std::env::join_paths([bin_dir.path()])?;

    let moli_env = EcoDiscoveryEnv {
        moli_bin: Some(moli_bin.into_os_string()),
        lightpanda_bin: Some(lightpanda_bin.clone().into_os_string()),
        chromium_bin_env: Some(chromium_bin.clone().into_os_string()),
        path_env: Some(path_env.clone()),
        ..EcoDiscoveryEnv::default()
    };
    let moli_report = probe_engine_matrix_with(&moli_env);
    assert_eq!(moli_report.default_full_engine, "chromium");
    assert_eq!(moli_report.default_eco_engine, "moli");

    let camoufox_entry = moli_report
        .entry("camoufox")
        .ok_or("missing camoufox entry")?;
    assert!(camoufox_entry.available);
    assert_eq!(camoufox_entry.engine, Some(BrowserEngine::Camoufox));
    assert_eq!(camoufox_entry.engine_mode, EngineMode::Full);
    assert_eq!(camoufox_entry.binary_path, Some(camoufox_bin));
    assert_eq!(
        camoufox_entry.discovery_source,
        Some(DiscoverySource::PathLookup)
    );
    assert!(camoufox_entry.supports_zero_restart_takeover);

    // Adding obscura elevates default_eco_engine above moli
    let obscura_bin = create_fake_executable(bin_dir.path(), "obscura", true)?;
    let obscura_env = EcoDiscoveryEnv {
        obscura_bin: Some(obscura_bin.into_os_string()),
        lightpanda_bin: Some(lightpanda_bin.into_os_string()),
        chromium_bin_env: Some(chromium_bin.into_os_string()),
        path_env: Some(path_env),
        ..EcoDiscoveryEnv::default()
    };
    let obscura_report = probe_engine_matrix_with(&obscura_env);
    assert_eq!(obscura_report.default_eco_engine, "obscura");
    assert_eq!(obscura_report.available_entries().len(), 6);

    let encoded = serde_json::to_string(&obscura_report)?;
    let decoded: EngineMatrixReport = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, obscura_report);

    Ok(())
}
