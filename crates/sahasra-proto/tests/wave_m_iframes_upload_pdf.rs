//! Wave M-1 integration & real Chromium E2E test suite for:
//! - Multi-iframe piercing snapshots (`SnapshotRequest.include_iframes`) across CDP & NativeHttpEco
//! - File upload (`ActKind::Upload` via `DOM.setFileInputFiles` with stale-ref self-healing)
//! - PDF export (`BrowserDriver::capture_pdf` via `Page.printToPDF`)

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
    ActKind, ActRequest, HandId, PdfExportRequest, SahasraError, SnapshotMode, SnapshotRequest,
};
use sahasra_proto::axtree::merge_iframe_ax_nodes;
use sahasra_proto::{
    BrowserDriver, ChromiumCdpDriver, LiteChromiumConfig, LiteChromiumDriver, MockBrowserDriver,
    MockPage, NativeHttpEcoDriver, ObscuraCdpDriver, RawAxNode, STALE_ELEMENT_REF_CODE,
    SnapshotEngine,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

const CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";
const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
const CHROMIUM_NO_SANDBOX_ENV: &str = "SAHASRA_CHROMIUM_NO_SANDBOX";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn expect_err<T>(res: Result<T, SahasraError>, ctx: &str) -> TestResult<SahasraError> {
    match res {
        Ok(_) => Err(format!("expected Err for {ctx}, got Ok").into()),
        Err(err) => Ok(err),
    }
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn create(filename: &str, contents: &[u8]) -> TestResult<Self> {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sahasra-wave-m-upload-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&dir)?;
        let path = dir.join(filename);
        fs::write(&path, contents)?;
        Ok(Self { path })
    }

    fn path_string(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}

fn decode_b64_full(b64: &str) -> Vec<u8> {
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
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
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
        }
    }
    out
}

// ============================================================================
// 1. MockBrowserDriver Tests (Upload + PDF Export)
// ============================================================================

#[tokio::test]
async fn mock_driver_upload_and_pdf_export() -> TestResult {
    let page = MockPage::new(
        "https://docs.example.com/upload",
        "Document Upload",
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Upload Center".to_owned(),
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Attach Resume".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
        ],
    );

    let driver = MockBrowserDriver::new().with_page(page);
    let hand = HandId::new("m1");
    driver.navigate("https://docs.example.com/upload").await?;
    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let upload_handle = snap
        .nodes
        .iter()
        .find(|n| n.name == "Attach Resume")
        .map(|n| n.handle.clone())
        .ok_or("missing upload handle")?;

    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Upload {
                    handle: upload_handle.clone(),
                    files: vec![
                        "/tmp/report-q4.pdf".to_owned(),
                        "/var/tmp/appendix.csv".to_owned(),
                    ],
                }],
            },
        )
        .await?;
    assert_eq!(act.applied, 1);
    assert_eq!(
        driver.recorded_uploads().await,
        vec![(
            upload_handle.clone(),
            vec![
                "/tmp/report-q4.pdf".to_owned(),
                "/var/tmp/appendix.csv".to_owned(),
            ]
        )]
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
    assert!(diff.changed);
    assert!(
        diff.text.contains("value=\"report-q4.pdf, appendix.csv\""),
        "expected uploaded basenames in diff:\n{}",
        diff.text
    );

    // Reject empty and blank file lists with InvalidConfig.
    let empty_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: upload_handle.clone(),
                        files: Vec::new(),
                    }],
                },
            )
            .await,
        "mock empty upload list",
    )?;
    assert!(matches!(empty_err, SahasraError::InvalidConfig(_)));

    let blank_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: upload_handle,
                        files: vec!["   ".to_owned()],
                    }],
                },
            )
            .await,
        "mock blank upload path",
    )?;
    assert!(matches!(blank_err, SahasraError::InvalidConfig(_)));

    let stale_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: "@m1:e999".to_owned(),
                        files: vec!["ok.txt".to_owned()],
                    }],
                },
            )
            .await,
        "mock stale upload handle",
    )?;
    assert!(stale_err.to_string().contains(STALE_ELEMENT_REF_CODE));

    // Mock PDF export returns valid `%PDF-1.4\n%%EOF\n` payload and validates scale.
    let pdf = driver
        .capture_pdf(&hand, &PdfExportRequest::default())
        .await?;
    assert_eq!(pdf.hand_id, hand);
    assert_eq!(pdf.mime_type, "application/pdf");
    let decoded = decode_b64_full(&pdf.data_b64);
    assert_eq!(decoded, b"%PDF-1.4\n%%EOF\n");
    assert_eq!(pdf.byte_len, decoded.len());

    let bad_scale = expect_err(
        driver
            .capture_pdf(
                &hand,
                &PdfExportRequest {
                    scale: Some(2.5),
                    ..PdfExportRequest::default()
                },
            )
            .await,
        "mock PDF invalid scale",
    )?;
    assert!(matches!(bad_scale, SahasraError::InvalidConfig(_)));

    let nan_scale = expect_err(
        driver
            .capture_pdf(
                &hand,
                &PdfExportRequest {
                    scale: Some(f64::NAN),
                    ..PdfExportRequest::default()
                },
            )
            .await,
        "mock PDF NaN scale",
    )?;
    assert!(matches!(nan_scale, SahasraError::InvalidConfig(_)));
    Ok(())
}

// ============================================================================
// 2. NativeHttpEcoDriver Tests (Inline srcdoc Iframes + Upload)
// ============================================================================

