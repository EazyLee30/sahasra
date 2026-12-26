//! Wave L-1 integration & real Chromium E2E test suite for:
//! - Live DevTools ring buffers (`console_logs`, `network_logs`) & `capture_screenshot`
//! - All 6 new `ActKind` variants (`Hover`, `Select`, `Scroll`, `WaitForText`, `WaitForUrl`, `WaitForSelector`)
//! - Unambiguous stale-ref self-healing on DOM re-render (and fail-closed on ambiguity)
//! - CSS selector scoped snapshots (`SnapshotRequest.selector`)

#![allow(clippy::too_many_lines)]

use std::fs;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::{
    ActKind, ActRequest, ConsoleEntry, ConsoleQuery, HandId, NetworkEntry, NetworkQuery,
    SahasraError, ScreenshotRequest, SelectorState, SnapshotMode, SnapshotRequest,
};
use sahasra_proto::{
    BrowserDriver, ChromiumCdpDriver, LiteChromiumConfig, LiteChromiumDriver, MockBrowserDriver,
    MockPage, NativeHttpEcoDriver, ObscuraCdpDriver, RawAxNode, STALE_ELEMENT_REF_CODE,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

fn expect_err<T>(res: Result<T, SahasraError>, ctx: &str) -> TestResult<SahasraError> {
    match res {
        Ok(_) => Err(format!("expected Err for {ctx}, got Ok").into()),
        Err(err) => Ok(err),
    }
}

const CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";
const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
const CHROMIUM_NO_SANDBOX_ENV: &str = "SAHASRA_CHROMIUM_NO_SANDBOX";
static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// 1. MockBrowserDriver Tests (Rich Actions + DevTools Logs + Screenshots)
// ============================================================================

#[tokio::test]
async fn mock_driver_rich_actions_and_screenshots() -> TestResult {
    let page = MockPage::new(
        "https://shop.example.com/cart",
        "Shopping Cart",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Shopping Cart".to_owned(),
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "combobox".to_owned(),
                name: "Shipping Speed".to_owned(),
                value: Some("standard".to_owned()),
                focusable: true,
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Checkout Now".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(3),
                ..RawAxNode::default()
            },
        ],
    );

    let driver = MockBrowserDriver::new().with_page(page);
    let hand = HandId::new("h1");
    driver.navigate("https://shop.example.com/cart").await?;
    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;

    let select_handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "combobox")
        .map(|n| n.handle.clone())
        .ok_or("missing combobox handle")?;
    let btn_handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "button")
        .map(|n| n.handle.clone())
        .ok_or("missing button handle")?;

    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Hover {
                        handle: btn_handle.clone(),
                    },
                    ActKind::Select {
                        handle: select_handle,
                        value: "express".to_owned(),
                    },
                    ActKind::Scroll {
                        handle: None,
                        delta_x: 0,
                        delta_y: 300,
                    },
                    ActKind::Scroll {
                        handle: Some(btn_handle.clone()),
                        delta_x: 10,
                        delta_y: 20,
                    },
                    ActKind::WaitForText {
                        text: "Checkout Now".to_owned(),
                        absent: false,
                        timeout_ms: 500,
                    },
                    ActKind::WaitForText {
                        text: "Unavailable Text".to_owned(),
                        absent: true,
                        timeout_ms: 500,
                    },
                    ActKind::WaitForUrl {
                        pattern: "/cart".to_owned(),
                        timeout_ms: 500,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "button".to_owned(),
                        timeout_ms: 500,
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act.applied, 8);
    assert_eq!(driver.recorded_hovers().await, vec![btn_handle.clone()]);
    assert_eq!(
        driver.recorded_scrolls().await,
        vec![(None, 0, 300), (Some(btn_handle), 10, 20)]
    );

    let diff = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(snap.rev),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(diff.changed && diff.text.contains("value=\"express\""));
    verify_mock_negative_waits_and_screenshots(&driver, &hand).await
}

async fn verify_mock_negative_waits_and_screenshots(
    driver: &MockBrowserDriver,
    hand: &HandId,
) -> TestResult {
    let url_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForUrl {
                        pattern: "/missing".to_owned(),
                        timeout_ms: 50,
                    }],
                },
            )
            .await,
        "mock WaitForUrl mismatch",
    )?;
    assert!(matches!(url_err, SahasraError::ProtocolError(_)));

    let sel_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#nonexistent".to_owned(),
                        timeout_ms: 50,
                    }],
                },
            )
            .await,
        "mock WaitForSelector mismatch",
    )?;
    assert!(matches!(sel_err, SahasraError::ProtocolError(_)));

    let png = driver
        .capture_screenshot(hand, &ScreenshotRequest::default())
        .await?;
    assert_eq!(png.format, "png");
    assert_eq!(png.mime_type, "image/png");
    assert_eq!((png.width, png.height), (1, 1));
    assert!(png.byte_len > 24);

    let jpeg = driver
        .capture_screenshot(
            hand,
            &ScreenshotRequest {
                format: "JPEG".to_owned(),
                quality: Some(70),
                ..ScreenshotRequest::default()
            },
        )
        .await?;
    assert_eq!(jpeg.format, "jpeg");
    assert_eq!(jpeg.mime_type, "image/jpeg");
    assert_eq!((jpeg.width, jpeg.height), (1, 1));
    assert!(jpeg.byte_len > 10);

    let webp = driver
        .capture_screenshot(
            hand,
            &ScreenshotRequest {
                format: "webp".to_owned(),
                quality: Some(80),
                ..ScreenshotRequest::default()
            },
        )
        .await?;
    assert_eq!(webp.format, "webp");
    assert_eq!(webp.mime_type, "image/webp");
    assert_eq!((webp.width, webp.height), (1, 1));
    assert!(webp.byte_len >= 24);

    let invalid = expect_err(
        driver
            .capture_screenshot(
                hand,
                &ScreenshotRequest {
                    format: "bmp".to_owned(),
                    ..ScreenshotRequest::default()
                },
            )
            .await,
        "invalid mock screenshot format",
    )?;
    assert!(matches!(invalid, SahasraError::InvalidConfig(_)));
    Ok(())
}

#[tokio::test]
async fn mock_driver_devtools_console_and_network_logs() -> TestResult {
    let driver = MockBrowserDriver::new();
    let hand = HandId::new("h1");

    driver
        .push_console_entry(ConsoleEntry {
            level: "log".to_owned(),
            text: "boot ok".to_owned(),
            timestamp_ms: 100,
            url: None,
            line: None,
        })
        .await;
    driver
        .push_console_entry(ConsoleEntry {
            level: "error".to_owned(),
            text: "api failed".to_owned(),
            timestamp_ms: 200,
            url: Some("https://shop.example.com/app.js".to_owned()),
            line: Some(12),
        })
        .await;
    driver
        .push_console_entry(ConsoleEntry {
            level: "exception".to_owned(),
            text: "ReferenceError: x is not defined".to_owned(),
            timestamp_ms: 300,
            url: Some("https://shop.example.com/app.js".to_owned()),
            line: Some(45),
        })
        .await;

    let err_logs = driver
        .console_logs(
            &hand,
            &ConsoleQuery {
                level: Some("ERROR".to_owned()),
                limit: Some(1),
                clear: false,
            },
        )
        .await?;
    assert_eq!(err_logs.total_captured, 3);
    assert_eq!(err_logs.entries.len(), 1);
    assert_eq!(err_logs.entries[0].level, "exception");

    let cleared_console = driver
        .console_logs(
            &hand,
            &ConsoleQuery {
                level: Some("error".to_owned()),
                limit: None,
                clear: true,
            },
        )
        .await?;
    assert_eq!(cleared_console.entries.len(), 2);
    assert_eq!(cleared_console.total_captured, 3);
    assert!(
        driver
            .console_logs(&hand, &ConsoleQuery::default())
            .await?
            .entries
            .is_empty()
    );

    verify_mock_network_logs(&driver, &hand).await
}

