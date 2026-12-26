//! CI-safe integration tests for Eco lightweight CDP drivers, Lite Profile Chromium (`R-11`),
//! CDP capability probing, DOM-to-AXTree fallback extraction, and deterministic Eco routing policy.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use sahasra_core::{
    ActKind, ActRequest, BrowserEngine, EnclaveConfig, EngineMode, ErrorCode, HandId,
    InteractionMode, MigrationPolicy, SahasraError, SnapshotMode, SnapshotRequest,
};
use sahasra_proto::{
    AvailableEngines, BrowserDriver, CookieRecord, DEFAULT_LITE_BLOCKED_URL_PATTERNS,
    EcoCapabilityProbe, EcoFallbackReason, EcoPageSignals, EcoRoutingPolicy, KeyInputEvent,
    LIGHTPANDA_BYOB_NOTICE, LITE_CHROMIUM_ARGS, LITE_CHROMIUM_PROFILE_FLAGS,
    LightpandaExternalDriver, LiteChromiumConfig, LiteChromiumDriver, MoliCdpDriver, MouseButton,
    ObscuraCdpDriver, PointerInputEvent, STALE_ELEMENT_REF_CODE, ScreencastConfig, StorageSnapshot,
    probe_cdp_capabilities,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MockServerProfile {
    StandardEco,
    MinimalLightpanda,
    LiteChromium,
    LiteChromiumNoBlocking,
}

#[derive(Debug)]
struct MockEcoServerState {
    profile: MockServerProfile,
    url: String,
    title: String,
    promo_value: String,
    apply_clicks: usize,
    key_dispatches: Vec<String>,
    cookies: Vec<Value>,
    local_storage: BTreeMap<String, String>,
    blocked_urls: Vec<String>,
    recorded_methods: Vec<String>,
    mouse_events: Vec<Value>,
    key_events: Vec<Value>,
}

impl MockEcoServerState {
    fn new(profile: MockServerProfile) -> Self {
        Self {
            profile,
            url: "about:blank".to_owned(),
            title: String::new(),
            promo_value: String::new(),
            apply_clicks: 0,
            key_dispatches: Vec::new(),
            cookies: Vec::new(),
            local_storage: BTreeMap::new(),
            blocked_urls: Vec::new(),
            recorded_methods: Vec::new(),
            mouse_events: Vec::new(),
            key_events: Vec::new(),
        }
    }
}

fn mock_dom_fallback_payload(st: &MockEcoServerState, id: u64) -> Value {
    json!({
        "id": id,
        "result": {
            "result": {
                "value": [
                    {
                        "role": "heading",
                        "name": "Eco Checkout",
                        "value": null,
                        "focusable": false,
                        "hidden": false,
                        "ignored": false,
                        "backend_dom_node_id": 201,
                        "bounds": { "x": 20.0, "y": 16.0, "width": 200.0, "height": 32.0 }
                    },
                    {
                        "role": "button",
                        "name": "Hidden Promo",
                        "value": null,
                        "focusable": false,
                        "hidden": true,
                        "ignored": false,
                        "backend_dom_node_id": 202,
                        "bounds": null
                    },
                    {
                        "role": "textbox",
                        "name": "Promo code",
                        "value": st.promo_value,
                        "focusable": true,
                        "hidden": false,
                        "ignored": false,
                        "backend_dom_node_id": 203,
                        "bounds": { "x": 20.0, "y": 64.0, "width": 240.0, "height": 36.0 }
                    },
                    {
                        "role": "button",
                        "name": "Apply",
                        "value": null,
                        "focusable": true,
                        "hidden": false,
                        "ignored": false,
                        "backend_dom_node_id": 204,
                        "bounds": { "x": 272.0, "y": 64.0, "width": 90.0, "height": 36.0 }
                    }
                ]
            }
        }
    })
}

fn handle_mock_eval(st: &mut MockEcoServerState, id: u64, expr: &str) -> Value {
    match expr {
        "window.location.href" => {
            return json!({ "id": id, "result": { "result": { "value": st.url } } });
        }
        "document.title" => {
            return json!({ "id": id, "result": { "result": { "value": st.title } } });
        }
        "1 + 1" => return json!({ "id": id, "result": { "result": { "value": 2 } } }),
        "typeof document !== 'undefined'" => {
            return json!({ "id": id, "result": { "result": { "value": true } } });
        }
        "throw new Error('eco-boom')" => {
            return json!({
                "id": id,
                "result": { "exceptionDetails": { "text": "Uncaught Error: eco-boom" } }
            });
        }
        _ => {}
    }

    if expr.contains("window.localStorage.setItem") {
        if let Some(prefix_idx) = expr.find("const entries = ") {
            let after = &expr[prefix_idx + "const entries = ".len()..];
            if let Some(end) = after.find("; for")
                && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(&after[..end])
            {
                st.local_storage.extend(map);
            }
        }
        return json!({ "id": id, "result": { "result": { "value": true } } });
    }
    if expr.contains("Object.entries(window.localStorage)") {
        let encoded = serde_json::to_string(&st.local_storage).unwrap_or_else(|_| "{}".to_owned());
        return json!({ "id": id, "result": { "result": { "value": encoded } } });
    }
    if expr.contains("window.__sahasraEcoNextId") {
        return mock_dom_fallback_payload(st, id);
    }
    if let Some(start) = expr.find("const text = ") {
        let after = &expr[start + "const text = ".len()..];
        if let Some(end) = after.find("; const submit = ")
            && let Ok(typed) = serde_json::from_str::<String>(&after[..end])
        {
            st.promo_value = typed;
            return json!({ "id": id, "result": { "result": { "value": { "ok": true } } } });
        }
    }
    if expr.contains("el.click()") {
        st.apply_clicks += 1;
        return json!({ "id": id, "result": { "result": { "value": { "ok": true } } } });
    }
    if expr.contains("new KeyboardEvent('keydown'")
        && let Some(start) = expr.find("const key = ")
    {
        let after = &expr[start + "const key = ".len()..];
        if let Some(end) = after.find("; const el = ")
            && let Ok(key) = serde_json::from_str::<String>(&after[..end])
        {
            st.key_dispatches.push(key);
            return json!({ "id": id, "result": { "result": { "value": { "ok": true } } } });
        }
    }

    json!({ "id": id, "result": { "result": { "value": "ok" } } })
}

fn mock_ax_tree_payload(st: &MockEcoServerState, id: u64) -> Value {
    json!({
        "id": id,
        "result": {
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": false,
                    "role": { "type": "role", "value": "RootWebArea" },
                    "name": { "type": "computedString", "value": st.title }
                },
                {
                    "nodeId": "2",
                    "ignored": false,
                    "role": { "type": "role", "value": "heading" },
                    "name": { "type": "computedString", "value": "Eco Checkout" },
                    "backendDOMNodeId": 100
                },
                {
                    "nodeId": "3",
                    "ignored": false,
                    "role": { "type": "role", "value": "textbox" },
                    "name": { "type": "computedString", "value": "Promo code" },
                    "value": { "type": "string", "value": st.promo_value },
                    "backendDOMNodeId": 101,
                    "bounds": { "x": 20.0, "y": 64.0, "width": 240.0, "height": 36.0 },
                    "properties": [
                        { "name": "focusable", "value": { "type": "boolean", "value": true } }
                    ]
                },
                {
                    "nodeId": "4",
                    "ignored": false,
                    "role": { "type": "role", "value": "button" },
                    "name": { "type": "computedString", "value": "Apply" },
                    "backendDOMNodeId": 102,
                    "bounds": { "x": 272.0, "y": 64.0, "width": 90.0, "height": 36.0 },
                    "properties": [
                        { "name": "focusable", "value": { "type": "boolean", "value": true } }
                    ]
                }
            ]
        }
    })
}