#[tokio::test]
async fn native_http_eco_srcdoc_iframes_and_upload() -> TestResult {
    let html = r#"<!doctype html>
<html>
<head><title>Native Eco Wave M</title></head>
<body>
  <h1>Main Workspace</h1>
  <label for="main-file">Main Attachment</label>
  <input id="main-file" type="file" />
  <section id="embed-zone">
    <iframe name="payment-widget" srcdoc="&lt;h2&gt;Widget Header&lt;/h2&gt;&lt;label for=&quot;card&quot;&gt;Card Number&lt;/label&gt;&lt;input id=&quot;card&quot; type=&quot;text&quot; /&gt;&lt;button type=&quot;button&quot;&gt;Pay Inside Frame&lt;/button&gt;&lt;iframe title=&quot;nested-doc&quot; srcdoc=&quot;&lt;button&gt;Nested Srcdoc Button&lt;/button&gt;&quot;&gt;&lt;/iframe&gt;"></iframe>
  </section>
  <section id="other-zone">
    <iframe srcdoc="<button>Outside Frame Button</button>"></iframe>
  </section>
</body>
</html>"#;

    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-m");
    driver
        .navigate(&format!("data:text/html;charset=utf-8,{html}"))
        .await?;

    // Default snapshot (`include_iframes: false`) excludes srcdoc iframe controls.
    let default_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        default_snap
            .nodes
            .iter()
            .any(|n| n.name == "Main Workspace")
    );
    assert!(
        default_snap
            .nodes
            .iter()
            .any(|n| n.name == "Main Attachment")
    );
    assert!(
        !default_snap
            .nodes
            .iter()
            .any(|n| n.name == "Pay Inside Frame"),
        "default snapshot nodes should exclude srcdoc controls: {:?}",
        default_snap.nodes
    );
    assert!(
        !default_snap
            .nodes
            .iter()
            .any(|n| n.name == "Nested Srcdoc Button"),
        "default snapshot nodes should exclude nested srcdoc controls: {:?}",
        default_snap.nodes
    );

    // Piercing snapshot (`include_iframes: true`) appends inline srcdoc iframe controls.
    let pierced = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(
        pierced
            .nodes
            .iter()
            .any(|n| n.role == "iframe" && n.name == "payment-widget")
    );
    assert!(pierced.nodes.iter().any(|n| n.name == "Card Number"));
    assert!(pierced.nodes.iter().any(|n| n.name == "Pay Inside Frame"));
    assert!(
        pierced
            .nodes
            .iter()
            .any(|n| n.role == "iframe" && n.name == "nested-doc")
    );
    assert!(
        pierced
            .nodes
            .iter()
            .any(|n| n.name == "Nested Srcdoc Button")
    );
    assert!(
        pierced
            .nodes
            .iter()
            .any(|n| n.name == "Outside Frame Button")
    );

    // Scoped snapshot + `include_iframes: true` keeps only iframes inside `#embed-zone`.
    let scoped = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                selector: Some("#embed-zone".to_owned()),
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(scoped.nodes.iter().any(|n| n.name == "Pay Inside Frame"));
    assert!(
        scoped
            .nodes
            .iter()
            .any(|n| n.name == "Nested Srcdoc Button")
    );
    assert!(
        !scoped
            .nodes
            .iter()
            .any(|n| n.name == "Outside Frame Button")
    );
    assert!(!scoped.nodes.iter().any(|n| n.name == "Main Workspace"));

    // Type inside srcdoc iframe input and upload on main-frame file input.
    let pierced_again = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let file_handle = pierced_again
        .nodes
        .iter()
        .find(|n| n.name == "Main Attachment")
        .map(|n| n.handle.clone())
        .ok_or("missing Main Attachment handle")?;
    let card_handle = pierced_again
        .nodes
        .iter()
        .find(|n| n.name == "Card Number")
        .map(|n| n.handle.clone())
        .ok_or("missing Card Number handle inside srcdoc iframe")?;

    let invoice_file = TempFileGuard::create("invoice.pdf", b"%PDF-1.4\n%%EOF\n")?;
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Upload {
                        handle: file_handle.clone(),
                        files: vec![invoice_file.path_string()],
                    },
                    ActKind::Type {
                        handle: card_handle,
                        text: "4242-0000".to_owned(),
                        submit: false,
                    },
                ],
            },
        )
        .await?;

    let updated = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(updated.text.contains("value=\"invoice.pdf\""));
    assert!(updated.text.contains("value=\"4242-0000\""));

    // Empty upload list rejected with InvalidConfig.
    let empty_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: file_handle,
                        files: Vec::new(),
                    }],
                },
            )
            .await,
        "native eco empty upload",
    )?;
    assert!(matches!(empty_err, SahasraError::InvalidConfig(_)));

    // PDF export is not supported by NativeHttpEcoDriver.
    let pdf_err = expect_err(
        driver
            .capture_pdf(&hand, &PdfExportRequest::default())
            .await,
        "native eco unsupported PDF export",
    )?;
    assert!(matches!(pdf_err, SahasraError::ProtocolError(_)));
    Ok(())
}

// ============================================================================
// 3. Mock CDP WebSocket Server Tests (Hot-Path Zero Overhead, Self-Healing Upload,
//    Partial Child Frame Failure Tolerance, PDF Params, Eco Delegation)
// ============================================================================

#[derive(Default)]
struct WaveMMockCdpState {
    methods: Vec<String>,
    uploaded_calls: Vec<Value>,
    pdf_params: Vec<Value>,
    fail_first_upload_as_stale: bool,
    upload_attempts: usize,
    pdf_b64: String,
    dom_fallback_mode: bool,
}