async fn verify_mock_network_logs(driver: &MockBrowserDriver, hand: &HandId) -> TestResult {
    driver
        .push_network_entry(NetworkEntry {
            request_id: "r1".to_owned(),
            method: "GET".to_owned(),
            url: "https://shop.example.com/api/items".to_owned(),
            status: Some(200),
            mime_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(14),
            failed: false,
            error_text: None,
            timestamp_ms: 100,
        })
        .await;
    driver
        .push_network_entry(NetworkEntry {
            request_id: "r2".to_owned(),
            method: "POST".to_owned(),
            url: "https://shop.example.com/api/checkout".to_owned(),
            status: Some(500),
            mime_type: Some("application/json".to_owned()),
            resource_type: Some("Fetch".to_owned()),
            duration_ms: Some(42),
            failed: false,
            error_text: None,
            timestamp_ms: 200,
        })
        .await;
    driver
        .push_network_entry(NetworkEntry {
            request_id: "r3".to_owned(),
            method: "GET".to_owned(),
            url: "https://cdn.example.com/missing.js".to_owned(),
            status: None,
            mime_type: None,
            resource_type: Some("Script".to_owned()),
            duration_ms: Some(8),
            failed: true,
            error_text: Some("net::ERR_CONNECTION_REFUSED".to_owned()),
            timestamp_ms: 300,
        })
        .await;

    let net_5xx = driver
        .network_logs(
            hand,
            &NetworkQuery {
                status_min: Some(400),
                url_contains: Some("API/CHECKOUT".to_owned()),
                failed_only: false,
                limit: None,
                clear: false,
            },
        )
        .await?;
    assert_eq!(net_5xx.total_captured, 3);
    assert_eq!(net_5xx.entries.len(), 1);
    assert_eq!(net_5xx.entries[0].request_id, "r2");

    let net_failed = driver
        .network_logs(
            hand,
            &NetworkQuery {
                failed_only: true,
                clear: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert_eq!(net_failed.entries.len(), 2);
    assert_eq!(net_failed.entries[0].request_id, "r2");
    assert_eq!(net_failed.entries[0].status, Some(500));
    assert_eq!(net_failed.entries[1].request_id, "r3");
    assert!(net_failed.entries[1].failed);
    assert_eq!(
        driver
            .network_logs(hand, &NetworkQuery::default())
            .await?
            .total_captured,
        0
    );
    Ok(())
}

// ============================================================================
// 2. NativeHttpEcoDriver Tests (Rich Actions + Scoped Snapshots)
// ============================================================================

#[tokio::test]
async fn native_http_eco_rich_actions_and_scoped_snapshots() -> TestResult {
    let html = r#"<!doctype html>
<html>
<head><title>Native Eco Wave L</title></head>
<body>
  <header class="site-header">
    <h1>Header Title</h1>
    <button type="button">Outside Button</button>
  </header>
  <section id="target-section" class="checkout-panel">
    <h2>Plan Selection</h2>
    <p>Choose your billing tier carefully.</p>
    <form class="checkout" action="/submit" method="get">
      <label for="tier">Tier</label>
      <select id="tier" name="tier">
        <option value="free" selected>Free Tier</option>
        <option value="pro">Pro Tier</option>
        <option value="ent">Enterprise Tier</option>
      </select>
      <button type="submit">Continue</button>
    </form>
  </section>
</body>
</html>"#;

    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco1");
    let data_url = format!("data:text/html;charset=utf-8,{html}");
    driver.navigate(&data_url).await?;

    verify_native_selector_states(&driver, &hand).await?;

    // Full snapshot includes both sections.
    let full = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(full.text.contains("Outside Button"));
    assert!(full.text.contains("Continue"));

    // Scoped snapshot by `#id` excludes outside nodes.
    let scoped = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                selector: Some("#target-section".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(scoped.nodes.iter().any(|n| n.name == "Plan Selection"));
    assert!(scoped.nodes.iter().any(|n| n.name == "Continue"));
    assert!(!scoped.nodes.iter().any(|n| n.name == "Outside Button"));

    // Scoped snapshot by compound `tag.class` works too.
    let form_scoped = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                selector: Some("form.checkout".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(form_scoped.nodes.iter().any(|n| n.role == "combobox"));
    assert!(!form_scoped.nodes.iter().any(|n| n.name == "Header Title"));

    // Non-matching selector returns ProtocolError.
    let missing_sel = expect_err(
        driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    selector: Some("#does-not-exist".to_owned()),
                    ..SnapshotRequest::default()
                },
            )
            .await,
        "missing native eco selector",
    )?;
    assert!(matches!(missing_sel, SahasraError::ProtocolError(_)));

    let select_handle = form_scoped
        .nodes
        .iter()
        .find(|n| n.role == "combobox")
        .map(|n| n.handle.clone())
        .ok_or("missing select handle")?;
    let submit_handle = form_scoped
        .nodes
        .iter()
        .find(|n| n.role == "button")
        .map(|n| n.handle.clone())
        .ok_or("missing button handle")?;

    verify_native_eco_actions(&driver, &hand, &select_handle, &submit_handle).await
}

fn selector_request(selector: &str, state: SelectorState, timeout_ms: u64) -> ActRequest {
    ActRequest {
        actions: vec![ActKind::WaitForSelector {
            selector: selector.to_owned(),
            state,
            timeout_ms,
        }],
    }
}

async fn verify_native_selector_states(driver: &NativeHttpEcoDriver, hand: &HandId) -> TestResult {
    driver
        .act(
            hand,
            &selector_request("#gone, form > .missing", SelectorState::Detached, 100),
        )
        .await?;
    for (selector, state) in [
        ("form > select", SelectorState::Detached),
        ("#gone, [", SelectorState::Detached),
        ("#gone,", SelectorState::Detached),
        ("form:has(input)", SelectorState::Detached),
        ("#tier", SelectorState::Visible),
        (".gone", SelectorState::Hidden),
    ] {
        assert!(
            driver
                .act(hand, &selector_request(selector, state, 100))
                .await
                .is_err(),
            "{selector} {state:?}"
        );
    }
    Ok(())
}

async fn verify_unsupported_eco_input(
    driver: &NativeHttpEcoDriver,
    hand: &HandId,
    select_handle: &str,
    submit_handle: &str,
) -> TestResult {
    for action in [
        ActKind::Hover {
            handle: submit_handle.to_owned(),
        },
        ActKind::Scroll {
            handle: Some(submit_handle.to_owned()),
            delta_x: 0,
            delta_y: 120,
        },
        ActKind::Scroll {
            handle: None,
            delta_x: 0,
            delta_y: 400,
        },
        ActKind::Key {
            key: "Shift+Tab".to_owned(),
        },
        ActKind::Key {
            key: "DoesNotExist".to_owned(),
        },
    ] {
        let error = expect_err(
            driver
                .act(
                    hand,
                    &ActRequest {
                        actions: vec![
                            action,
                            ActKind::Select {
                                handle: select_handle.to_owned(),
                                value: "free".to_owned(),
                            },
                        ],
                    },
                )
                .await,
            "unsupported native input",
        )?;
        assert!(
            matches!(error, SahasraError::InvalidConfig(ref message) if message.contains("Full Chromium")),
            "{error:?}"
        );
    }
    Ok(())
}

async fn verify_native_eco_actions(
    driver: &NativeHttpEcoDriver,
    hand: &HandId,
    select_handle: &str,
    submit_handle: &str,
) -> TestResult {
    let act = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Select {
                        handle: select_handle.to_owned(),
                        value: "enterprise tier".to_owned(),
                    },
                    ActKind::WaitForText {
                        text: "Choose your billing tier".to_owned(),
                        absent: false,
                        timeout_ms: 100,
                    },
                    ActKind::WaitForText {
                        text: "Ghost Text".to_owned(),
                        absent: true,
                        timeout_ms: 100,
                    },
                    ActKind::WaitForUrl {
                        pattern: "data:text/html".to_owned(),
                        timeout_ms: 100,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#target-section select".to_owned(),
                        timeout_ms: 100,
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act.applied, 5);
    // Each rejected batch must stop before it can change the selected tier.
    verify_unsupported_eco_input(driver, hand, select_handle, submit_handle).await?;

    let after_select = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                selector: Some("form.checkout".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let tier_node = after_select
        .nodes
        .iter()
        .find(|n| n.role == "combobox")
        .ok_or("missing tier node")?;
    assert_eq!(tier_node.value.as_deref(), Some("ent"));

    let bad_opt = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Select {
                        handle: select_handle.to_owned(),
                        value: "nonexistent".to_owned(),
                    }],
                },
            )
            .await,
        "invalid native eco option",
    )?;
    assert!(matches!(bad_opt, SahasraError::TargetNotActionable(_)));

    assert!(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForText {
                        text: "Not On Page".to_owned(),
                        absent: false,
                        timeout_ms: 50,
                    }],
                },
            )
            .await
            .is_err()
    );
    assert!(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: ".missing-class".to_owned(),
                        timeout_ms: 50,
                    }],
                },
            )
            .await
            .is_err()
    );
    Ok(())
}