fn method_not_found(id: u64, message: &str) -> Value {
    json!({ "id": id, "error": { "code": -32601, "message": message } })
}

fn handle_mock_input_method(
    st: &mut MockEcoServerState,
    id: u64,
    method: &str,
    params: &Value,
) -> Value {
    let supports_input = matches!(
        st.profile,
        MockServerProfile::LiteChromium | MockServerProfile::LiteChromiumNoBlocking
    );
    if !supports_input {
        return method_not_found(id, &format!("{method} unsupported"));
    }
    if method == "Input.dispatchMouseEvent" {
        st.mouse_events.push(params.clone());
    } else {
        if params.get("type").and_then(Value::as_str) == Some("keyDown")
            && let Some(t) = params.get("text").and_then(Value::as_str)
            && t != "\r"
        {
            st.promo_value.push_str(t);
        }
        st.key_events.push(params.clone());
    }
    json!({ "id": id, "result": {} })
}

fn handle_mock_method(st: &mut MockEcoServerState, id: u64, method: &str, params: &Value) -> Value {
    st.recorded_methods.push(method.to_owned());
    match method {
        "Page.enable"
        | "DOM.enable"
        | "Runtime.enable"
        | "Network.enable"
        | "DOM.focus"
        | "Page.bringToFront"
        | "Runtime.releaseObject" => {
            json!({ "id": id, "result": {} })
        }
        "Accessibility.enable" => {
            if st.profile == MockServerProfile::MinimalLightpanda {
                method_not_found(id, "'Accessibility.enable' wasn't found")
            } else {
                json!({ "id": id, "result": {} })
            }
        }
        "Accessibility.getFullAXTree" => {
            if st.profile == MockServerProfile::MinimalLightpanda {
                method_not_found(id, "'Accessibility.getFullAXTree' wasn't found")
            } else {
                mock_ax_tree_payload(st, id)
            }
        }
        "Page.navigate" => {
            let next_url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            st.url.clone_from(&next_url);
            st.title = format!("Eco Title for {next_url}");
            json!({ "id": id, "result": { "frameId": "F1", "loaderId": "L1" } })
        }
        "Runtime.evaluate" => {
            let expr = params
                .get("expression")
                .and_then(Value::as_str)
                .unwrap_or_default();
            handle_mock_eval(st, id, expr)
        }
        "DOM.resolveNode" => json!({"id": id, "result": {"object": {"objectId": "node"}}}),
        "Runtime.callFunctionOn"
            if matches!(
                st.profile,
                MockServerProfile::LiteChromium | MockServerProfile::LiteChromiumNoBlocking
            ) && params["functionDeclaration"]
                .as_str()
                .is_some_and(|script| {
                    script.starts_with("async function(typeCheck, replacementLength)")
                }) =>
        {
            json!({"id": id, "result": {"result": {"value": {"ready": true}}}})
        }
        "Runtime.callFunctionOn" if params["arguments"][0]["value"] == "pointer" => json!({
            "id": id, "result": { "result": { "value": {"value": true} } }
        }),

        "DOM.getBoxModel" => json!({
            "id": id,
            "result": {
                "model": { "content": [272.0, 64.0, 362.0, 64.0, 362.0, 100.0, 272.0, 100.0] }
            }
        }),
        "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" => {
            handle_mock_input_method(st, id, method, params)
        }
        "Network.setBlockedURLs" => {
            if st.profile == MockServerProfile::LiteChromium {
                if let Some(urls) = params.get("urls").and_then(Value::as_array) {
                    st.blocked_urls = urls
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect();
                }
                json!({ "id": id, "result": {} })
            } else {
                method_not_found(id, "Network.setBlockedURLs unsupported")
            }
        }
        "Network.getCookies" => json!({ "id": id, "result": { "cookies": st.cookies } }),
        "Network.setCookies" => {
            if let Some(arr) = params.get("cookies").and_then(Value::as_array) {
                st.cookies.clone_from(arr);
            }
            json!({ "id": id, "result": {} })
        }
        _ => method_not_found(id, &format!("method not found: {method}")),
    }
}