async fn spawn_wave_m_mock_cdp_server(
    state: Arc<Mutex<WaveMMockCdpState>>,
) -> TestResult<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let ws_url = format!("ws://{addr}/devtools/page/wave-m");

    let task = tokio::spawn(async move {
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
                .unwrap_or_default()
                .to_owned();
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

            let resp = {
                let mut st = state.lock().await;
                st.methods.push(method.clone());
                match method.as_str() {
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or_default();
                        let return_by_value = params["returnByValue"].as_bool().unwrap_or(true);
                        if !return_by_value && expr.contains("data-sahasra-eco-id") {
                            json!({
                                "id": id,
                                "result": {
                                    "result": { "type": "object", "objectId": "eco-file-obj-1" }
                                }
                            })
                        } else if expr.contains("u:window.location.href") {
                            json!({
                                "id": id,
                                "result": {
                                    "result": {
                                        "value": { "u": "https://app.test/workspace", "t": "Workspace" }
                                    }
                                }
                            })
                        } else if expr == "window.location.href" {
                            json!({ "id": id, "result": { "result": { "value": "https://app.test/workspace" } } })
                        } else if expr == "document.title" {
                            json!({ "id": id, "result": { "result": { "value": "Workspace" } } })
                        } else if expr.contains("__sahasraEcoNextId") {
                            json!({
                                "id": id,
                                "result": {
                                    "result": {
                                        "value": [
                                            { "role": "button", "name": "Eco Upload", "focusable": true, "backend_dom_node_id": 77 }
                                        ]
                                    }
                                }
                            })
                        } else {
                            json!({ "id": id, "result": { "result": { "value": null } } })
                        }
                    }
                    "Page.getFrameTree" => json!({
                        "id": id,
                        "result": {
                            "frameTree": {
                                "frame": { "id": "main", "name": "", "url": "https://app.test/workspace" },
                                "childFrames": [
                                    {
                                        "frame": { "id": "f-srcdoc", "name": "", "url": "about:srcdoc" },
                                        "childFrames": []
                                    },
                                    {
                                        "frame": { "id": "f-xorigin", "name": "cross-origin-ad", "url": "https://ads.other.test/slot" },
                                        "childFrames": []
                                    },
                                    {
                                        "frame": { "id": "f-sub", "name": "billing", "url": "https://app.test/billing" },
                                        "childFrames": []
                                    }
                                ]
                            }
                        }
                    }),
                    "Accessibility.getFullAXTree" => {
                        if st.dom_fallback_mode {
                            json!({
                                "id": id,
                                "error": { "code": -32601, "message": "Method not found" }
                            })
                        } else {
                            match params.get("frameId").and_then(Value::as_str) {
                                None => {
                                    let file_dom_id =
                                        if st.upload_attempts > 0 { 502 } else { 501 };
                                    json!({
                                        "id": id,
                                        "result": {
                                            "nodes": [
                                                {
                                                    "nodeId": "1",
                                                    "role": { "value": "RootWebArea" },
                                                    "backendDOMNodeId": 1,
                                                    "name": { "value": "Workspace" }
                                                },
                                                {
                                                    "nodeId": "2",
                                                    "role": { "value": "button" },
                                                    "name": { "value": "Attach File" },
                                                    "backendDOMNodeId": file_dom_id,
                                                    "properties": [{ "name": "focusable", "value": { "value": true } }]
                                                },
                                                {
                                                    "nodeId": "3",
                                                    "role": { "value": "Iframe" },
                                                    "name": { "value": "Embedded" },
                                                    "backendDOMNodeId": 600
                                                }
                                            ]
                                        }
                                    })
                                }
                                Some("f-srcdoc") => json!({
                                    "id": id,
                                    "result": {
                                        "nodes": [
                                            {
                                                "nodeId": "10",
                                                "role": { "value": "button" },
                                                "name": { "value": "Attach File" },
                                                "backendDOMNodeId": 501,
                                                "properties": [{ "name": "focusable", "value": { "value": true } }]
                                            },
                                            {
                                                "nodeId": "11",
                                                "role": { "value": "button" },
                                                "name": "Srcdoc Child Button",
                                                "backendDOMNodeId": 701,
                                                "properties": [{ "name": "focusable", "value": { "value": true } }]
                                            },
                                            {
                                                "nodeId": "12",
                                                "role": { "value": "paragraph" },
                                                "name": { "value": "Srcdoc prose line" },
                                                "backendDOMNodeId": 702
                                            }
                                        ]
                                    }
                                }),
                                Some("f-xorigin") => json!({
                                    "id": id,
                                    "error": { "code": -32000, "message": "Frame with the given id was not found" }
                                }),
                                Some("f-sub") => json!({
                                    "id": id,
                                    "result": {
                                        "nodes": [
                                            {
                                                "nodeId": "20",
                                                "role": { "value": "textbox" },
                                                "name": { "value": "Billing Email" },
                                                "backendDOMNodeId": 801,
                                                "properties": [{ "name": "focusable", "value": { "value": true } }]
                                            }
                                        ]
                                    }
                                }),
                                _ => json!({ "id": id, "result": { "nodes": [] } }),
                            }
                        }
                    }
                    "DOM.setFileInputFiles" => {
                        st.upload_attempts += 1;
                        if st.fail_first_upload_as_stale && st.upload_attempts == 1 {
                            json!({
                                "id": id,
                                "error": { "code": -32000, "message": "Could not find node with given id" }
                            })
                        } else {
                            st.uploaded_calls.push(params);
                            json!({ "id": id, "result": {} })
                        }
                    }
                    "Page.printToPDF" => {
                        st.pdf_params.push(params);
                        json!({
                            "id": id,
                            "result": { "data": st.pdf_b64 }
                        })
                    }
                    _ => json!({ "id": id, "result": {} }),
                }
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

    Ok((ws_url, task))
}

#[tokio::test]
async fn cdp_driver_iframe_hotpath_dedup_self_healing_upload_and_pdf_params() -> TestResult {
    let state = Arc::new(Mutex::new(WaveMMockCdpState {
        fail_first_upload_as_stale: true,
        pdf_b64: "JVBERi0xLjQKJSVFT0YK".to_owned(),
        ..WaveMMockCdpState::default()
    }));
    let (ws_url, server) = spawn_wave_m_mock_cdp_server(Arc::clone(&state)).await?;
    let driver = ChromiumCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("cdp-m");

    // 1. Default hot path (`include_iframes: false`) must NOT call `Page.getFrameTree`.
    let base_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(!base_snap.text.contains("Srcdoc Child Button"));
    {
        let st = state.lock().await;
        assert!(
            !st.methods.iter().any(|m| m == "Page.getFrameTree"),
            "hot path unexpectedly called Page.getFrameTree: {:?}",
            st.methods
        );
    }

    // 2. `include_iframes: true` pierces valid child frames, skips erroring cross-origin frame,
    //    deduplicates overlapping backendDOMNodeId 501, and respects `include_text: true`.
    let pierced = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                include_text: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(pierced.text.contains("iframe \"srcdoc\""));
    assert!(pierced.text.contains("Srcdoc Child Button"));
    assert!(pierced.text.contains("Srcdoc prose line"));
    assert!(pierced.text.contains("iframe \"billing\""));
    assert!(pierced.text.contains("Billing Email"));
    assert!(!pierced.text.contains("cross-origin-ad"));
    // Overlapping backendDOMNodeId=501 ("Attach File") appears only once.
    let attach_count = pierced
        .nodes
        .iter()
        .filter(|n| n.name == "Attach File")
        .count();
    assert_eq!(
        attach_count, 1,
        "expected deduplicated backendDOMNodeId=501"
    );

    // 3. Upload validates real file, canonicalizes path, and self-heals stale backendNodeId 501 -> 502.
    let file_guard = TempFileGuard::create("sample.txt", b"hello sahasra upload")?;
    let expected_canon = fs::canonicalize(&file_guard.path)?
        .to_string_lossy()
        .into_owned();
    let file_handle = pierced
        .nodes
        .iter()
        .find(|n| n.name == "Attach File")
        .map(|n| n.handle.clone())
        .ok_or("missing Attach File handle")?;

    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Upload {
                    handle: file_handle.clone(),
                    files: vec![file_guard.path_string()],
                }],
            },
        )
        .await?;

    {
        let st = state.lock().await;
        assert_eq!(st.upload_attempts, 2);
        assert_eq!(st.uploaded_calls.len(), 1);
        assert_eq!(st.uploaded_calls[0]["backendNodeId"].as_i64(), Some(502));
        assert_eq!(st.uploaded_calls[0]["files"], json!([expected_canon]));
    }

    // Missing file path fails with InvalidConfig without hitting CDP.
    let missing_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: file_handle,
                        files: vec!["/nonexistent/sahasra-wave-m-missing.pdf".to_owned()],
                    }],
                },
            )
            .await,
        "CDP missing upload file",
    )?;
    assert!(matches!(missing_err, SahasraError::InvalidConfig(_)));

    // 4. PDF export forwards exact `Page.printToPDF` params and computes exact byte_len.
    let pdf = driver
        .capture_pdf(
            &hand,
            &PdfExportRequest {
                landscape: true,
                print_background: false,
                scale: Some(0.8),
                page_ranges: Some("1-2".to_owned()),
                prefer_css_page_size: true,
            },
        )
        .await?;
    assert_eq!(pdf.mime_type, "application/pdf");
    assert_eq!(pdf.byte_len, 15);
    assert_eq!(decode_b64_full(&pdf.data_b64), b"%PDF-1.4\n%%EOF\n");
    {
        let st = state.lock().await;
        let sent = st.pdf_params.last().ok_or("missing Page.printToPDF call")?;
        assert_eq!(sent["landscape"], json!(true));
        assert_eq!(sent["printBackground"], json!(false));
        assert_eq!(sent["preferCSSPageSize"], json!(true));
        assert_eq!(sent["transferMode"], json!("ReturnAsBase64"));
        assert_eq!(sent["scale"], json!(0.8));
        assert_eq!(sent["pageRanges"], json!("1-2"));
    }

    driver.close().await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn eco_and_lite_drivers_support_upload_and_pdf_export() -> TestResult {
    // A. ObscuraCdpDriver in DOM fallback mode uploads via objectId & exports PDF.
    let eco_state = Arc::new(Mutex::new(WaveMMockCdpState {
        dom_fallback_mode: true,
        pdf_b64: "JVBERi0xLjQKJSVFT0YK".to_owned(),
        ..WaveMMockCdpState::default()
    }));
    let (eco_ws, eco_server) = spawn_wave_m_mock_cdp_server(Arc::clone(&eco_state)).await?;
    let eco_driver = ObscuraCdpDriver::connect(&eco_ws).await?;
    let eco_hand = HandId::new("eco-cdp");

    let snap = eco_driver
        .snapshot(&eco_hand, &SnapshotRequest::default())
        .await?;
    let handle = snap
        .nodes
        .first()
        .map(|n| n.handle.clone())
        .ok_or("missing eco upload handle")?;
    let temp_file = TempFileGuard::create("eco-doc.txt", b"eco upload")?;
    let expected_canon = fs::canonicalize(&temp_file.path)?
        .to_string_lossy()
        .into_owned();

    eco_driver
        .act(
            &eco_hand,
            &ActRequest {
                actions: vec![ActKind::Upload {
                    handle,
                    files: vec![temp_file.path_string()],
                }],
            },
        )
        .await?;

    let eco_pdf = eco_driver
        .capture_pdf(&eco_hand, &PdfExportRequest::default())
        .await?;
    assert_eq!(eco_pdf.mime_type, "application/pdf");
    assert_eq!(eco_pdf.byte_len, 15);
    {
        let st = eco_state.lock().await;
        assert_eq!(st.uploaded_calls.len(), 1);
        assert_eq!(
            st.uploaded_calls[0]["objectId"].as_str(),
            Some("eco-file-obj-1")
        );
        assert_eq!(st.uploaded_calls[0]["files"], json!([expected_canon]));
    }
    eco_driver.close().await?;
    eco_server.abort();

    // B. LiteChromiumDriver delegates capture_pdf cleanly.
    let lite_state = Arc::new(Mutex::new(WaveMMockCdpState {
        pdf_b64: "JVBERi0xLjQKJSVFT0YK".to_owned(),
        ..WaveMMockCdpState::default()
    }));
    let (lite_ws, lite_server) = spawn_wave_m_mock_cdp_server(Arc::clone(&lite_state)).await?;
    let lite_driver = LiteChromiumDriver::connect(&lite_ws, LiteChromiumConfig::default()).await?;
    let lite_pdf = lite_driver
        .capture_pdf(&HandId::new("lite-1"), &PdfExportRequest::default())
        .await?;
    assert_eq!(lite_pdf.mime_type, "application/pdf");
    assert_eq!(lite_pdf.byte_len, 15);
    lite_driver.close().await?;
    lite_server.abort();
    Ok(())
}