// ============================================================================
// 3. Mock CDP Server Tests: Ring Buffer Eviction, Self-Healing & Eco Delegation
// ============================================================================

#[derive(Debug, Default)]
struct SelfHealMockState {
    phase: u8, // 0 = initial, 1 = unique re-render, 2 = ambiguous duplicate, 3 = removed
    detached_ids: Vec<i64>,
    clicked_backend_ids: Vec<i64>,
    hovered_coords: Vec<(f64, f64)>,
    selected_values: Vec<String>,
    scrolled_ids: Vec<i64>,
}

fn build_burst_events() -> Vec<Value> {
    let mut events = Vec::new();
    for i in 0..270_u32 {
        events.push(json!({
            "method": "Runtime.consoleAPICalled",
            "params": {
                "type": if i % 5 == 0 { "warning" } else { "log" },
                "args": [{ "type": "string", "value": format!("msg-{i}") }],
                "timestamp": 1_700_000_000_000.0 + f64::from(i),
                "stackTrace": {
                    "callFrames": [{ "url": "https://app.test/main.js", "lineNumber": i }]
                }
            }
        }));
    }
    events.push(json!({
        "method": "Runtime.exceptionThrown",
        "params": {
            "timestamp": 1_700_000_009_999.0,
            "exceptionDetails": {
                "text": "Uncaught",
                "lineNumber": 88,
                "url": "https://app.test/main.js",
                "exception": {
                    "type": "object",
                    "subtype": "error",
                    "description": "TypeError: exploded"
                }
            }
        }
    }));
    events.push(json!({
        "method": "Network.requestWillBeSent",
        "params": {
            "requestId": "req-1",
            "request": { "method": "GET", "url": "https://api.test/ok" },
            "type": "Fetch",
            "timestamp": 10.0,
            "wallTime": 1_700_000_000.0
        }
    }));
    events.push(json!({
        "method": "Network.responseReceived",
        "params": {
            "requestId": "req-1",
            "type": "Fetch",
            "timestamp": 10.045,
            "response": { "status": 200, "mimeType": "application/json", "url": "https://api.test/ok" }
        }
    }));
    events.push(json!({
        "method": "Network.requestWillBeSent",
        "params": {
            "requestId": "req-2",
            "request": { "method": "POST", "url": "https://api.test/fail" },
            "type": "Fetch",
            "timestamp": 11.0,
            "wallTime": 1_700_000_001.0
        }
    }));
    events.push(json!({
        "method": "Network.loadingFailed",
        "params": {
            "requestId": "req-2",
            "type": "Fetch",
            "timestamp": 11.02,
            "errorText": "net::ERR_FAILED"
        }
    }));
    events
}