async fn spawn_mock_eco_server(
    state: Arc<Mutex<MockEcoServerState>>,
) -> Result<(String, JoinHandle<()>), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let ws_url = format!("ws://{addr}/devtools/page/eco");

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut reader) = ws.split();
                while let Some(Ok(msg)) = reader.next().await {
                    let Message::Text(text) = msg else {
                        if matches!(msg, Message::Close(_)) {
                            break;
                        }
                        continue;
                    };
                    let Ok(req) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    let Some(id) = req.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    let Some(method) = req.get("method").and_then(Value::as_str) else {
                        continue;
                    };
                    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                    let response = {
                        let mut st = state.lock().await;
                        handle_mock_method(&mut st, id, method, &params)
                    };

                    if sink
                        .send(Message::Text(response.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });

    Ok((ws_url, handle))
}

async fn spawn_http_discovery_stub(
    ws_url: &str,
) -> Result<(String, JoinHandle<()>), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let body = json!([{
        "type": "page",
        "url": "about:blank",
        "webSocketDebuggerUrl": ws_url
    }])
    .to_string();

    let handle = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0_u8; 1024];
            let _ = socket.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    Ok((format!("http://{addr}"), handle))
}

async fn assert_eco_unsupported_controls_rejected(driver: &dyn BrowserDriver) {
    assert!(matches!(
        driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.stop_screencast().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver
            .dispatch_pointer_input(PointerInputEvent::down(10.0, 20.0, MouseButton::Left))
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver
            .dispatch_key_input(KeyInputEvent::key_down("Enter"))
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
}

#[tokio::test]
async fn obscura_driver_navigate_snapshot_diff_and_js_act() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::StandardEco,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;

    let obscura = ObscuraCdpDriver::connect(&ws_url).await?;
    let caps = obscura.capabilities();
    assert_eq!(caps.engine, BrowserEngine::Obscura);
    assert_eq!(caps.license, "Apache-2.0");
    assert!(caps.supports_js && caps.supports_cookies_storage);
    assert!(!caps.supports_screencast && !caps.supports_input_dispatch);
    assert!(!caps.supports_zero_restart_takeover);

    assert_eq!(
        obscura.probe_capabilities().await,
        EcoCapabilityProbe {
            runtime_evaluate: true,
            accessibility_tree: true,
            dom_fallback_ready: true,
            network_cookies: true,
            page_screencast: false,
        }
    );
    assert!(obscura.inner().is_ax_tree_supported());

    let hand = HandId::new("h1");
    let nav = obscura.navigate("https://docs.example.com/guide").await?;
    assert_eq!(nav.url, "https://docs.example.com/guide");
    assert_eq!(obscura.current_url().await?, nav.url);
    assert_eq!(obscura.title().await?, nav.title);

    let snap1 = obscura.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(snap1.rev, 1);
    assert_eq!(snap1.nodes.len(), 3);
    assert_eq!(snap1.nodes[1].handle, "@h1:e2");
    assert_eq!(snap1.nodes[2].handle, "@h1:e3");

    let act_res = obscura
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: "@h1:e2".to_owned(),
                        text: "ECO25".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: "@h1:e3".to_owned(),
                    },
                    ActKind::Key {
                        key: "Tab".to_owned(),
                    },
                    ActKind::WaitMs { ms: 1 },
                    ActKind::Eval {
                        expression: "1 + 1".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act_res.applied, 5);
    assert_eq!(act_res.eval_results, vec![json!(2)]);

    let diff = obscura
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(diff.changed);
    assert_eq!(diff.rev, 2);
    assert!(
        diff.text
            .contains("~ @h1:e2 textbox \"Promo code\" value=\"ECO25\"")
    );

    {
        let st = state.lock().await;
        assert_eq!(st.promo_value, "ECO25");
        assert_eq!(st.apply_clicks, 1);
        assert_eq!(st.key_dispatches, vec!["Tab".to_owned()]);
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Input.dispatchMouseEvent")
        );
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Input.dispatchKeyEvent")
        );
    }

    obscura.close().await?;
    assert!(obscura.current_url().await.is_err());
    ws_server.abort();
    Ok(())
}