#[test]
fn axtree_merge_iframe_nodes_dedups_skips_empty_and_preserves_delta_diff_stability() {
    let main = vec![
        RawAxNode {
            role: "heading".to_owned(),
            name: "Main".to_owned(),
            backend_dom_node_id: Some(1),
            ..RawAxNode::default()
        },
        RawAxNode {
            role: "Iframe".to_owned(),
            name: "Redundant Wrapper".to_owned(),
            backend_dom_node_id: Some(2),
            ..RawAxNode::default()
        },
    ];
    let child_frames = vec![
        (
            "empty-tracker".to_owned(),
            vec![RawAxNode {
                role: "generic".to_owned(),
                name: String::new(),
                backend_dom_node_id: Some(10),
                ..RawAxNode::default()
            }],
        ),
        (
            "prose-only".to_owned(),
            vec![RawAxNode {
                role: "paragraph".to_owned(),
                name: "Frame prose only".to_owned(),
                backend_dom_node_id: Some(11),
                ..RawAxNode::default()
            }],
        ),
        (
            "checkout".to_owned(),
            vec![
                RawAxNode {
                    role: "heading".to_owned(),
                    name: "Main".to_owned(),
                    backend_dom_node_id: Some(1),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "textbox".to_owned(),
                    name: "Card".to_owned(),
                    value: Some(String::new()),
                    focusable: true,
                    backend_dom_node_id: Some(20),
                    ..RawAxNode::default()
                },
            ],
        ),
    ];

    let merged_no_text = merge_iframe_ax_nodes(main.clone(), child_frames.clone(), false);
    let mut engine = SnapshotEngine::new();
    let hand = HandId::new("ax-m");
    let req = SnapshotRequest {
        include_iframes: true,
        ..SnapshotRequest::default()
    };
    let rev1 = engine.capture(&hand, "https://example.com", "Main", &merged_no_text, &req);
    assert!(!rev1.text.contains("empty-tracker"));
    assert!(!rev1.text.contains("prose-only"));
    assert!(!rev1.text.contains("Redundant Wrapper"));
    assert!(rev1.text.contains("iframe \"checkout\""));
    assert_eq!(rev1.nodes.iter().filter(|n| n.name == "Main").count(), 1);
    let card_handle = rev1
        .nodes
        .iter()
        .find(|n| n.name == "Card")
        .map(|n| n.handle.clone())
        .unwrap_or_default();
    assert!(!card_handle.is_empty());

    // Unchanged re-capture produces `changed: false`.
    let unchanged = engine.capture(
        &hand,
        "https://example.com",
        "Main",
        &merged_no_text,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(rev1.rev),
            include_iframes: true,
            ..SnapshotRequest::default()
        },
    );
    assert!(!unchanged.changed);

    // Mutating the child iframe textbox produces a minimal `~` diff preserving handle stability.
    let mut mutated = merged_no_text;
    if let Some(card) = mutated
        .iter_mut()
        .find(|n| n.backend_dom_node_id == Some(20))
    {
        card.value = Some("4111".to_owned());
    }
    let diff = engine.capture(
        &hand,
        "https://example.com",
        "Main",
        &mutated,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(rev1.rev),
            include_iframes: true,
            ..SnapshotRequest::default()
        },
    );
    assert!(diff.changed);
    assert!(
        diff.text
            .contains(&format!("~ {card_handle} textbox \"Card\" value=\"4111\""))
    );

    // When `include_text: true`, prose-only frame is included too.
    let merged_with_text = merge_iframe_ax_nodes(main, child_frames, true);
    let with_text = engine.capture(
        &hand,
        "https://example.com",
        "Main",
        &merged_with_text,
        &SnapshotRequest {
            include_text: true,
            include_iframes: true,
            ..SnapshotRequest::default()
        },
    );
    assert!(with_text.text.contains("iframe \"prose-only\""));
    assert!(with_text.text.contains("Frame prose only"));
}