fn handle_self_heal_cdp_rpc(
    st: &mut SelfHealMockState,
    id: u64,
    method: &str,
    params: &Value,
) -> (Value, Vec<Value>) {
    match method {
        "Test.emitBurst" => (
            json!({ "id": id, "result": { "ok": true } }),
            build_burst_events(),
        ),
        "Accessibility.getFullAXTree" => {
            let nodes = match st.phase {
                0 => json!([
                    { "nodeId": "1", "backendDOMNodeId": 1, "role": { "value": "RootWebArea" }, "name": { "value": "Heal" }, "childIds": ["2", "3", "4"] },
                    { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Save Draft" }, "backendDOMNodeId": 100 },
                    { "nodeId": "3", "role": { "value": "combobox" }, "name": { "value": "Region" }, "backendDOMNodeId": 101 },
                    { "nodeId": "4", "role": { "value": "button" }, "name": { "value": "" }, "backendDOMNodeId": 102 }
                ]),
                1 => json!([
                    { "nodeId": "1", "backendDOMNodeId": 1, "role": { "value": "RootWebArea" }, "name": { "value": "Heal" }, "childIds": ["2", "3"] },
                    { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Save Draft" }, "backendDOMNodeId": 200 },
                    { "nodeId": "3", "role": { "value": "combobox" }, "name": { "value": "Region" }, "backendDOMNodeId": 201 }
                ]),
                2 => json!([
                    { "nodeId": "1", "backendDOMNodeId": 1, "role": { "value": "RootWebArea" }, "name": { "value": "Heal" }, "childIds": ["2", "3"] },
                    { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Save Draft" }, "backendDOMNodeId": 300 },
                    { "nodeId": "3", "role": { "value": "button" }, "name": { "value": "Save Draft" }, "backendDOMNodeId": 301 }
                ]),
                _ => json!([
                    { "nodeId": "1", "backendDOMNodeId": 1, "role": { "value": "RootWebArea" }, "name": { "value": "Heal" }, "childIds": [] }
                ]),
            };
            (
                json!({ "id": id, "result": { "nodes": nodes } }),
                Vec::new(),
            )
        }
        "DOM.scrollIntoViewIfNeeded" => {
            let bid = params["backendNodeId"].as_i64().unwrap_or(0);
            let resp = if st.detached_ids.contains(&bid) {
                json!({ "id": id, "error": { "code": -32000, "message": "Could not find node with given id" } })
            } else {
                st.scrolled_ids.push(bid);
                json!({ "id": id, "result": {} })
            };
            (resp, Vec::new())
        }
        "DOM.getBoxModel" => {
            let bid = params["backendNodeId"].as_i64().unwrap_or(0);
            let resp = if st.detached_ids.contains(&bid) {
                json!({ "id": id, "error": { "code": -32000, "message": "No node with given id found" } })
            } else {
                st.clicked_backend_ids.push(bid);
                let x = f64::from(i32::try_from(bid).unwrap_or(100));
                json!({
                    "id": id,
                    "result": { "model": { "content": [x, 50.0, x + 40.0, 50.0, x + 40.0, 70.0, x, 70.0] } }
                })
            };
            (resp, Vec::new())
        }
        "DOM.resolveNode" => {
            let bid = params["backendNodeId"].as_i64().unwrap_or(0);
            let resp = if st.detached_ids.contains(&bid) {
                json!({ "id": id, "error": { "code": -32000, "message": "Node is detached from document" } })
            } else {
                json!({ "id": id, "result": { "object": { "objectId": format!("obj-{bid}") } } })
            };
            (resp, Vec::new())
        }
        "Runtime.callFunctionOn" if params["arguments"][0]["value"] == "pointer" => (
            json!({ "id": id, "result": { "result": { "value": {"value": true} } } }),
            Vec::new(),
        ),
        "Runtime.callFunctionOn" => {
            let target = params["arguments"][0]["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            st.selected_values.push(target.clone());
            (
                json!({ "id": id, "result": { "result": { "value": { "ok": true, "value": target } } } }),
                Vec::new(),
            )
        }
        "Input.dispatchMouseEvent" => {
            if params["type"].as_str() == Some("mouseMoved") {
                let x = params["x"].as_f64().unwrap_or(0.0);
                let y = params["y"].as_f64().unwrap_or(0.0);
                st.hovered_coords.push((x, y));
            }
            (json!({ "id": id, "result": {} }), Vec::new())
        }
        "Runtime.evaluate" => {
            let expr = params["expression"].as_str().unwrap_or_default();
            let val = if expr.contains("u:window.location.href") {
                json!({ "u": "https://app.test/", "t": "Heal" })
            } else if expr == "window.location.href" {
                json!("https://app.test/")
            } else if expr == "document.title" {
                json!("Heal")
            } else {
                json!(true)
            };
            (
                json!({ "id": id, "result": { "result": { "value": val } } }),
                Vec::new(),
            )
        }
        "Page.captureScreenshot" => (
            json!({
                "id": id,
                "result": {
                    "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
                }
            }),
            Vec::new(),
        ),
        _ => (json!({ "id": id, "result": {} }), Vec::new()),
    }
}

async fn spawn_self_heal_and_devtools_cdp_server(
    state: Arc<Mutex<SelfHealMockState>>,
) -> TestResult<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let ws_url = format!("ws://{addr}/devtools/page/heal");

    let task = tokio::spawn(async move {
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
                    let method = req
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                    let (resp, events) = {
                        let mut st = state.lock().await;
                        handle_self_heal_cdp_rpc(&mut st, id, method, &params)
                    };
                    for ev in events {
                        let _ = sink.send(Message::Text(ev.to_string().into())).await;
                    }
                    if sink
                        .send(Message::Text(resp.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });

    Ok((ws_url, task))
}

async fn verify_cdp_ring_buffer_burst(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    driver.client().call("Test.emitBurst", json!({})).await?;
    let all_console = driver.console_logs(hand, &ConsoleQuery::default()).await?;
    assert_eq!(all_console.total_captured, 271);
    assert_eq!(all_console.entries.len(), 256);
    assert_eq!(
        all_console.entries.first().map(|e| e.text.as_str()),
        Some("msg-15")
    );
    assert_eq!(
        all_console.entries.last().map(|e| e.level.as_str()),
        Some("exception")
    );
    assert!(
        all_console
            .entries
            .iter()
            .any(|e| e.level == "warn" && e.url.as_deref() == Some("https://app.test/main.js")),
        "expected CDP `warning` normalized to `warn` with stackTrace URL"
    );

    let err_only = driver
        .console_logs(
            hand,
            &ConsoleQuery {
                level: Some("error".to_owned()),
                limit: None,
                clear: true,
            },
        )
        .await?;
    assert_eq!(err_only.entries.len(), 1);
    assert_eq!(err_only.entries[0].text, "TypeError: exploded");
    assert_eq!(err_only.entries[0].line, Some(88));
    assert_eq!(
        driver
            .console_logs(hand, &ConsoleQuery::default())
            .await?
            .total_captured,
        0
    );

    let net_all = driver.network_logs(hand, &NetworkQuery::default()).await?;
    assert_eq!(net_all.total_captured, 2);
    assert_eq!(net_all.entries[0].status, Some(200));
    assert_eq!(net_all.entries[0].duration_ms, Some(45));
    assert!(net_all.entries[1].failed);
    assert_eq!(
        net_all.entries[1].error_text.as_deref(),
        Some("net::ERR_FAILED")
    );
    Ok(())
}

async fn verify_cdp_self_healing_states(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    state: &Arc<Mutex<SelfHealMockState>>,
) -> TestResult {
    let snap = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let save_handle = snap
        .nodes
        .iter()
        .find(|n| n.name == "Save Draft")
        .map(|n| n.handle.clone())
        .ok_or("missing Save Draft")?;
    let region_handle = snap
        .nodes
        .iter()
        .find(|n| n.name == "Region")
        .map(|n| n.handle.clone())
        .ok_or("missing Region")?;
    let unnamed_handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name.is_empty())
        .map(|n| n.handle.clone())
        .ok_or("missing unnamed button")?;

    {
        let mut st = state.lock().await;
        st.phase = 1;
        st.detached_ids = vec![100, 101, 102];
    }

    let healed_act = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Click {
                        handle: save_handle.clone(),
                    },
                    ActKind::Select {
                        handle: region_handle,
                        value: "us-west".to_owned(),
                    },
                    ActKind::Hover {
                        handle: save_handle.clone(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(healed_act.applied, 3);
    {
        let st = state.lock().await;
        assert!(st.clicked_backend_ids.contains(&200));
        assert_eq!(st.selected_values, vec!["us-west"]);
        assert!(st.scrolled_ids.contains(&200));
    }

    let unnamed_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: unnamed_handle,
                    }],
                },
            )
            .await,
        "unnamed detached node",
    )?;
    assert!(unnamed_err.to_string().contains(STALE_ELEMENT_REF_CODE));

    {
        let mut st = state.lock().await;
        st.phase = 2;
        st.detached_ids.push(200);
    }
    let ambig_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: save_handle.clone(),
                    }],
                },
            )
            .await,
        "ambiguous detached node",
    )?;
    assert!(ambig_err.to_string().contains(STALE_ELEMENT_REF_CODE));
    assert!(ambig_err.to_string().contains("ambiguous"));

    state.lock().await.phase = 3;
    let zero_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: save_handle,
                    }],
                },
            )
            .await,
        "zero-match detached node",
    )?;
    assert!(zero_err.to_string().contains(STALE_ELEMENT_REF_CODE));
    Ok(())
}