#[tokio::test]
async fn obscura_driver_storage_roundtrip_stale_ref_and_capability_guards() -> TestResult {
    let server_state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::StandardEco,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&server_state)).await?;

    let obscura = ObscuraCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("h1");
    obscura.navigate("https://docs.example.com/guide").await?;
    let _ = obscura.snapshot(&hand, &SnapshotRequest::default()).await?;

    let mut local_storage = BTreeMap::new();
    local_storage.insert("theme".to_owned(), "eco".to_owned());
    let imported = StorageSnapshot {
        url: "https://docs.example.com/after-import".to_owned(),
        cookies: vec![CookieRecord {
            name: "eco_sid".to_owned(),
            value: "xyz".to_owned(),
            domain: "docs.example.com".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: true,
            same_site: Some("Lax".to_owned()),
            expires: None,
        }],
        local_storage,
    };
    obscura.import_storage(&imported).await?;
    let exported = obscura.export_storage().await?;
    assert_eq!(exported.url, "https://docs.example.com/after-import");
    assert_eq!(exported.cookies.len(), 1);
    assert_eq!(
        exported.local_storage.get("theme").map(String::as_str),
        Some("eco")
    );

    let stale_click_result = obscura
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Click {
                    handle: "@h1:e3".to_owned(),
                }],
            },
        )
        .await;
    assert!(matches!(
        stale_click_result,
        Err(SahasraError::ProtocolError(ref msg)) if msg.contains(STALE_ELEMENT_REF_CODE)
    ));

    assert_eco_unsupported_controls_rejected(&obscura).await;

    {
        let st = server_state.lock().await;
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Page.startScreencast")
        );
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Input.dispatchMouseEvent")
        );
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Input.dispatchKeyEvent")
        );
    }

    obscura.close().await?;
    ws_server.abort();
    Ok(())
}

#[tokio::test]
async fn moli_driver_http_discovery_snapshot_and_capability_guards() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::StandardEco,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;
    let (http_endpoint, http_server) = spawn_http_discovery_stub(&ws_url).await?;

    let moli = MoliCdpDriver::connect_http(&http_endpoint).await?;
    let caps = moli.capabilities();
    assert_eq!(caps.engine, BrowserEngine::Moli);
    assert_eq!(caps.license, "MIT OR Apache-2.0");
    assert!(!caps.supports_screencast);
    assert!(!caps.supports_input_dispatch);
    assert!(!caps.supports_zero_restart_takeover);

    let probe = moli.probe_capabilities().await;
    assert!(probe.runtime_evaluate);
    assert!(probe.accessibility_tree);
    assert!(probe.dom_fallback_ready);
    assert!(probe.network_cookies);
    assert!(!probe.page_screencast);

    let hand = HandId::new("h2");
    moli.navigate("https://moli.example.com/start").await?;
    let snap = moli.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(snap.nodes.len(), 3);
    assert_eq!(snap.nodes[0].handle, "@h2:e1");

    assert_eco_unsupported_controls_rejected(&moli).await;

    moli.close().await?;
    http_server.abort();
    ws_server.abort();
    Ok(())
}