#[tokio::test]
async fn cdp_driver_caps_iframe_traversal_at_sixteen_frames() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let ws_url = format!("ws://{addr}/devtools/page/cap");
    let fetched_frame_ids: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fetched_clone = Arc::clone(&fetched_frame_ids);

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
                "Runtime.evaluate" => json!({
                    "id": id,
                    "result": { "result": { "value": { "u": "https://cap.test/", "t": "Cap" } } }
                }),
                "Page.getFrameTree" => {
                    let children: Vec<Value> = (1..=20)
                        .map(|i| {
                            json!({
                                "frame": { "id": format!("f-{i}"), "name": format!("frame-{i}"), "url": format!("https://cap.test/f/{i}") },
                                "childFrames": []
                            })
                        })
                        .collect();
                    json!({
                        "id": id,
                        "result": {
                            "frameTree": {
                                "frame": { "id": "main", "name": "", "url": "https://cap.test/" },
                                "childFrames": children
                            }
                        }
                    })
                }
                "Accessibility.getFullAXTree" => {
                    if let Some(fid) = params.get("frameId").and_then(Value::as_str) {
                        fetched_clone.lock().await.push(fid.to_owned());
                        let num: i64 = fid
                            .strip_prefix("f-")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        json!({
                            "id": id,
                            "result": {
                                "nodes": [{
                                    "nodeId": format!("n-{num}"),
                                    "role": { "value": "button" },
                                    "name": { "value": format!("Btn {num}") },
                                    "backendDOMNodeId": 1000 + num,
                                    "properties": [{ "name": "focusable", "value": { "value": true } }]
                                }]
                            }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": {
                                "nodes": [{
                                    "nodeId": "1",
                                    "role": { "value": "heading" },
                                    "name": { "value": "Cap Root" },
                                    "backendDOMNodeId": 1
                                }]
                            }
                        })
                    }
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

    let driver = ChromiumCdpDriver::connect(&ws_url).await?;
    let snap = driver
        .snapshot(
            &HandId::new("cap1"),
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert_eq!(fetched_frame_ids.lock().await.len(), 16);
    assert!(snap.text.contains("Btn 16"));
    assert!(!snap.text.contains("Btn 17"));
    driver.close().await?;
    server.abort();
    Ok(())
}

// ============================================================================
// 4. Real Chrome 158 E2E Verification (`SAHASRA_E2E_CHROME_REQUIRED=1`)
// ============================================================================

const WAVE_M_MAIN_HTML: &str = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Sahasra Wave M E2E</title>
  <style>
    body { margin: 0; font-family: sans-serif; padding: 16px; }
    #decoy-btn { position: absolute; top: 8px; left: 8px; width: 140px; height: 40px; }
    .spacer { height: 140px; }
    iframe {
      display: block;
      margin-left: 120px;
      margin-top: 24px;
      border: 6px solid #2b6cb0;
      padding: 10px;
      width: 520px;
      height: 180px;
      background: #f7fafc;
    }
  </style>