#[tokio::test]
async fn cdp_ring_buffers_self_healing_and_eco_delegation() -> TestResult {
    let state = Arc::new(Mutex::new(SelfHealMockState::default()));
    let (ws_url, server) = spawn_self_heal_and_devtools_cdp_server(Arc::clone(&state)).await?;

    let driver = ChromiumCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("h1");
    verify_cdp_ring_buffer_burst(&driver, &hand).await?;
    verify_cdp_self_healing_states(&driver, &hand, &state).await?;
    driver.close().await?;

    let obscura = ObscuraCdpDriver::connect(&ws_url).await?;
    obscura.client().call("Test.emitBurst", json!({})).await?;
    assert_eq!(
        obscura
            .console_logs(&hand, &ConsoleQuery::default())
            .await?
            .total_captured,
        271
    );
    assert_eq!(
        obscura
            .network_logs(&hand, &NetworkQuery::default())
            .await?
            .total_captured,
        2
    );
    let shot = obscura
        .capture_screenshot(&hand, &ScreenshotRequest::default())
        .await?;
    assert_eq!((shot.width, shot.height), (1, 1));
    obscura.close().await?;

    let lite = LiteChromiumDriver::connect(&ws_url, LiteChromiumConfig::default()).await?;
    lite.client().call("Test.emitBurst", json!({})).await?;
    assert_eq!(
        lite.console_logs(&hand, &ConsoleQuery::default())
            .await?
            .total_captured,
        271
    );
    lite.close().await?;

    server.abort();
    Ok(())
}

// ============================================================================
// 4. Real Chromium E2E Test (DevTools, Rich Actions, Scoping & Self-Healing)
// ============================================================================

const WAVE_L_FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Wave L E2E Fixture</title>
  <style>
    body { margin: 0; padding: 24px; font-family: sans-serif; min-height: 2200px; background: #f8fafc; }
    #clip-card { width: 260px; height: 120px; background: #2563eb; color: #fff; padding: 12px; box-sizing: border-box; margin-bottom: 16px; }
    #target-section, #other-section { padding: 12px; border: 1px solid #cbd5e1; margin-bottom: 12px; }
    button, select { padding: 8px 12px; font-size: 14px; margin: 4px; }
  </style>
</head>
<body>
  <div id="clip-card">Screenshot Clip Card</div>

  <section id="target-section">
    <h2>Target Section</h2>
    <button id="target-btn" type="button">Target Section Action</button>
    <button id="hover-btn" type="button">Hover Me</button>
    <label for="plan-select">Plan</label>
    <select id="plan-select">
      <option value="starter">Starter Tier</option>
      <option value="pro">Pro Tier</option>
      <option value="enterprise">Enterprise Tier</option>
    </select>
  </section>

  <section id="other-section">
    <h2>Outside Section</h2>
    <button id="outside-btn" type="button">Outside Section Action</button>
    <div id="heal-container">
      <button id="heal-btn" type="button">Heal Unique Action</button>
      <input id="heal-input" type="text" aria-label="Heal Note" />
    </div>
    <div id="dup-container">
      <button id="dup-btn" type="button">Duplicate Action</button>
    </div>
  </section>

  <div id="async-zone"></div>

  <script>
    window.__hovered = 0;
    window.__selectEvents = [];
    window.__targetClicks = 0;
    window.__healedClicks = 0;
    window.__dupClicks = 0;
    window.__wheelCount = 0;

    document.getElementById('target-btn').addEventListener('click', () => {
      window.__targetClicks += 1;
    });

    const hoverBtn = document.getElementById('hover-btn');
    hoverBtn.addEventListener('mouseover', () => { window.__hovered += 1; });
    hoverBtn.addEventListener('wheel', () => { window.__wheelCount += 1; });

    const planSelect = document.getElementById('plan-select');
    planSelect.addEventListener('input', () => { window.__selectEvents.push('input:' + planSelect.value); });
    planSelect.addEventListener('change', () => { window.__selectEvents.push('change:' + planSelect.value); });

    window.rerenderUniqueHealButton = () => {
      const box = document.getElementById('heal-container');
      box.innerHTML = '';
      const fresh = document.createElement('button');
      fresh.type = 'button';
      fresh.id = 'heal-btn-v2';
      fresh.textContent = 'Heal Unique Action';
      fresh.addEventListener('click', () => { window.__healedClicks += 1; });
      const freshInput = document.createElement('input');
      freshInput.type = 'text';
      freshInput.id = 'heal-input-v2';
      freshInput.setAttribute('aria-label', 'Heal Note');
      box.appendChild(fresh);
      box.appendChild(freshInput);
      return true;
    };

    window.rerenderAmbiguousDuplicateButtons = () => {
      const box = document.getElementById('dup-container');
      box.innerHTML = '';
      for (let i = 0; i < 2; i++) {
        const b = document.createElement('button');
        b.type = 'button';
        b.textContent = 'Duplicate Action';
        b.addEventListener('click', () => { window.__dupClicks += 1; });
        box.appendChild(b);
      }
      return true;
    };
  </script>
</body>
</html>"#;

fn standard_chrome_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.extend([
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ]);
    }
    candidates.extend([
        PathBuf::from("/usr/bin/google-chrome"),
        PathBuf::from("/usr/bin/google-chrome-stable"),
        PathBuf::from("/usr/bin/chromium"),
        PathBuf::from("/usr/bin/chromium-browser"),
        PathBuf::from("/snap/bin/chromium"),
    ]);
    candidates
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_chrome_binary() -> TestResult<Option<PathBuf>> {
    if let Some(raw_env) = std::env::var_os(CHROMIUM_BIN_ENV)
        && !raw_env.to_string_lossy().trim().is_empty()
    {
        let p = PathBuf::from(raw_env);
        if is_executable_file(&p) {
            return Ok(Some(p));
        }
    }
    for cand in standard_chrome_candidates() {
        if is_executable_file(&cand) {
            return Ok(Some(cand));
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
            ] {
                let cand = dir.join(name);
                if is_executable_file(&cand) {
                    return Ok(Some(cand));
                }
            }
        }
    }
    if std::env::var(CHROME_REQUIRED_ENV).ok().as_deref() == Some("1") {
        return Err(format!("{CHROME_REQUIRED_ENV}=1 set, but no Chrome binary found").into());
    }
    Ok(None)
}

fn allocate_ephemeral_port() -> TestResult<u16> {
    let l = StdTcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    drop(l);
    Ok(port)
}

fn create_temp_profile_dir() -> TestResult<PathBuf> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("sahasra-wave-l-e2e-{pid}-{nanos}-{seq}"));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

struct ChromeGuard {
    child: Option<Child>,
    debug_port: u16,
    user_data_dir: PathBuf,
}