#[tokio::test]
async fn lightpanda_driver_falls_back_from_axtree_32601_to_dom_extraction() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::MinimalLightpanda,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;

    let lp = LightpandaExternalDriver::connect(&ws_url).await?;
    let caps = lp.capabilities();
    assert_eq!(caps.engine, BrowserEngine::Lightpanda);
    assert_eq!(caps.license, "AGPL-3.0-only");
    assert!(caps.supports_js && caps.supports_cookies_storage);
    assert!(!caps.supports_screencast && !caps.supports_input_dispatch);
    assert!(!caps.supports_zero_restart_takeover);

    assert!(LightpandaExternalDriver::is_byob_external());
    assert_eq!(
        LightpandaExternalDriver::byob_isolation_notice(),
        LIGHTPANDA_BYOB_NOTICE
    );
    assert!(LIGHTPANDA_BYOB_NOTICE.contains("AGPL-3.0-only"));
    assert!(LIGHTPANDA_BYOB_NOTICE.contains("BYOB"));
    assert!(LIGHTPANDA_BYOB_NOTICE.contains("CDP WebSocket"));

    assert!(lp.inner().is_ax_tree_supported());
    let hand = HandId::new("lp1");
    lp.navigate("https://news.example.com/search").await?;

    let snap1 = lp.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(!lp.inner().is_ax_tree_supported());
    assert_eq!(snap1.rev, 1);
    assert_eq!(snap1.nodes.len(), 3);
    assert_eq!(snap1.nodes[0].handle, "@lp1:e1");
    assert_eq!(snap1.nodes[1].handle, "@lp1:e2");
    assert_eq!(snap1.nodes[2].handle, "@lp1:e3");

    let act_res = lp
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: "@lp1:e2".to_owned(),
                        text: "RUST2024".to_owned(),
                        submit: true,
                    },
                    ActKind::Click {
                        handle: "@lp1:e3".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act_res.applied, 2);

    let diff = lp
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(diff.changed);
    assert_eq!(diff.rev, 2);
    assert!(
        diff.text
            .contains("~ @lp1:e2 textbox \"Promo code\" value=\"RUST2024\"")
    );

    let ax_call_count = state
        .lock()
        .await
        .recorded_methods
        .iter()
        .filter(|m| m.as_str() == "Accessibility.getFullAXTree")
        .count();
    assert_eq!(ax_call_count, 1);

    lp.close().await?;
    ws_server.abort();
    Ok(())
}

#[tokio::test]
async fn lightpanda_driver_probe_stop_on_error_and_capability_guards() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::MinimalLightpanda,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;

    let lp = LightpandaExternalDriver::connect(&ws_url).await?;
    let probe = lp.probe_capabilities().await;
    assert_eq!(
        probe,
        EcoCapabilityProbe {
            runtime_evaluate: true,
            accessibility_tree: false,
            dom_fallback_ready: true,
            network_cookies: true,
            page_screencast: false,
        }
    );
    assert!(!lp.inner().is_ax_tree_supported());
    assert_eq!(probe_cdp_capabilities(lp.client()).await, probe);

    let hand = HandId::new("lp2");
    lp.navigate("https://news.example.com/form").await?;
    let _ = lp.snapshot(&hand, &SnapshotRequest::default()).await?;

    let clicks_before = state.lock().await.apply_clicks;
    let err = lp
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Eval {
                        expression: "throw new Error('eco-boom')".to_owned(),
                    },
                    ActKind::Click {
                        handle: "@lp2:e3".to_owned(),
                    },
                ],
            },
        )
        .await;
    assert!(matches!(
        err,
        Err(SahasraError::ProtocolError(ref msg)) if msg.contains("eco-boom")
    ));
    assert_eq!(state.lock().await.apply_clicks, clicks_before);

    assert_eco_unsupported_controls_rejected(&lp).await;

    lp.close().await?;
    ws_server.abort();
    Ok(())
}