</head>
<body>
  <button id="decoy-btn" type="button">Main Decoy</button>
  <div class="spacer"></div>
  <h1>Wave M Main Document</h1>
  <div id="upload-box">
    <label for="main-file-input">Upload Report</label>
    <input id="main-file-input" type="file" multiple />
  </div>
  <iframe
    id="srcdoc-frame"
    name="srcdoc-panel"
    srcdoc="<!doctype html><html><body style='margin:8px;font-family:sans-serif'><h2>Srcdoc Panel</h2><label for='sd-note'>Srcdoc Input</label><input id='sd-note' type='text' /><button id='sd-btn' type='button'>Srcdoc Action</button><script>window.__sdClicks = 0; document.getElementById('sd-btn').addEventListener('click', () => { window.__sdClicks += 1; document.getElementById('sd-btn').textContent = 'Srcdoc Clicked ' + window.__sdClicks; });</script></body></html>">
  </iframe>
  <div id="http-frame-wrap">
    <iframe data-frame="http" src="/frame"></iframe>
  </div>
  <div style="height: 1100px;"></div>
  <iframe
    id="below-fold-frame"
    name="below-fold-panel"
    srcdoc="<!doctype html><html><body style='margin:8px'><button id='bf-btn' type='button'>Below Fold Frame Action</button><script>window.__bfClicks = 0; document.getElementById('bf-btn').addEventListener('click', () => { window.__bfClicks += 1; });</script></body></html>">
  </iframe>
  <script>
    window.__decoyClicks = 0;
    window.__mainUploadEvents = [];
    window.__mainUploadedNames = [];
    document.getElementById('decoy-btn').addEventListener('click', () => {
      window.__decoyClicks += 1;
    });
    function bindFileInput(el) {
      el.addEventListener('change', () => {
        window.__mainUploadEvents.push('change');
        window.__mainUploadedNames = Array.from(el.files || []).map((f) => f.name);
      });
    }
    bindFileInput(document.getElementById('main-file-input'));
    window.rerenderFileInput = () => {
      const box = document.getElementById('upload-box');
      box.innerHTML = '<label for="main-file-input-v2">Upload Report</label><input id="main-file-input-v2" type="file" />';
      bindFileInput(document.getElementById('main-file-input-v2'));
      return true;
    };
  </script>
</body>
</html>"#;

const WAVE_M_HTTP_FRAME_HTML: &str = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Remote Same-Origin Frame</title>
  <style>
    body { margin: 8px; font-family: sans-serif; }
    iframe { margin-top: 10px; margin-left: 24px; border: 3px solid #38a169; padding: 6px; width: 420px; height: 70px; }
  </style>
</head>
<body>
  <h2>HTTP Frame Section</h2>
  <label for="http-input">HTTP Frame Input</label>
  <input id="http-input" type="text" />
  <button id="http-btn" type="button">HTTP Frame Action</button>
  <label for="frame-select">Frame Plan</label>
  <select id="frame-select">
    <option value="basic">Basic</option>
    <option value="pro">Pro</option>
  </select>
  <label for="frame-file">Frame Upload</label>
  <input id="frame-file" type="file" />
  <iframe
    id="nested-inner"
    name="nested-inner"
    srcdoc="<!doctype html><html><body style='margin:4px'><button id='deep-btn' type='button'>Nested Deep Action</button><script>window.__deepClicks = 0; document.getElementById('deep-btn').addEventListener('click', () => { window.__deepClicks += 1; });</script></body></html>">
  </iframe>
  <script>
    window.__httpFrameClicks = 0;
    window.__httpFrameHovers = 0;
    window.__frameUploadEvents = [];
    window.__frameUploadedNames = [];
    document.getElementById('http-btn').addEventListener('click', () => {
      window.__httpFrameClicks += 1;
    });
    document.getElementById('http-btn').addEventListener('mouseover', () => {
      window.__httpFrameHovers += 1;
    });
    document.getElementById('frame-file').addEventListener('change', (e) => {
      window.__frameUploadEvents.push('change');
      window.__frameUploadedNames = Array.from(e.target.files || []).map((f) => f.name);
    });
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
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("sahasra-wave-m-e2e-{pid}-{nanos}-{seq}"));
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
            "--window-size=1280,900".to_owned(),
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

fn http_reply(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn start_wave_m_fixture_server() -> TestResult<(String, JoinHandle<()>)> {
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
                        http_reply("200 OK", "text/html; charset=utf-8", WAVE_M_MAIN_HTML)
                    }
                    "/frame" => {
                        http_reply("200 OK", "text/html; charset=utf-8", WAVE_M_HTTP_FRAME_HTML)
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

async fn wait_for_iframes_loaded(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let res = driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Eval {
                        expression: "(() => { const sd = document.getElementById('srcdoc-frame'); const hf = document.querySelector('iframe[data-frame=\"http\"]'); const bf = document.getElementById('below-fold-frame'); if (!sd || !hf || !bf || !sd.contentDocument || !hf.contentDocument || !bf.contentDocument) return false; const inner = hf.contentDocument.getElementById('nested-inner'); return Boolean(sd.contentDocument.getElementById('sd-btn') && hf.contentDocument.getElementById('http-btn') && bf.contentDocument.getElementById('bf-btn') && inner && inner.contentDocument && inner.contentDocument.getElementById('deep-btn')); })()".to_owned(),
                    }],
                },
            )
            .await?;
        if res.eval_results.first().and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    Err("timed out waiting for srcdoc, HTTP, and nested iframes to finish loading".into())
}