impl ChromeGuard {
    fn spawn(chrome_bin: &Path) -> TestResult<Self> {
        let debug_port = allocate_ephemeral_port()?;
        let user_data_dir = create_temp_profile_dir()?;
        let mut args = vec![
            "--headless=new".to_owned(),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--disable-background-networking".to_owned(),
            "--disable-component-extensions-with-background-pages".to_owned(),
            "--disable-default-apps".to_owned(),
            "--disable-sync".to_owned(),
            "--metrics-recording-only".to_owned(),
            "--password-store=basic".to_owned(),
            "--use-mock-keychain".to_owned(),
            "--window-size=1280,720".to_owned(),
        ];
        if cfg!(target_os = "linux") {
            args.push("--disable-dev-shm-usage".to_owned());
            args.push("--disable-gpu".to_owned());
            if std::env::var_os("CI").is_some()
                || std::env::var(CHROMIUM_NO_SANDBOX_ENV).ok().as_deref() == Some("1")
            {
                args.push("--no-sandbox".to_owned());
                args.push("--disable-setuid-sandbox".to_owned());
            }
        }
        args.push(format!("--remote-debugging-port={debug_port}"));
        args.push(format!("--user-data-dir={}", user_data_dir.display()));
        args.push("about:blank".to_owned());

        let child = Command::new(chrome_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        Ok(Self {
            child: Some(child),
            debug_port,
            user_data_dir,
        })
    }

    async fn wait_for_page_ws_url(&mut self) -> TestResult<String> {
        let endpoint = format!("http://127.0.0.1:{}/json/list", self.debug_port);
        let client = Client::builder(TokioExecutor::new()).build_http::<Empty<Bytes>>();
        let deadline = Instant::now() + Duration::from_secs(20);

        while Instant::now() < deadline {
            if let Ok(Ok(resp)) = tokio::time::timeout(
                Duration::from_secs(2),
                client.get(endpoint.parse::<hyper::Uri>()?),
            )
            .await
                && resp.status().is_success()
                && let Ok(collected) = resp.into_body().collect().await
                && let Ok(Value::Array(targets)) = serde_json::from_slice(&collected.to_bytes())
                && let Some(ws) = targets.iter().find_map(|t| {
                    let is_page = t.get("type").and_then(Value::as_str) == Some("page");
                    let is_dt = t
                        .get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| u.starts_with("devtools://"));
                    (is_page && !is_dt)
                        .then(|| t.get("webSocketDebuggerUrl").and_then(Value::as_str))
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
            {
                return Ok(ws);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err("timed out waiting for Chrome DevTools page target".into())
    }
}

impl Drop for ChromeGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.user_data_dir);
    }
}

async fn start_wave_l_fixture_server() -> TestResult<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr: SocketAddr = listener.local_addr()?;
    let base_url = format!("http://{addr}/");

    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0_u8; 4096];
                let Ok(Ok(n)) =
                    tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await
                else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = match path {
                    "/" | "/index.html" => {
                        http_reply("200 OK", "text/html; charset=utf-8", WAVE_L_FIXTURE_HTML)
                    }
                    "/api/ok" => http_reply("200 OK", "application/json", r#"{"ok":true}"#),
                    "/api/missing" => {
                        http_reply("404 Not Found", "text/plain; charset=utf-8", "missing")
                    }
                    "/favicon.ico" => {
                        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    }
                    _ => http_reply("404 Not Found", "text/plain; charset=utf-8", "not found"),
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    Ok((base_url, task))
}

fn http_reply(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn decode_b64_head(b64: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut pad = 0usize;
    for byte in b64.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            pad += 1;
            buf[len] = 0;
            len += 1;
        } else {
            let v = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => break,
            };
            buf[len] = v;
            len += 1;
        }
        if len == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad == 0 {
                out.push((buf[2] << 6) | buf[3]);
            }
            len = 0;
            pad = 0;
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

async fn verify_live_console_and_network(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let _ = driver
        .console_logs(
            hand,
            &ConsoleQuery {
                clear: true,
                ..ConsoleQuery::default()
            },
        )
        .await?;
    let _ = driver
        .network_logs(
            hand,
            &NetworkQuery {
                clear: true,
                ..NetworkQuery::default()
            },
        )
        .await?;

    let dead_port = allocate_ephemeral_port()?;
    let script = format!(
        r"(async () => {{
            console.log('wave_l_info', 42);
            console.warn('wave_l_warn');
            console.error('wave_l_err');
            setTimeout(() => {{ throw new Error('wave_l_uncaught'); }}, 0);
            await fetch('/api/ok');
            await fetch('/api/missing');
            try {{ await fetch('http://127.0.0.1:{dead_port}/unreachable'); }} catch (_) {{}}
            return true;
        }})()"
    );
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Eval { expression: script },
                    ActKind::WaitMs { ms: 150 },
                ],
            },
        )
        .await?;

    verify_live_console_assertions(driver, hand).await?;
    verify_live_network_assertions(driver, hand).await
}

async fn verify_live_console_assertions(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let all_console = driver.console_logs(hand, &ConsoleQuery::default()).await?;
    assert!(
        all_console
            .entries
            .iter()
            .any(|e| e.level == "log" && e.text.contains("wave_l_info 42")),
        "missing console.log entry: {:?}",
        all_console.entries
    );
    assert!(
        all_console
            .entries
            .iter()
            .any(|e| e.level == "warn" && e.text.contains("wave_l_warn")),
        "missing normalized warn entry: {:?}",
        all_console.entries
    );

    let err_and_exc = driver
        .console_logs(
            hand,
            &ConsoleQuery {
                level: Some("error".to_owned()),
                limit: None,
                clear: false,
            },
        )
        .await?;
    assert!(
        err_and_exc
            .entries
            .iter()
            .any(|e| e.level == "error" && e.text.contains("wave_l_err")),
        "missing console.error entry: {:?}",
        err_and_exc.entries
    );
    assert!(
        err_and_exc
            .entries
            .iter()
            .any(|e| e.level == "exception" && e.text.contains("wave_l_uncaught")),
        "missing uncaught exception entry: {:?}",
        err_and_exc.entries
    );

    let limited = driver
        .console_logs(
            hand,
            &ConsoleQuery {
                level: None,
                limit: Some(2),
                clear: true,
            },
        )
        .await?;
    assert_eq!(limited.entries.len(), 2);
    assert!(limited.total_captured >= 4);
    assert_eq!(
        driver
            .console_logs(hand, &ConsoleQuery::default())
            .await?
            .total_captured,
        0
    );
    Ok(())
}