#[test]
fn lite_chromium_config_args_and_capabilities() {
    assert_eq!(
        LITE_CHROMIUM_ARGS,
        &[
            "--headless=new",
            "--disable-gpu",
            "--disable-extensions",
            "--mute-audio",
            "--blink-settings=imagesEnabled=false",
            "--disable-background-networking",
            "--no-first-run",
            "--no-default-browser-check",
        ]
    );
    assert_eq!(
        LITE_CHROMIUM_PROFILE_FLAGS,
        &[
            "--disable-gpu",
            "--disable-extensions",
            "--mute-audio",
            "--blink-settings=imagesEnabled=false",
        ]
    );

    let cfg = LiteChromiumConfig {
        extra_args: vec!["--window-size=1280,720".to_owned()],
        ..LiteChromiumConfig::default()
    };
    assert!(cfg.block_media_and_fonts);
    assert_eq!(
        cfg.blocked_url_patterns.len(),
        DEFAULT_LITE_BLOCKED_URL_PATTERNS.len()
    );
    let args = cfg.launch_args();
    assert!(args.iter().any(|a| a == "--headless=new"));
    assert!(
        args.iter()
            .any(|a| a == "--blink-settings=imagesEnabled=false")
    );
    assert!(args.iter().any(|a| a == "--window-size=1280,720"));

    let caps = LiteChromiumConfig::capabilities();
    assert_eq!(caps.engine, BrowserEngine::Chromium);
    assert!(caps.supports_js);
    assert!(!caps.supports_screencast);
    assert!(caps.supports_input_dispatch);
    assert!(!caps.supports_zero_restart_takeover);
    assert!(caps.supports_cookies_storage);
    assert_eq!(caps.license, "BSD-3-Clause");
}

#[tokio::test]
async fn lite_chromium_driver_network_blocking_input_and_screencast_guard() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::LiteChromium,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;

    let driver = LiteChromiumDriver::connect_default(&ws_url).await?;
    assert_eq!(driver.capabilities(), LiteChromiumConfig::capabilities());
    assert!(driver.config().block_media_and_fonts);

    {
        let st = state.lock().await;
        assert!(
            st.recorded_methods
                .iter()
                .any(|m| m == "Network.setBlockedURLs")
        );
        assert_eq!(
            st.blocked_urls.len(),
            DEFAULT_LITE_BLOCKED_URL_PATTERNS.len()
        );
        assert!(st.blocked_urls.iter().any(|p| p == "*.png"));
        assert!(st.blocked_urls.iter().any(|p| p == "*.woff2"));
        assert!(st.blocked_urls.iter().any(|p| p == "*.mp4"));
    }

    assert!(matches!(
        driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.stop_screencast().await,
        Err(SahasraError::ProtocolError(_))
    ));

    driver
        .dispatch_pointer_input(PointerInputEvent::down(100.0, 80.0, MouseButton::Left))
        .await?;
    driver
        .dispatch_key_input(KeyInputEvent::key_down("Escape"))
        .await?;

    let hand = HandId::new("lc1");
    driver.navigate("https://lite.example.com/checkout").await?;
    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(snap.nodes.len(), 3);
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: "@lc1:e2".to_owned(),
                        text: "LITE".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: "@lc1:e3".to_owned(),
                    },
                ],
            },
        )
        .await?;

    {
        let st = state.lock().await;
        assert_eq!(st.promo_value, "LITE");
        assert!(st.mouse_events.iter().any(|e| e["type"] == "mousePressed"));
        assert!(st.key_events.iter().any(|e| e["key"] == "Escape"));
        assert!(
            !st.recorded_methods
                .iter()
                .any(|m| m == "Page.startScreencast")
        );
    }

    driver.close().await?;
    ws_server.abort();
    Ok(())
}

#[tokio::test]
async fn lite_chromium_driver_best_effort_connect_when_blocking_unsupported() -> TestResult {
    let state = Arc::new(Mutex::new(MockEcoServerState::new(
        MockServerProfile::LiteChromiumNoBlocking,
    )));
    let (ws_url, ws_server) = spawn_mock_eco_server(Arc::clone(&state)).await?;

    // Connect succeeds even when Network.setBlockedURLs returns -32601.
    let driver = LiteChromiumDriver::connect_default(&ws_url).await?;
    assert!(driver.apply_network_blocking().await.is_err());
    driver.close().await?;

    // Disabling media/font blocking makes apply_network_blocking a no-op.
    let disabled_cfg = LiteChromiumConfig {
        block_media_and_fonts: false,
        ..LiteChromiumConfig::default()
    };
    let disabled_driver = LiteChromiumDriver::connect(&ws_url, disabled_cfg).await?;
    disabled_driver.apply_network_blocking().await?;
    disabled_driver.close().await?;

    ws_server.abort();
    Ok(())
}