async fn verify_live_iframes(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    // 1. Default snapshot (`include_iframes: false`) excludes child-frame elements.
    let without_iframes = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    assert!(without_iframes.text.contains("Wave M Main Document"));
    assert!(
        !without_iframes.text.contains("Srcdoc Action"),
        "default snapshot should not contain srcdoc iframe button:\n{}",
        without_iframes.text
    );
    assert!(
        !without_iframes.text.contains("HTTP Frame Action"),
        "default snapshot should not contain /frame button:\n{}",
        without_iframes.text
    );
    assert!(
        !without_iframes.text.contains("Nested Deep Action"),
        "default snapshot should not contain nested iframe button:\n{}",
        without_iframes.text
    );

    // 2. `include_iframes: true` pierces srcdoc, same-origin HTTP `/frame`, and doubly-nested srcdoc.
    let with_iframes = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(
        with_iframes.text.contains("iframe \"srcdoc-panel\""),
        "expected srcdoc-panel iframe landmark:\n{}",
        with_iframes.text
    );
    assert!(
        with_iframes.text.contains("iframe \"/frame\""),
        "expected /frame iframe landmark:\n{}",
        with_iframes.text
    );
    assert!(
        with_iframes.text.contains("iframe \"nested-inner\""),
        "expected nested-inner iframe landmark:\n{}",
        with_iframes.text
    );

    let sd_input = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "textbox" && n.name == "Srcdoc Input")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Srcdoc Input handle:\n{}", with_iframes.text))?;
    let sd_btn = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Srcdoc Action")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Srcdoc Action handle:\n{}", with_iframes.text))?;
    let http_input = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "textbox" && n.name == "HTTP Frame Input")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing HTTP Frame Input handle:\n{}", with_iframes.text))?;
    let http_btn = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "HTTP Frame Action")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing HTTP Frame Action handle:\n{}", with_iframes.text))?;
    let deep_btn = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Nested Deep Action")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Nested Deep Action handle:\n{}", with_iframes.text))?;
    let frame_select = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "combobox" && n.name == "Frame Plan")
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Frame Plan select handle:\n{}", with_iframes.text))?;
    let below_fold_btn = with_iframes
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Below Fold Frame Action")
        .map(|n| n.handle.clone())
        .ok_or_else(|| {
            format!(
                "missing Below Fold Frame Action handle:\n{}",
                with_iframes.text
            )
        })?;

    // 3. Click, hover, select, and type INSIDE every iframe level (including below-the-fold scrolled iframe).
    let res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: sd_input,
                        text: "hello-srcdoc".to_owned(),
                        submit: false,
                    },
                    ActKind::Click { handle: sd_btn },
                    ActKind::Type {
                        handle: http_input,
                        text: "hello-http-frame".to_owned(),
                        submit: false,
                    },
                    ActKind::Hover {
                        handle: http_btn.clone(),
                    },
                    ActKind::Click { handle: http_btn },
                    ActKind::Select {
                        handle: frame_select,
                        value: "pro".to_owned(),
                    },
                    ActKind::Click { handle: deep_btn },
                    ActKind::Click {
                        handle: below_fold_btn,
                    },
                    ActKind::Eval {
                        expression: "(() => { const sd = document.getElementById('srcdoc-frame'); const hf = document.querySelector('iframe[data-frame=\"http\"]'); const nested = hf.contentDocument.getElementById('nested-inner'); const bf = document.getElementById('below-fold-frame'); return { decoyClicks: window.__decoyClicks, sdClicks: sd.contentWindow.__sdClicks, sdVal: sd.contentDocument.getElementById('sd-note').value, httpClicks: hf.contentWindow.__httpFrameClicks, httpHovers: hf.contentWindow.__httpFrameHovers, httpVal: hf.contentDocument.getElementById('http-input').value, framePlan: hf.contentDocument.getElementById('frame-select').value, deepClicks: nested.contentWindow.__deepClicks, bfClicks: bf.contentWindow.__bfClicks }; })()".to_owned(),
                    },
                ],
            },
        )
        .await?;

    let state = res
        .eval_results
        .first()
        .ok_or("missing iframe DOM mutation eval result")?;
    assert_eq!(
        state["decoyClicks"].as_i64(),
        Some(0),
        "iframe click accidentally hit main-frame decoy button: {state}"
    );
    assert_eq!(state["sdClicks"].as_i64(), Some(1), "state={state}");
    assert_eq!(
        state["sdVal"].as_str(),
        Some("hello-srcdoc"),
        "state={state}"
    );
    assert_eq!(state["httpClicks"].as_i64(), Some(1), "state={state}");
    assert!(
        state["httpHovers"].as_i64().unwrap_or(0) >= 1,
        "state={state}"
    );
    assert_eq!(
        state["httpVal"].as_str(),
        Some("hello-http-frame"),
        "state={state}"
    );
    assert_eq!(state["framePlan"].as_str(), Some("pro"), "state={state}");
    assert_eq!(state["deepClicks"].as_i64(), Some(1), "state={state}");
    assert_eq!(state["bfClicks"].as_i64(), Some(1), "state={state}");

    // 4. Delta diff with `include_iframes: true` detects iframe mutations cleanly.
    let diff = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(with_iframes.rev),
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(diff.changed);
    assert!(
        diff.text.contains("hello-srcdoc") && diff.text.contains("hello-http-frame"),
        "expected iframe input mutations in delta diff:\n{}",
        diff.text
    );

    // 5. Scoped snapshot (`#http-frame-wrap`) + `include_iframes: true` pierces `/frame` and its
    //    nested child while excluding sibling `srcdoc-panel` and `below-fold-panel`.
    let scoped = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                selector: Some("#http-frame-wrap".to_owned()),
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(scoped.text.contains("HTTP Frame Action"));
    assert!(scoped.text.contains("Nested Deep Action"));
    assert!(!scoped.text.contains("Srcdoc Clicked"));
    assert!(!scoped.text.contains("Below Fold Frame Action"));
    Ok(())
}