async fn verify_live_network_assertions(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let ok_net = driver
        .network_logs(
            hand,
            &NetworkQuery {
                url_contains: Some("API/OK".to_owned()),
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert!(
        ok_net.entries.iter().any(|e| e.status == Some(200)),
        "expected HTTP 200 for /api/ok, got {:?}",
        ok_net.entries
    );

    let err_404 = driver
        .network_logs(
            hand,
            &NetworkQuery {
                status_min: Some(400),
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert!(
        err_404
            .entries
            .iter()
            .any(|e| e.status == Some(404) && e.url.contains("/api/missing")),
        "expected HTTP 404 for /api/missing, got {:?}",
        err_404.entries
    );

    let failed_net = driver
        .network_logs(
            hand,
            &NetworkQuery {
                failed_only: true,
                clear: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert!(
        failed_net
            .entries
            .iter()
            .any(|e| e.failed && e.url.contains("/unreachable") && e.error_text.is_some()),
        "expected failed request entry for closed port, got {:?}",
        failed_net.entries
    );
    assert_eq!(
        driver
            .network_logs(hand, &NetworkQuery::default())
            .await?
            .total_captured,
        0
    );
    Ok(())
}

async fn verify_live_screenshots(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let viewport = driver
        .capture_screenshot(hand, &ScreenshotRequest::default())
        .await?;
    assert_eq!(viewport.format, "png");
    assert_eq!(viewport.mime_type, "image/png");
    assert!(viewport.width > 0 && viewport.height > 0);
    assert!(viewport.byte_len > 100);
    assert_eq!(
        &decode_b64_head(&viewport.data_b64)[..4],
        &[0x89, b'P', b'N', b'G']
    );

    let full_page = driver
        .capture_screenshot(
            hand,
            &ScreenshotRequest {
                full_page: true,
                format: "png".to_owned(),
                quality: None,
                selector: None,
            },
        )
        .await?;
    assert!(
        full_page.height > viewport.height,
        "expected full_page height ({}) > viewport height ({})",
        full_page.height,
        viewport.height
    );

    let clipped = driver
        .capture_screenshot(
            hand,
            &ScreenshotRequest {
                full_page: false,
                format: "png".to_owned(),
                quality: None,
                selector: Some("#clip-card".to_owned()),
            },
        )
        .await?;
    assert!(
        clipped.width > 0 && clipped.width < viewport.width && clipped.height < viewport.height,
        "expected clipped element dimensions ({}x{}) smaller than viewport ({}x{})",
        clipped.width,
        clipped.height,
        viewport.width,
        viewport.height
    );

    let jpeg = driver
        .capture_screenshot(
            hand,
            &ScreenshotRequest {
                full_page: false,
                format: "jpeg".to_owned(),
                quality: Some(55),
                selector: None,
            },
        )
        .await?;
    assert_eq!(jpeg.format, "jpeg");
    assert_eq!(jpeg.mime_type, "image/jpeg");
    assert!(jpeg.width > 0 && jpeg.height > 0 && jpeg.byte_len > 100);
    assert_eq!(&decode_b64_head(&jpeg.data_b64)[..2], &[0xFF, 0xD8]);

    assert!(
        driver
            .capture_screenshot(
                hand,
                &ScreenshotRequest {
                    selector: Some("#nonexistent-clip".to_owned()),
                    ..ScreenshotRequest::default()
                },
            )
            .await
            .is_err()
    );
    assert!(matches!(
        driver
            .capture_screenshot(
                hand,
                &ScreenshotRequest {
                    format: "bmp".to_owned(),
                    ..ScreenshotRequest::default()
                },
            )
            .await,
        Err(SahasraError::InvalidConfig(_))
    ));
    Ok(())
}

async fn verify_live_scoped_and_rich_actions(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
) -> TestResult {
    let full = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    assert!(full.text.contains("Target Section Action"));
    assert!(full.text.contains("Outside Section Action"));

    let scoped = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                selector: Some("#target-section".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(scoped.text.contains("Target Section Action"));
    assert!(
        !scoped.text.contains("Outside Section Action"),
        "scoped snapshot leaked outside section:\n{}",
        scoped.text
    );
    assert!(
        driver
            .snapshot(
                hand,
                &SnapshotRequest {
                    selector: Some("#does-not-exist".to_owned()),
                    ..SnapshotRequest::default()
                },
            )
            .await
            .is_err()
    );

    let target_btn = scoped
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Target Section Action")
        .map(|n| n.handle.clone())
        .ok_or("missing Target Section Action")?;
    let hover_btn = scoped
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Hover Me")
        .map(|n| n.handle.clone())
        .ok_or("missing Hover Me")?;
    let select_handle = scoped
        .nodes
        .iter()
        .find(|n| n.role == "combobox")
        .map(|n| n.handle.clone())
        .ok_or("missing Plan select")?;

    let res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Click { handle: target_btn },
                    ActKind::Hover {
                        handle: hover_btn.clone(),
                    },
                    ActKind::Select {
                        handle: select_handle.clone(),
                        value: "pro".to_owned(),
                    },
                    ActKind::Select {
                        handle: select_handle.clone(),
                        value: "Enterprise Tier".to_owned(),
                    },
                    ActKind::Scroll {
                        handle: Some(hover_btn),
                        delta_x: 0,
                        delta_y: 80,
                    },
                    ActKind::Scroll {
                        handle: None,
                        delta_x: 0,
                        delta_y: 450,
                    },
                    ActKind::Eval {
                        expression: "({ hovered: window.__hovered, targetClicks: window.__targetClicks, wheel: window.__wheelCount, scrollY: window.scrollY, selected: document.getElementById('plan-select').value, events: window.__selectEvents })".to_owned(),
                    },
                ],
            },
        )
        .await?;
    let state = res.eval_results.first().ok_or("missing eval summary")?;
    assert_eq!(state["targetClicks"].as_i64(), Some(1));
    assert!(state["hovered"].as_i64().unwrap_or(0) >= 1);
    assert!(state["scrollY"].as_f64().unwrap_or(0.0) >= 400.0);
    assert_eq!(state["selected"].as_str(), Some("enterprise"));
    assert_eq!(
        state["events"],
        json!([
            "input:pro",
            "change:pro",
            "input:enterprise",
            "change:enterprise"
        ])
    );

    assert!(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Select {
                        handle: select_handle,
                        value: "nonexistent-tier".to_owned(),
                    }],
                },
            )
            .await
            .is_err()
    );
    Ok(())
}

async fn verify_live_selector_states(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    use SelectorState::{Attached, Detached, Hidden, Visible};
    let eval = |js: &str| ActRequest {
        actions: vec![ActKind::Eval {
            expression: js.to_owned(),
        }],
    };
    driver.act(hand, &eval(r#"document.body.insertAdjacentHTML('beforeend',
        '<div class="wait-probe" hidden>hidden first</div><div class="wait-probe" id="wait-box" style="visibility:hidden">ready</div>')"#)).await?;
    for state in [Attached, Hidden] {
        driver
            .act(hand, &selector_request(".wait-probe", state, 500))
            .await?;
    }
    for state in [Visible, Detached] {
        let err = expect_err(
            driver
                .act(hand, &selector_request(".wait-probe", state, 120))
                .await,
            "hidden but attached",
        )?;
        assert!(err.to_string().contains("timed out"), "{err}");
    }
    driver.act(hand, &eval("setTimeout(() => document.getElementById('wait-box').style.visibility='visible', 100)")).await?;
    driver
        .act(hand, &selector_request(".wait-probe", Visible, 3000))
        .await?;
    assert!(
        driver
            .act(hand, &selector_request(".wait-probe", Hidden, 120))
            .await
            .is_err()
    );
    driver.act(hand, &eval("document.getElementById('wait-box').style.cssText='width:0;height:0;overflow:hidden'")).await?;
    driver
        .act(hand, &selector_request(".wait-probe", Hidden, 500))
        .await?;
    driver.act(hand, &eval("setTimeout(() => document.querySelectorAll('.wait-probe').forEach(el => el.remove()), 100)")).await?;
    driver
        .act(hand, &selector_request(".wait-probe", Detached, 3000))
        .await?;
    driver
        .act(hand, &selector_request(".wait-probe", Hidden, 500))
        .await?;
    for state in [Hidden, Detached] {
        let err = expect_err(
            driver.act(hand, &selector_request("[", state, 1000)).await,
            "invalid CSS",
        )?;
        assert!(!err.to_string().contains("timed out"), "{err}");
    }
    Ok(())
}

async fn verify_live_waits_and_self_healing(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
) -> TestResult {
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Eval {
                        expression: "(() => { setTimeout(() => { const z = document.getElementById('async-zone'); z.innerHTML = '<div id=\"late-badge\">Async Ready</div>'; history.pushState({}, '', '/step-complete'); }, 100); return true; })()".to_owned(),
                    },
                    ActKind::WaitForText {
                        text: "Async Ready".to_owned(),
                        absent: false,
                        timeout_ms: 3_000,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#late-badge".to_owned(),
                        timeout_ms: 3_000,
                    },
                    ActKind::WaitForUrl {
                        pattern: "/step-complete".to_owned(),
                        timeout_ms: 3_000,
                    },
                    ActKind::Eval {
                        expression: "(() => { setTimeout(() => { document.getElementById('async-zone').innerHTML = ''; }, 100); return true; })()".to_owned(),
                    },
                    ActKind::WaitForText {
                        text: "Async Ready".to_owned(),
                        absent: true,
                        timeout_ms: 3_000,
                    },
                ],
            },
        )
        .await?;

    let full2 = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let heal_handle = full2
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Heal Unique Action")
        .map(|n| n.handle.clone())
        .ok_or("missing Heal Unique Action")?;
    let heal_input_handle = full2
        .nodes
        .iter()
        .find(|n| n.role == "textbox" && n.name == "Heal Note")
        .map(|n| n.handle.clone())
        .ok_or("missing Heal Note input")?;
    let dup_handle = full2
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Duplicate Action")
        .map(|n| n.handle.clone())
        .ok_or("missing Duplicate Action")?;

    let heal_res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Eval {
                        expression: "window.rerenderUniqueHealButton()".to_owned(),
                    },
                    ActKind::Click {
                        handle: heal_handle,
                    },
                    ActKind::Type {
                        handle: heal_input_handle,
                        text: "HEALED_OK".to_owned(),
                        submit: false,
                    },
                    ActKind::Eval {
                        expression: "({ clicks: window.__healedClicks, val: document.getElementById('heal-input-v2').value })".to_owned(),
                    },
                ],
            },
        )
        .await?;
    let healed_summary = heal_res
        .eval_results
        .last()
        .ok_or("missing healed summary")?;
    assert_eq!(healed_summary["clicks"].as_i64(), Some(1));
    assert_eq!(healed_summary["val"].as_str(), Some("HEALED_OK"));

    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "window.rerenderAmbiguousDuplicateButtons()".to_owned(),
                }],
            },
        )
        .await?;
    let dup_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: dup_handle }],
                },
            )
            .await,
        "ambiguous duplicate live button",
    )?;
    assert!(
        dup_err.to_string().contains(STALE_ELEMENT_REF_CODE),
        "expected STALE_ELEMENT_REF on ambiguous detached target, got: {dup_err}"
    );
    let dup_clicks = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "window.__dupClicks".to_owned(),
                }],
            },
        )
        .await?;
    assert_eq!(
        dup_clicks.eval_results.first().and_then(Value::as_i64),
        Some(0)
    );
    Ok(())
}