const fn all_available_engines() -> AvailableEngines {
    AvailableEngines {
        obscura: true,
        moli: true,
        lightpanda_byob: true,
        chromium: true,
        camoufox: true,
    }
}

#[test]
fn eco_routing_policy_preference_order_and_byob_toggle() -> TestResult {
    let policy = EcoRoutingPolicy::default();
    assert!(policy.allow_lite_chromium_fallback);
    assert!(policy.allow_byob_lightpanda);

    let enclave = EnclaveConfig::default_for("eco-pref");
    let no_signals = EcoPageSignals::default();
    let all = all_available_engines();

    for engine in [
        BrowserEngine::Obscura,
        BrowserEngine::Moli,
        BrowserEngine::Lightpanda,
        BrowserEngine::Chromium,
        BrowserEngine::Camoufox,
    ] {
        assert!(all.supports(engine));
    }

    let d_obscura = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &all,
        &no_signals,
    )?;
    assert_eq!(d_obscura.resolved_engine, BrowserEngine::Obscura);
    assert_eq!(d_obscura.effective_mode, EngineMode::Eco);
    assert!(!d_obscura.lite_chromium_fallback);
    assert!(!d_obscura.byob_agpl_external);
    assert_eq!(d_obscura.fallback_reason, None);

    let no_obscura = AvailableEngines {
        obscura: false,
        ..all
    };
    let d_moli = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &no_obscura,
        &no_signals,
    )?;
    assert_eq!(d_moli.resolved_engine, BrowserEngine::Moli);
    assert!(!d_moli.byob_agpl_external);

    let lp_and_chrome = AvailableEngines {
        lightpanda_byob: true,
        chromium: true,
        ..AvailableEngines::default()
    };
    let d_lp = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &lp_and_chrome,
        &no_signals,
    )?;
    assert_eq!(d_lp.resolved_engine, BrowserEngine::Lightpanda);
    assert!(d_lp.byob_agpl_external);
    assert!(!d_lp.lite_chromium_fallback);
    assert_eq!(d_lp.fallback_reason, None);

    let no_byob_policy = EcoRoutingPolicy {
        allow_lite_chromium_fallback: true,
        allow_byob_lightpanda: false,
    };
    let d_skip_lp = no_byob_policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &lp_and_chrome,
        &no_signals,
    )?;
    assert_eq!(d_skip_lp.resolved_engine, BrowserEngine::Chromium);
    assert_eq!(d_skip_lp.effective_mode, EngineMode::Eco);
    assert!(d_skip_lp.lite_chromium_fallback);
    assert_eq!(
        d_skip_lp.fallback_reason,
        Some(EcoFallbackReason::NoNativeEcoBinary)
    );
    Ok(())
}

#[test]
fn eco_routing_policy_configured_driver_lite_fallback_and_probe_failure() -> TestResult {
    let policy = EcoRoutingPolicy::default();
    let enclave = EnclaveConfig::default_for("eco-fallback");
    let no_signals = EcoPageSignals::default();
    let all = all_available_engines();

    let mut moli_enclave = EnclaveConfig::default_for("moli-pref");
    moli_enclave.engine.engine_mode = EngineMode::Eco;
    moli_enclave.engine.driver = BrowserEngine::Moli;
    let d_pref = policy.decide(
        EngineMode::Eco,
        &moli_enclave,
        InteractionMode::Headless,
        &all,
        &no_signals,
    )?;
    assert_eq!(d_pref.resolved_engine, BrowserEngine::Moli);

    let chrome_only = AvailableEngines {
        chromium: true,
        ..AvailableEngines::default()
    };
    let d_lite = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &chrome_only,
        &no_signals,
    )?;
    assert_eq!(d_lite.resolved_engine, BrowserEngine::Chromium);
    assert!(d_lite.lite_chromium_fallback);
    assert_eq!(
        d_lite.fallback_reason,
        Some(EcoFallbackReason::NoNativeEcoBinary)
    );

    let err_none = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &AvailableEngines::default(),
        &no_signals,
    );
    assert!(matches!(
        err_none,
        Err(ref err) if err.code() == ErrorCode::BrowserNotFound
    ));

    let d_probe_fail = policy.decide(
        EngineMode::Eco,
        &enclave,
        InteractionMode::Headless,
        &all,
        &EcoPageSignals {
            eco_probe_failed: true,
            ..EcoPageSignals::default()
        },
    )?;
    assert_eq!(d_probe_fail.resolved_engine, BrowserEngine::Chromium);
    assert_eq!(d_probe_fail.effective_mode, EngineMode::Eco);
    assert!(d_probe_fail.lite_chromium_fallback);
    assert_eq!(
        d_probe_fail.fallback_reason,
        Some(EcoFallbackReason::EcoProbeOrRenderFailed)
    );
    Ok(())
}