async fn verify_live_uploads(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let snap = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;

    let main_upload_handle = snap
        .nodes
        .iter()
        .find(|n| n.name.contains("Upload Report"))
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Upload Report handle:\n{}", snap.text))?;
    let frame_upload_handle = snap
        .nodes
        .iter()
        .find(|n| n.name.contains("Frame Upload"))
        .map(|n| n.handle.clone())
        .ok_or_else(|| format!("missing Frame Upload handle:\n{}", snap.text))?;

    let file1 = TempFileGuard::create("quarterly-report.txt", b"Q4 metrics payload")?;
    let file2 = TempFileGuard::create("notes.csv", b"a,b\n1,2\n")?;
    let file3 = TempFileGuard::create("inside-frame.txt", b"uploaded into iframe")?;

    // 1. Multi-file upload on main-frame `<input type="file" multiple>` + iframe `<input type="file">`.
    let upload_res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Upload {
                        handle: main_upload_handle.clone(),
                        files: vec![file1.path_string(), file2.path_string()],
                    },
                    ActKind::Upload {
                        handle: frame_upload_handle,
                        files: vec![file3.path_string()],
                    },
                    ActKind::Eval {
                        expression: "(() => { const mainInput = document.getElementById('main-file-input'); const hf = document.querySelector('iframe[data-frame=\"http\"]'); const frameInput = hf.contentDocument.getElementById('frame-file'); return { mainLen: mainInput.files.length, mainNames: Array.from(mainInput.files).map((f) => f.name), mainEvents: window.__mainUploadEvents, frameLen: frameInput.files.length, frameNames: Array.from(frameInput.files).map((f) => f.name), frameEvents: hf.contentWindow.__frameUploadEvents }; })()".to_owned(),
                    },
                ],
            },
        )
        .await?;

    let summary = upload_res
        .eval_results
        .first()
        .ok_or("missing upload eval summary")?;
    assert_eq!(summary["mainLen"].as_i64(), Some(2), "summary={summary}");
    assert_eq!(
        summary["mainNames"],
        json!(["quarterly-report.txt", "notes.csv"]),
        "summary={summary}"
    );
    assert_eq!(
        summary["mainEvents"],
        json!(["change"]),
        "expected native change event on Chrome 158: {summary}"
    );
    assert_eq!(summary["frameLen"].as_i64(), Some(1), "summary={summary}");
    assert_eq!(
        summary["frameNames"],
        json!(["inside-frame.txt"]),
        "summary={summary}"
    );
    assert_eq!(
        summary["frameEvents"],
        json!(["change"]),
        "expected native change event inside iframe on Chrome 158: {summary}"
    );

    // 2. Stale-ref self-healing on a re-rendered `<input type="file">`.
    // Capture a clean snapshot of the freshly mounted input before re-rendering so its name matches.
    let pre_heal = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let pre_heal_handle = pre_heal
        .nodes
        .iter()
        .find(|n| n.name.contains("Upload Report"))
        .map(|n| n.handle.clone())
        .ok_or("missing Upload Report handle before re-render")?;
    let heal_file = TempFileGuard::create("healed-upload.txt", b"healed")?;
    let heal_res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Eval {
                        expression: "window.rerenderFileInput()".to_owned(),
                    },
                    ActKind::Upload {
                        handle: pre_heal_handle,
                        files: vec![heal_file.path_string()],
                    },
                    ActKind::Eval {
                        expression: "(() => { const el = document.getElementById('main-file-input-v2'); return { len: el.files.length, first: el.files[0] ? el.files[0].name : null }; })()".to_owned(),
                    },
                ],
            },
        )
        .await?;
    let healed = heal_res
        .eval_results
        .last()
        .ok_or("missing healed upload summary")?;
    assert_eq!(healed["len"].as_i64(), Some(1), "healed={healed}");
    assert_eq!(
        healed["first"].as_str(),
        Some("healed-upload.txt"),
        "healed={healed}"
    );

    // 3. Reject missing file path and empty file list with InvalidConfig.
    let missing_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: main_upload_handle.clone(),
                        files: vec!["/path/does/not/exist/wave-m-missing.bin".to_owned()],
                    }],
                },
            )
            .await,
        "live Chrome missing upload path",
    )?;
    assert!(matches!(missing_err, SahasraError::InvalidConfig(_)));

    let empty_err = expect_err(
        driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: main_upload_handle,
                        files: Vec::new(),
                    }],
                },
            )
            .await,
        "live Chrome empty upload paths",
    )?;
    assert!(matches!(empty_err, SahasraError::InvalidConfig(_)));
    Ok(())
}

async fn verify_live_pdf_export(driver: &ChromiumCdpDriver, hand: &HandId) -> TestResult {
    let pdf = driver
        .capture_pdf(
            hand,
            &PdfExportRequest {
                landscape: true,
                print_background: true,
                scale: Some(0.8),
                page_ranges: Some("1".to_owned()),
                prefer_css_page_size: false,
            },
        )
        .await?;

    assert_eq!(pdf.hand_id, *hand);
    assert_eq!(pdf.mime_type, "application/pdf");
    let decoded = decode_b64_full(&pdf.data_b64);
    assert_eq!(pdf.byte_len, decoded.len());
    assert!(
        decoded.len() > 1_000,
        "expected non-trivial real PDF byte length, got {}",
        decoded.len()
    );
    assert!(
        decoded.starts_with(b"%PDF-"),
        "expected PDF header `%PDF-`, got {:?}",
        &decoded[..decoded.len().min(16)]
    );

    // Out-of-range scales fail with InvalidConfig.
    for bad in [0.05, 2.01, f64::NAN, f64::INFINITY] {
        let err = expect_err(
            driver
                .capture_pdf(
                    hand,
                    &PdfExportRequest {
                        scale: Some(bad),
                        ..PdfExportRequest::default()
                    },
                )
                .await,
            &format!("live Chrome invalid PDF scale {bad}"),
        )?;
        assert!(matches!(err, SahasraError::InvalidConfig(_)));
    }
    Ok(())
}

#[tokio::test]
async fn real_chromium_wave_m_iframes_upload_and_pdf_export() -> TestResult {
    let Some(chrome_bin) = resolve_chrome_binary()? else {
        eprintln!("SKIP real_chromium_wave_m_e2e: no Chrome/Chromium binary found");
        return Ok(());
    };

    let (base_url, server_task) = start_wave_m_fixture_server().await?;
    let mut chrome = ChromeGuard::spawn(&chrome_bin)?;
    let ws_url = chrome.wait_for_page_ws_url().await?;
    let driver = ChromiumCdpDriver::connect(&ws_url).await?;
    let hand = HandId::new("wm1");

    driver.navigate(&base_url).await?;
    wait_for_iframes_loaded(&driver, &hand).await?;

    verify_live_iframes(&driver, &hand).await?;
    verify_live_uploads(&driver, &hand).await?;
    verify_live_pdf_export(&driver, &hand).await?;

    driver.close().await?;
    drop(chrome);
    server_task.abort();
    Ok(())
}