#[tokio::test]
async fn real_chromium_wave_l_devtools_rich_actions_scoping_and_self_healing() -> TestResult {
    let Some(chrome_bin) = resolve_chrome_binary()? else {
        eprintln!("SKIP real_chromium_wave_l_e2e: no Chrome/Chromium binary found");
        return Ok(());
    };

    let (base_url, server_task) = start_wave_l_fixture_server().await?;
    let mut chrome = ChromeGuard::spawn(&chrome_bin)?;
    let ws_url = chrome.wait_for_page_ws_url().await?;
    let driver = ChromiumCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("wl1");

    driver.navigate(&base_url).await?;
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::WaitForSelector {
                    state: sahasra_core::SelectorState::Attached,
                    selector: "#target-section".to_owned(),
                    timeout_ms: 10_000,
                }],
            },
        )
        .await?;

    verify_live_console_and_network(&driver, &hand).await?;
    verify_live_screenshots(&driver, &hand).await?;
    verify_live_scoped_and_rich_actions(&driver, &hand).await?;
    verify_live_waits_and_self_healing(&driver, &hand).await?;
    verify_live_selector_states(&driver, &hand).await?;

    driver.close().await?;
    drop(chrome);
    server_task.abort();
    Ok(())
}

async fn spawn_eco_fallback_cdp_server(
    recorded_evals: Arc<Mutex<Vec<String>>>,
) -> TestResult<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let ws_url = format!("ws://{addr}/devtools/page/eco-fallback");

    let server = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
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
            let method = req
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

            let resp = match method {
                "Accessibility.getFullAXTree" => json!({
                    "id": id,
                    "error": { "code": -32601, "message": "Method not found" }
                }),
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or_default().to_owned();
                    recorded_evals.lock().await.push(expr.clone());
                    let val = if expr == "window.location.href" {
                        json!("https://eco.test/checkout")
                    } else if expr == "document.title" {
                        json!("Eco Checkout")
                    } else if expr.contains("u:window.location.href") {
                        json!({ "u": "https://eco.test/checkout", "t": "Eco Checkout" })
                    } else if expr.contains("missing-section") {
                        json!({ "__sahasra_missing_selector": true })
                    } else if expr.contains("__sahasraEcoNextId") {
                        json!([
                            { "role": "button", "name": "Hover Target", "focusable": true, "backend_dom_node_id": 11 },
                            { "role": "combobox", "name": "Tier", "value": "starter", "focusable": true, "backend_dom_node_id": 12 }
                        ])
                    } else if expr.contains("innerText") {
                        json!("Eco Checkout Ready")
                    } else if expr.starts_with("Boolean(document.querySelector(") {
                        json!(true)
                    } else if expr.contains("window.scrollBy") {
                        json!(null)
                    } else {
                        json!({ "ok": true })
                    };
                    json!({ "id": id, "result": { "result": { "value": val } } })
                }
                _ => json!({ "id": id, "result": {} }),
            };
            if sink
                .send(Message::Text(resp.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    Ok((ws_url, server))
}

#[tokio::test]
async fn eco_cdp_driver_dom_fallback_rich_actions_and_scoped_snapshot() -> TestResult {
    let recorded_evals: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (ws_url, server) = spawn_eco_fallback_cdp_server(Arc::clone(&recorded_evals)).await?;

    let driver = ObscuraCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("eco-fb");

    let scoped = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                selector: Some("#target-section".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert_eq!(scoped.nodes.len(), 2);

    assert!(
        driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    selector: Some("#missing-section".to_owned()),
                    ..SnapshotRequest::default()
                },
            )
            .await
            .is_err()
    );

    let hover_handle = scoped.nodes[0].handle.clone();
    let select_handle = scoped.nodes[1].handle.clone();

    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Hover {
                        handle: hover_handle.clone(),
                    },
                    ActKind::Select {
                        handle: select_handle,
                        value: "pro".to_owned(),
                    },
                    ActKind::Scroll {
                        handle: Some(hover_handle),
                        delta_x: 0,
                        delta_y: 120,
                    },
                    ActKind::Scroll {
                        handle: None,
                        delta_x: 0,
                        delta_y: 250,
                    },
                    ActKind::WaitForText {
                        text: "Eco Checkout Ready".to_owned(),
                        absent: false,
                        timeout_ms: 500,
                    },
                    ActKind::WaitForUrl {
                        pattern: "/checkout".to_owned(),
                        timeout_ms: 500,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#target-section".to_owned(),
                        timeout_ms: 500,
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act.applied, 7);

    let evals = recorded_evals.lock().await;
    assert!(evals.iter().any(|e| e.contains("mouseover")));
    assert!(evals.iter().any(|e| e.contains("window.scrollBy(0, 250)")));
    assert!(
        evals
            .iter()
            .any(|e| e.contains("dispatchEvent(new Event('change'"))
    );

    driver.close().await?;
    server.abort();
    Ok(())
}