#[test]
fn eco_routing_policy_spa_takeover_migration_guards_and_full_mode() -> TestResult {
    let policy = EcoRoutingPolicy::default();
    let default_enclave = EnclaveConfig::default_for("eco-guards");
    let all = all_available_engines();

    let heavy_spa = EcoPageSignals {
        heavy_spa: true,
        ..EcoPageSignals::default()
    };
    let d_spa = policy.decide(
        EngineMode::Eco,
        &default_enclave,
        InteractionMode::Headless,
        &all,
        &heavy_spa,
    )?;
    assert_eq!(d_spa.resolved_engine, BrowserEngine::Chromium);
    assert_eq!(d_spa.effective_mode, EngineMode::Full);
    assert!(!d_spa.lite_chromium_fallback);
    assert_eq!(
        d_spa.fallback_reason,
        Some(EcoFallbackReason::HeavySpaUpgradeToFull)
    );

    let mut forbid = EnclaveConfig::default_for("forbid-mig");
    forbid.engine.migration_policy = MigrationPolicy::Forbid;
    let d_spa_forbid = policy.decide(
        EngineMode::Eco,
        &forbid,
        InteractionMode::Headless,
        &all,
        &heavy_spa,
    )?;
    assert_eq!(d_spa_forbid.resolved_engine, BrowserEngine::Obscura);
    assert_eq!(d_spa_forbid.effective_mode, EngineMode::Eco);

    let d_takeover = policy.decide(
        EngineMode::Eco,
        &default_enclave,
        InteractionMode::Takeover,
        &all,
        &EcoPageSignals::default(),
    )?;
    assert_eq!(d_takeover.resolved_engine, BrowserEngine::Chromium);
    assert_eq!(d_takeover.effective_mode, EngineMode::Full);
    assert_eq!(
        d_takeover.fallback_reason,
        Some(EcoFallbackReason::TakeoverUpgradeToFull)
    );

    let err_forbid = policy.decide(
        EngineMode::Eco,
        &forbid,
        InteractionMode::Headless,
        &all,
        &EcoPageSignals {
            requires_takeover: true,
            ..EcoPageSignals::default()
        },
    );
    assert!(matches!(
        err_forbid,
        Err(ref err) if err.code() == ErrorCode::PolicyDenied
    ));

    let mut req_full = EnclaveConfig::default_for("req-full");
    req_full.engine.migration_policy = MigrationPolicy::RequireFullFromStart;
    let err_req_full = policy.decide(
        EngineMode::Eco,
        &req_full,
        InteractionMode::Headless,
        &all,
        &EcoPageSignals::default(),
    );
    assert!(matches!(
        err_req_full,
        Err(ref err) if err.code() == ErrorCode::InvalidConfig
    ));

    let mut camoufox = EnclaveConfig::default_for("camoufox");
    camoufox.engine.driver = BrowserEngine::Camoufox;
    let d_cam = policy.decide(
        EngineMode::Full,
        &camoufox,
        InteractionMode::Takeover,
        &all,
        &EcoPageSignals::default(),
    )?;
    assert_eq!(d_cam.resolved_engine, BrowserEngine::Camoufox);
    assert_eq!(d_cam.effective_mode, EngineMode::Full);

    let chrome_only = AvailableEngines {
        chromium: true,
        ..AvailableEngines::default()
    };
    let d_cam_fallback = policy.decide(
        EngineMode::Full,
        &camoufox,
        InteractionMode::Takeover,
        &chrome_only,
        &EcoPageSignals::default(),
    )?;
    assert_eq!(d_cam_fallback.resolved_engine, BrowserEngine::Chromium);
    Ok(())
}

#[test]
fn eco_fallback_reason_display_and_serde_roundtrip() -> TestResult {
    for (reason, expected) in [
        (EcoFallbackReason::NoNativeEcoBinary, "no_native_eco_binary"),
        (
            EcoFallbackReason::EcoProbeOrRenderFailed,
            "eco_probe_or_render_failed",
        ),
        (
            EcoFallbackReason::TakeoverUpgradeToFull,
            "takeover_upgrade_to_full",
        ),
        (
            EcoFallbackReason::HeavySpaUpgradeToFull,
            "heavy_spa_upgrade_to_full",
        ),
    ] {
        assert_eq!(reason.as_str(), expected);
        assert_eq!(reason.to_string(), expected);
        let serialized = serde_json::to_string(&reason)?;
        assert_eq!(serialized, format!("\"{expected}\""));
        let decoded: EcoFallbackReason = serde_json::from_str(&serialized)?;
        assert_eq!(decoded, reason);
    }
    Ok(())
}
