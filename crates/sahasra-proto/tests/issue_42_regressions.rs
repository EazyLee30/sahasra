//! Comprehensive regression tests for GitHub Issue #42 covering all 11 CDP & NativeHttpEco fixes:
//! 1. [P0] Eco Engine SSRF / URL policy enforcement across initial nav, redirects, links, forms
//! 2. [P1] CDP `act type` ASCII punctuation & `\n` + `KeyInputEvent` virtual key code safety
//! 3. [P1] CDP mouse actions (`click`, `hover`, `scroll --handle`) in cross-origin & sandboxed iframes
//! 4. [P1] Eco Engine bounded `gzip`/`deflate` decompression & GBK/ISO-8859-1 charset decoding
//! 5. [P2] `network --failed-only` includes HTTP 4xx/5xx alongside transport failures
//! 6. [P2] `snapshot --selector` and `snapshot --max-nodes` preserve active handles & `--diff` baseline
//! 7. [P2] `evaluate_js` preserves real JS exception details & `wait-selector` fast-fails
//! 8. [P2] `screenshot --selector` intersects offscreen negative-offset clip bounds with `[0, ∞)`
//! 9. [P2] Eco Engine `upload` rejects non-file inputs, nonexistent paths, and directories
//! 10. [P2] Eco Engine Wave L/M gaps (`network_logs` 256-ring, `>` child selector, `srcdoc` text & forms)
//! 11. [P2] `"webp"` (`image/webp`) screenshot format support across real Chrome & mock drivers

#![allow(clippy::too_many_lines)]

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use encoding_rs::GBK;
use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::{
    ActKind, ActRequest, HandId, NetworkQuery, SahasraError, ScreenshotRequest, SnapshotMode,
    SnapshotRequest,
};
use sahasra_proto::{
    BrowserDriver, ChromiumCdpDriver, KeyInputEvent, NativeHttpEcoConfig, NativeHttpEcoDriver,
    SnapshotEngine,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

const CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";
const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
const CHROMIUM_NO_SANDBOX_ENV: &str = "SAHASRA_CHROMIUM_NO_SANDBOX";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn fail(msg: impl Into<String>) -> TestError {
    std::io::Error::other(msg.into()).into()
}

fn expect_err<T>(res: Result<T, SahasraError>, ctx: &str) -> TestResult<SahasraError> {
    match res {
        Ok(_) => Err(fail(format!("expected Err for {ctx}, got Ok"))),
        Err(err) => Ok(err),
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> TestResult<Self> {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ============================================================================
// 1. KeyInputEvent ASCII Punctuation & Newline Metadata Unit Tests (Item 2)
// ============================================================================

#[test]
fn key_metadata_never_emits_colliding_editing_vk_for_ascii_punctuation() {
    let colliding_vks = [
        8,  // VK_BACK
        9,  // VK_TAB
        10, // raw LF
        13, // VK_RETURN
        27, // VK_ESCAPE
        33, // VK_PRIOR (PageUp) — collided with '!'
        34, // VK_NEXT (PageDown) — collided with '"'
        35, // VK_END — collided with '#'
        36, // VK_HOME — collided with '$'
        37, // VK_LEFT — collided with '%'
        38, // VK_UP — collided with '&'
        39, // VK_RIGHT — collided with '\''
        40, // VK_DOWN — collided with '('
        45, // VK_INSERT — collided with '-'
        46, // VK_DELETE — collided with '.'
        91, // VK_LWIN — collided with '['
        92, // VK_RWIN — collided with '\\'
        93, // VK_APPS — collided with ']'
    ];
    let punctuation = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";
    for ch in punctuation.chars() {
        let s = ch.to_string();
        let ev = KeyInputEvent::key_down(&s);
        assert_eq!(ev.text.as_deref(), Some(s.as_str()), "char={ch:?}");
        if let Some(vk) = ev.windows_virtual_key_code {
            assert!(
                !colliding_vks.contains(&vk),
                "ASCII punctuation {ch:?} emitted colliding VK code {vk}"
            );
            assert!(
                !(112..=123).contains(&vk),
                "ASCII punctuation {ch:?} emitted F-key VK code {vk}"
            );
        }
    }

    let lf = KeyInputEvent::key_down("\n");
    assert_eq!(lf.key, "Enter");
    assert_eq!(lf.code.as_deref(), Some("Enter"));
    assert_eq!(lf.windows_virtual_key_code, Some(13));
    assert_eq!(lf.text.as_deref(), Some("\r"));

    let cr = KeyInputEvent::key_down("\r");
    assert_eq!(cr.key, "Enter");
    assert_eq!(cr.windows_virtual_key_code, Some(13));
}

// ============================================================================
// 2. SnapshotEngine Partial Snapshot Handle & Diff Baseline Tests (Item 6)
// ============================================================================

#[test]
fn snapshot_engine_selector_and_max_nodes_preserve_handles_and_diff_baseline() -> TestResult {
    let mut engine = SnapshotEngine::new();
    let hand = HandId::new("h42");
    let full_raw = vec![
        sahasra_proto::RawAxNode {
            role: "heading".to_owned(),
            name: "Checkout".to_owned(),
            backend_dom_node_id: Some(10),
            ..Default::default()
        },
        sahasra_proto::RawAxNode {
            role: "button".to_owned(),
            name: "Outside Button".to_owned(),
            focusable: true,
            backend_dom_node_id: Some(11),
            ..Default::default()
        },
        sahasra_proto::RawAxNode {
            role: "textbox".to_owned(),
            name: "Inside Input".to_owned(),
            value: Some(String::new()),
            focusable: true,
            backend_dom_node_id: Some(12),
            ..Default::default()
        },
        sahasra_proto::RawAxNode {
            role: "button".to_owned(),
            name: "Inside Submit".to_owned(),
            focusable: true,
            backend_dom_node_id: Some(13),
            ..Default::default()
        },
    ];

    let full = engine.capture(
        &hand,
        "https://shop.example/cart",
        "Cart",
        &full_raw,
        &SnapshotRequest::default(),
    );
    assert_eq!(full.rev, 1);
    assert_eq!(full.nodes.len(), 4);
    let outside_handle = full.nodes[1].handle.clone();
    let inside_input_handle = full.nodes[2].handle.clone();
    let inside_btn_handle = full.nodes[3].handle.clone();

    // Scoped snapshot (`--selector`) returns only the scoped subset, preserves all other handles,
    // and keeps the full-page baseline intact.
    let scoped = engine.capture(
        &hand,
        "https://shop.example/cart",
        "Cart",
        &full_raw[2..],
        &SnapshotRequest {
            selector: Some("#panel".to_owned()),
            ..SnapshotRequest::default()
        },
    );
    assert_eq!(scoped.nodes.len(), 2);
    assert_eq!(scoped.nodes[0].handle, inside_input_handle);
    assert_eq!(scoped.nodes[1].handle, inside_btn_handle);
    assert_eq!(
        engine
            .resolve_handle(&outside_handle, Some(full.rev))?
            .handle,
        outside_handle
    );

    // Truncated snapshot (`--max-nodes 1`) returns 1 node while keeping all 4 handles active.
    let truncated = engine.capture(
        &hand,
        "https://shop.example/cart",
        "Cart",
        &full_raw,
        &SnapshotRequest {
            max_nodes: Some(1),
            ..SnapshotRequest::default()
        },
    );
    assert_eq!(truncated.nodes.len(), 1);
    assert_eq!(
        engine
            .resolve_handle(&outside_handle, Some(full.rev))?
            .handle,
        outside_handle
    );
    assert_eq!(
        engine
            .resolve_handle(&inside_btn_handle, Some(full.rev))?
            .handle,
        inside_btn_handle
    );

    // Full `--diff` with `since_rev: None` compares against the intact full baseline -> unchanged!
    let unchanged = engine.capture(
        &hand,
        "https://shop.example/cart",
        "Cart",
        &full_raw,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: None,
            ..SnapshotRequest::default()
        },
    );
    assert!(!unchanged.changed);
    assert!(unchanged.text.is_empty());

    // Mutate only Inside Input and verify `--diff` emits only that single change.
    let mut mutated = full_raw;
    mutated[2].value = Some("COUPON".to_owned());
    let diff = engine.capture(
        &hand,
        "https://shop.example/cart",
        "Cart",
        &mutated,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: None,
            ..SnapshotRequest::default()
        },
    );
    assert!(diff.changed);
    assert_eq!(diff.nodes.len(), 1);
    assert_eq!(diff.nodes[0].handle, inside_input_handle);
    assert!(diff.removed_handles.is_empty());
    Ok(())
}

// ============================================================================
// 3. Eco Engine SSRF, Gzip/Deflate, Charset, Upload & Wave L/M Tests
//    (Items 1, 4, 9, 10)
// ============================================================================

struct EcoFixtureServer {
    addr: SocketAddr,
    secret_hits: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

impl EcoFixtureServer {
    async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let secret_hits = Arc::new(AtomicUsize::new(0));
        let secret_hits_srv = Arc::clone(&secret_hits);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let secret_hits = Arc::clone(&secret_hits_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16_384];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or_default();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let req_body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);

                    let raw_response: Vec<u8> = match (method, path) {
                        ("GET", "/gzip") => {
                            let html = "<!doctype html><html><head><title>Gzip Eco Page</title></head><body><h1>Compressed Content</h1><button>Decompressed Action</button></body></html>";
                            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(html.as_bytes());
                            let body = enc.finish().unwrap_or_default();
                            build_raw_http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Content-Encoding", "gzip"),
                                ],
                                &body,
                            )
                        }
                        ("GET", "/deflate-zlib") => {
                            let html = "<!doctype html><html><head><title>Zlib Deflate Page</title></head><body><h1>Zlib OK</h1></body></html>";
                            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(html.as_bytes());
                            let body = enc.finish().unwrap_or_default();
                            build_raw_http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Content-Encoding", "deflate"),
                                ],
                                &body,
                            )
                        }
                        ("GET", "/deflate-raw") => {
                            let html = "<!doctype html><html><head><title>Raw Deflate Page</title></head><body><h1>Raw Deflate OK</h1></body></html>";
                            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(html.as_bytes());
                            let body = enc.finish().unwrap_or_default();
                            build_raw_http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Content-Encoding", "deflate"),
                                ],
                                &body,
                            )
                        }
                        ("GET", "/zipbomb") => {
                            let payload = vec![b'A'; 128 * 1024];
                            let mut enc = GzEncoder::new(Vec::new(), Compression::best());
                            let _ = enc.write_all(&payload);
                            let body = enc.finish().unwrap_or_default();
                            build_raw_http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Content-Encoding", "gzip"),
                                ],
                                &body,
                            )
                        }
                        ("GET", "/gbk-header") => {
                            let html = "<!doctype html><html><head><title>中文GBK标题</title></head><body><h1>你好世界</h1><button>立即提交</button></body></html>";
                            let (encoded, _, _) = GBK.encode(html);
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html; charset=gbk")],
                                encoded.as_ref(),
                            )
                        }
                        ("GET", "/gbk-meta") => {
                            let html = "<!doctype html><html><head><meta charset=\"gbk\"><title>元标签中文标题</title></head><body><h1>自动嗅探成功</h1></body></html>";
                            let (encoded, _, _) = GBK.encode(html);
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html")],
                                encoded.as_ref(),
                            )
                        }
                        ("GET", "/gzip-gbk") => {
                            let html = "<!doctype html><html><head><title>压缩中文页面</title></head><body><button>确认订单</button></body></html>";
                            let (encoded, _, _) = GBK.encode(html);
                            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(encoded.as_ref());
                            let body = enc.finish().unwrap_or_default();
                            build_raw_http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=gbk"),
                                    ("Content-Encoding", "gzip"),
                                ],
                                &body,
                            )
                        }
                        ("GET", "/latin1") => {
                            // "Café" (0xe9) and "Naïve" (0xef) in ISO-8859-1.
                            let mut body = Vec::new();
                            body.extend_from_slice(
                                b"<!doctype html><html><head><title>Caf\xe9 Menu</title></head><body><h1>Na\xefve Bistro</h1></body></html>",
                            );
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html; charset=iso-8859-1")],
                                &body,
                            )
                        }
                        ("GET", "/ssrf-page") => {
                            let html = format!(
                                "<!doctype html><html><head><title>SSRF Host</title></head><body>\
                                 <a href=\"http://localhost:{port}/secret\">Blocked Link</a>\
                                 <form action=\"http://localhost:{port}/secret\" method=\"POST\">\
                                   <input name=\"k\" value=\"v\" />\
                                   <button type=\"submit\">Blocked Submit</button>\
                                 </form>\
                                 <iframe name=\"sub\" srcdoc=\"&lt;p&gt;Inside Srcdoc Text&lt;/p&gt;&lt;form action='/echo' method='POST'&gt;&lt;label for='sf'&gt;Frame Note&lt;/label&gt;&lt;input id='sf' name='note' value='' /&gt;&lt;button type='submit'&gt;Submit Srcdoc&lt;/button&gt;&lt;/form&gt;\"></iframe>\
                                 <div id=\"outer\"><span class=\"direct\">Direct</span><div><span class=\"grandchild\">Nested</span></div></div>\
                                 </body></html>"
                            );
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html; charset=utf-8")],
                                html.as_bytes(),
                            )
                        }
                        ("GET", "/redirect-secret") => build_raw_http_response(
                            "302 Found",
                            &[("Location", &format!("http://localhost:{port}/secret"))],
                            b"",
                        ),
                        ("GET", "/redirect-ok") => build_raw_http_response(
                            "302 Found",
                            &[("Location", "/status-200")],
                            b"",
                        ),
                        ("GET", "/status-200") => build_raw_http_response(
                            "200 OK",
                            &[("Content-Type", "text/html; charset=utf-8")],
                            b"<html><head><title>OK</title></head><body>ok</body></html>",
                        ),
                        ("GET", "/status-404") => build_raw_http_response(
                            "404 Not Found",
                            &[("Content-Type", "text/html; charset=utf-8")],
                            b"<html><head><title>Missing</title></head><body>missing</body></html>",
                        ),
                        ("GET", "/status-500") => build_raw_http_response(
                            "500 Internal Server Error",
                            &[("Content-Type", "text/html; charset=utf-8")],
                            b"<html><head><title>Boom</title></head><body>boom</body></html>",
                        ),
                        ("POST", "/echo") => {
                            let html = format!(
                                "<!doctype html><html><head><title>Echo Result</title></head><body><h1>Echo: {req_body}</h1></body></html>"
                            );
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html; charset=utf-8")],
                                html.as_bytes(),
                            )
                        }
                        ("GET" | "POST", "/secret") => {
                            secret_hits.fetch_add(1, Ordering::SeqCst);
                            build_raw_http_response(
                                "200 OK",
                                &[("Content-Type", "text/html; charset=utf-8")],
                                b"<html><head><title>SECRET</title></head><body>EXFIL</body></html>",
                            )
                        }
                        _ => build_raw_http_response("404 Not Found", &[], b""),
                    };

                    let _ = stream.write_all(&raw_response).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        Ok(Self {
            addr,
            secret_hits,
            handle,
        })
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }
}

impl Drop for EcoFixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn build_raw_http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    let _ = write!(
        head,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

#[tokio::test]
async fn eco_gzip_deflate_zipbomb_and_charset_decoding() -> TestResult {
    let server = EcoFixtureServer::start().await?;
    let base = server.base_url();
    let hand = HandId::new("eco-enc");

    let driver = NativeHttpEcoDriver::with_config(NativeHttpEcoConfig {
        max_body_bytes: 8 * 1024,
        ..NativeHttpEcoConfig::default()
    });

    // 1. Content-Encoding: gzip decompresses cleanly instead of producing an empty page.
    let gz_nav = driver.navigate(&format!("{base}/gzip")).await?;
    assert_eq!(gz_nav.title, "Gzip Eco Page");
    let gz_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        gz_snap
            .nodes
            .iter()
            .any(|n| n.name == "Decompressed Action"),
        "expected Decompressed Action node:\n{}",
        gz_snap.text
    );

    // 2. Content-Encoding: deflate (zlib-wrapped and raw RFC 1951).
    let zlib_nav = driver.navigate(&format!("{base}/deflate-zlib")).await?;
    assert_eq!(zlib_nav.title, "Zlib Deflate Page");
    let raw_nav = driver.navigate(&format!("{base}/deflate-raw")).await?;
    assert_eq!(raw_nav.title, "Raw Deflate Page");

    // 3. Zip bomb exceeding max_body_bytes is rejected cleanly.
    let bomb_err = expect_err(
        driver.navigate(&format!("{base}/zipbomb")).await,
        "gzip zipbomb exceeding max_body_bytes",
    )?;
    assert!(
        matches!(bomb_err, SahasraError::ProtocolError(ref m) if m.contains("max_body_bytes")),
        "unexpected zipbomb error: {bomb_err:?}"
    );

    // 4. GBK declared in Content-Type header decodes cleanly to UTF-8.
    let gbk_hdr = driver.navigate(&format!("{base}/gbk-header")).await?;
    assert_eq!(gbk_hdr.title, "中文GBK标题");
    let gbk_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(gbk_snap.nodes.iter().any(|n| n.name == "立即提交"));

    // 5. GBK declared only in <meta charset="gbk"> sniffs and decodes cleanly.
    let gbk_meta = driver.navigate(&format!("{base}/gbk-meta")).await?;
    assert_eq!(gbk_meta.title, "元标签中文标题");

    // 6. Combined gzip + GBK decompresses AND decodes cleanly.
    let gz_gbk = driver.navigate(&format!("{base}/gzip-gbk")).await?;
    assert_eq!(gz_gbk.title, "压缩中文页面");
    let gz_gbk_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(gz_gbk_snap.nodes.iter().any(|n| n.name == "确认订单"));

    // 7. ISO-8859-1 decodes accented characters cleanly without replacement chars.
    let latin1 = driver.navigate(&format!("{base}/latin1")).await?;
    assert_eq!(latin1.title, "Café Menu");
    let latin1_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(latin1_snap.nodes.iter().any(|n| n.name == "Naïve Bistro"));

    Ok(())
}

#[tokio::test]
async fn eco_ssrf_url_policy_network_logs_child_combinator_and_srcdoc_gaps() -> TestResult {
    let server = EcoFixtureServer::start().await?;
    let base = server.base_url();
    let port = server.addr.port();
    let hand = HandId::new("eco-gaps");

    let driver = NativeHttpEcoDriver::new().with_url_policy(Arc::new(|url: &str| {
        if url.contains("://localhost:") || url.contains("://localhost/") {
            Err(format!("blocked localhost URL `{url}`"))
        } else {
            Ok(())
        }
    }));

    // 1. Direct navigate & 302 redirect to localhost blocked with NetworkBlocked.
    let err = expect_err(
        driver
            .navigate(&format!("http://localhost:{port}/secret"))
            .await,
        "direct localhost navigate",
    )?;
    assert!(matches!(err, SahasraError::NetworkBlocked(_)));

    let err = expect_err(
        driver.navigate(&format!("{base}/redirect-secret")).await,
        "302 redirect to localhost",
    )?;
    assert!(matches!(err, SahasraError::NetworkBlocked(_)));

    // 2. Navigate to allowed page; verify link click & form POST to localhost are blocked.
    driver.navigate(&format!("{base}/ssrf-page")).await?;
    let snap = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let link_h = snap
        .nodes
        .iter()
        .find(|n| n.name == "Blocked Link")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Blocked Link"))?;
    let submit_h = snap
        .nodes
        .iter()
        .find(|n| n.name == "Blocked Submit")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Blocked Submit"))?;

    let link_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: link_h }],
                },
            )
            .await,
        "blocked link click",
    )?;
    assert!(matches!(link_err, SahasraError::NetworkBlocked(_)));

    let form_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: submit_h }],
                },
            )
            .await,
        "blocked form POST",
    )?;
    assert!(matches!(form_err, SahasraError::NetworkBlocked(_)));
    assert_eq!(server.secret_hits.load(Ordering::SeqCst), 0);

    // 3. CSS `>` direct child combinator works (with and without spaces) and rejects grandchildren.
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#outer > .direct".to_owned(),
                        timeout_ms: 100,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#outer>.direct".to_owned(),
                        timeout_ms: 100,
                    },
                    ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#outer > div > .grandchild".to_owned(),
                        timeout_ms: 100,
                    },
                ],
            },
        )
        .await?;

    let grandchild_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "#outer > .grandchild".to_owned(),
                        timeout_ms: 100,
                    }],
                },
            )
            .await,
        "grandchild must not match direct child combinator",
    )?;
    assert!(matches!(grandchild_err, SahasraError::ProtocolError(_)));

    // 4. WaitForText scans srcdoc iframe text AND dynamically typed values inside srcdoc!
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::WaitForText {
                    text: "Inside Srcdoc Text".to_owned(),
                    absent: false,
                    timeout_ms: 100,
                }],
            },
        )
        .await?;

    // 5. srcdoc form submission actually submits HTTP POST with typed form field value!
    let frame_input = snap
        .nodes
        .iter()
        .find(|n| n.name == "Frame Note")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Frame Note handle"))?;
    let frame_submit = snap
        .nodes
        .iter()
        .find(|n| n.name == "Submit Srcdoc")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Submit Srcdoc handle"))?;

    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: frame_input,
                        text: "hello-srcdoc-form".to_owned(),
                        submit: false,
                    },
                    ActKind::WaitForText {
                        text: "hello-srcdoc-form".to_owned(),
                        absent: false,
                        timeout_ms: 100,
                    },
                    ActKind::Click {
                        handle: frame_submit,
                    },
                ],
            },
        )
        .await?;
    assert_eq!(driver.title().await?, "Echo Result");
    let echo_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        echo_snap
            .nodes
            .iter()
            .any(|n| n.name.contains("note=hello-srcdoc-form")),
        "expected srcdoc form POST body in echo page:\n{}",
        echo_snap.text
    );

    // 6. Eco network_logs records real HTTP requests (200, 302, 404, 500, blocked) into a
    //    256-entry ring buffer and `failed_only: true` returns 4xx/5xx + blocked requests.
    driver.navigate(&format!("{base}/redirect-ok")).await?;
    driver.navigate(&format!("{base}/status-404")).await?;
    driver.navigate(&format!("{base}/status-500")).await?;

    let all_logs = driver.network_logs(&hand, &NetworkQuery::default()).await?;
    assert!(
        all_logs.entries.iter().any(|e| e.status == Some(302)),
        "expected 302 redirect hop in Eco network_logs: {:?}",
        all_logs.entries
    );
    assert!(
        all_logs
            .entries
            .iter()
            .any(|e| e.method == "POST" && e.url.ends_with("/echo")),
        "expected POST /echo in Eco network_logs: {:?}",
        all_logs.entries
    );

    let failed_logs = driver
        .network_logs(
            &hand,
            &NetworkQuery {
                failed_only: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert!(
        failed_logs.entries.iter().any(|e| e.status == Some(404)),
        "failed_only must include HTTP 404: {:?}",
        failed_logs.entries
    );
    assert!(
        failed_logs.entries.iter().any(|e| e.status == Some(500)),
        "failed_only must include HTTP 500: {:?}",
        failed_logs.entries
    );
    assert!(
        failed_logs
            .entries
            .iter()
            .any(|e| e.failed && e.url.contains("/secret")),
        "failed_only must include policy-blocked request: {:?}",
        failed_logs.entries
    );
    assert!(
        !failed_logs.entries.iter().any(|e| e.status == Some(200)),
        "failed_only must exclude HTTP 200: {:?}",
        failed_logs.entries
    );

    // Clear resets ring buffer cleanly.
    let cleared = driver
        .network_logs(
            &hand,
            &NetworkQuery {
                clear: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    assert!(!cleared.entries.is_empty());
    let after_clear = driver.network_logs(&hand, &NetworkQuery::default()).await?;
    assert_eq!(after_clear.total_captured, 0);
    assert!(after_clear.entries.is_empty());

    // 7. srcdoc form without HTTP action on data: URL fails explicitly instead of silent no-op.
    driver
        .navigate(
            "data:text/html,<iframe srcdoc=\"<form><input name='a' value='1'/><button type='submit'>Go</button></form>\"></iframe>",
        )
        .await?;
    let data_snap = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let go_h = data_snap
        .nodes
        .iter()
        .find(|n| n.name == "Go")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Go button inside data srcdoc"))?;
    let data_form_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: go_h }],
                },
            )
            .await,
        "srcdoc form with empty action on data: URL",
    )?;
    assert!(matches!(data_form_err, SahasraError::ProtocolError(_)));

    Ok(())
}

#[tokio::test]
async fn eco_upload_rejects_non_file_inputs_nonexistent_paths_and_directories() -> TestResult {
    let dir = TempDirGuard::new("sahasra-eco-upload")?;
    let valid_file = dir.path.join("sample.txt");
    fs::write(&valid_file, b"hello upload")?;
    let missing_file = dir.path.join("does-not-exist.txt");

    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-up");
    driver
        .navigate(
            "data:text/html,<label for='txt'>Username</label><input id='txt' type='text' value='keep-me' />\
             <label for='f'>Attachment</label><input id='f' type='file' />",
        )
        .await?;
    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let text_handle = snap
        .nodes
        .iter()
        .find(|n| n.name == "Username")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Username handle"))?;
    let file_handle = snap
        .nodes
        .iter()
        .find(|n| n.name == "Attachment")
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail("missing Attachment handle"))?;

    // 1. Reject upload targeting `<input type="text">` without mutating its value.
    let wrong_el_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: text_handle,
                        files: vec![valid_file.to_string_lossy().into_owned()],
                    }],
                },
            )
            .await,
        "upload on text input",
    )?;
    assert!(matches!(wrong_el_err, SahasraError::TargetNotActionable(_)));
    let after_wrong = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        after_wrong
            .nodes
            .iter()
            .any(|n| n.name == "Username" && n.value.as_deref() == Some("keep-me")),
        "text input value must not be overwritten by rejected upload"
    );

    // 2. Reject nonexistent file path.
    let missing_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: file_handle.clone(),
                        files: vec![missing_file.to_string_lossy().into_owned()],
                    }],
                },
            )
            .await,
        "upload with nonexistent file",
    )?;
    assert!(matches!(missing_err, SahasraError::InvalidConfig(_)));

    // 3. Reject directory path.
    let dir_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: file_handle.clone(),
                        files: vec![dir.path.to_string_lossy().into_owned()],
                    }],
                },
            )
            .await,
        "upload with directory path",
    )?;
    assert!(matches!(dir_err, SahasraError::InvalidConfig(_)));

    // 4. Valid file on `<input type="file">` succeeds.
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Upload {
                    handle: file_handle,
                    files: vec![valid_file.to_string_lossy().into_owned()],
                }],
            },
        )
        .await?;
    let after_ok = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        after_ok
            .nodes
            .iter()
            .any(|n| n.name == "Attachment" && n.value.as_deref() == Some("sample.txt"))
    );
    Ok(())
}

// ============================================================================
// 4. Real Google Chrome E2E Regressions (Items 2, 3, 5, 6, 7, 8, 11)
// ============================================================================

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
    let required = std::env::var(CHROME_REQUIRED_ENV)
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"));
    if let Some(raw_env) = std::env::var_os(CHROMIUM_BIN_ENV)
        && !raw_env.to_string_lossy().trim().is_empty()
    {
        let p = PathBuf::from(raw_env);
        if is_executable_file(&p) {
            return Ok(Some(p));
        }
        return Err(fail(format!(
            "{CHROMIUM_BIN_ENV}={} is not executable",
            p.display()
        )));
    }
    for candidate in standard_chrome_candidates() {
        if is_executable_file(&candidate) {
            return Ok(Some(candidate));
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
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Ok(Some(candidate));
                }
            }
        }
    }
    if required {
        return Err(fail(format!(
            "{CHROME_REQUIRED_ENV}=1 is set, but no Chrome/Chromium binary was found"
        )));
    }
    let _ = OsStr::new("");
    Ok(None)
}

struct ChromeSession {
    child: Child,
    _profile_dir: TempDirGuard,
    http_endpoint: String,
}

impl ChromeSession {
    async fn launch(bin: &Path) -> TestResult<Self> {
        let profile_dir = TempDirGuard::new("sahasra-issue42-chrome")?;
        let listener = StdTcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let mut cmd = Command::new(bin);
        cmd.arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--window-size=1280,900")
            .arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", profile_dir.path.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if std::env::var(CHROMIUM_NO_SANDBOX_ENV)
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            cmd.arg("--no-sandbox");
        }
        let child = cmd.spawn()?;
        let http_endpoint = format!("http://127.0.0.1:{port}");
        let session = Self {
            child,
            _profile_dir: profile_dir,
            http_endpoint,
        };
        session.wait_for_page_target().await?;
        Ok(session)
    }

    async fn wait_for_page_target(&self) -> TestResult {
        let client: Client<_, Empty<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
        let uri: hyper::Uri = format!("{}/json/list", self.http_endpoint).parse()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(resp) = client.get(uri.clone()).await
                && resp.status().is_success()
                && let Ok(collected) = resp.into_body().collect().await
                && let Ok(targets) = serde_json::from_slice::<Vec<Value>>(&collected.to_bytes())
                && targets.iter().any(|t| {
                    t.get("type").and_then(Value::as_str) == Some("page")
                        && t.get("webSocketDebuggerUrl")
                            .and_then(Value::as_str)
                            .is_some()
                })
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err(fail("timed out waiting for Chrome DevTools page target"))
    }
}

impl Drop for ChromeSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn spawn_dual_origin_fixture() -> TestResult<(SocketAddr, SocketAddr, Vec<JoinHandle<()>>)> {
    // Port B: cross-origin iframe host
    let listener_b = TcpListener::bind("127.0.0.1:0").await?;
    let addr_b = listener_b.local_addr()?;
    let port_b = addr_b.port();

    let server_b = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener_b.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let html = r#"<!doctype html>
<html>
<head><meta charset="utf-8" /><title>Cross Origin Frame</title>
<style>
  body { margin: 8px; font-family: sans-serif; }
  #xo-btn { width: 150px; height: 36px; }
  #xo-scroll { margin-top: 8px; width: 220px; height: 60px; overflow-y: scroll; border: 1px solid #333; }
  #xo-scroll-inner { height: 400px; }
</style>
</head>
<body>
  <button id="xo-btn" type="button">XOrigin Action</button>
  <div id="xo-scroll" tabindex="0" role="region" aria-label="XOrigin Scroller">
    <div id="xo-scroll-inner">Scrollable Cross Origin Content</div>
  </div>
  <script>
    const btn = document.getElementById('xo-btn');
    const scroller = document.getElementById('xo-scroll');
    btn.addEventListener('click', () => window.parent.postMessage({ source: 'xorigin', kind: 'click' }, '*'));
    btn.addEventListener('mouseover', () => window.parent.postMessage({ source: 'xorigin', kind: 'hover' }, '*'));
    scroller.addEventListener('wheel', () => window.parent.postMessage({ source: 'xorigin', kind: 'wheel' }, '*'));
  </script>
</body>
</html>"#;
                let resp = build_raw_http_response(
                    "200 OK",
                    &[("Content-Type", "text/html; charset=utf-8")],
                    html.as_bytes(),
                );
                let _ = stream.write_all(&resp).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    // Port A: main page + API status endpoints
    let listener_a = TcpListener::bind("127.0.0.1:0").await?;
    let addr_a = listener_a.local_addr()?;

    let main_html = format!(
        r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Issue 42 Real Chrome Fixture</title>
  <style>
    body {{ margin: 0; font-family: sans-serif; padding-top: 140px; padding-left: 24px; }}
    #top-trap {{ position: fixed; top: 0; left: 0; width: 260px; height: 110px; z-index: 9999; }}
    #offscreen-box {{ position: absolute; left: -9999px; top: 20px; width: 200px; height: 60px; background: red; }}
    #partial-offscreen {{ position: absolute; left: -40px; top: 150px; width: 140px; height: 60px; background: blue; }}
    #visible-card {{ width: 180px; height: 80px; background: #22c55e; margin: 12px 0; }}
    iframe {{ display: block; margin-left: 160px; margin-top: 24px; border: 8px solid #1d4ed8; padding: 12px; width: 320px; height: 150px; }}
  </style>
</head>
<body>
  <button id="top-trap" type="button">Top Trap</button>
  <div id="offscreen-box">Offscreen</div>
  <div id="partial-offscreen">Partial</div>
  <div id="visible-card">Visible Card</div>

  <div id="outside-zone">
    <button id="outside-btn" type="button">Outside Action</button>
  </div>

  <section id="typing-panel">
    <label for="email-input">Email Field</label>
    <input id="email-input" type="text" />
    <label for="punct-input">Punct Field</label>
    <input id="punct-input" type="text" />
    <label for="sq-input">SingleQuote Field</label>
    <input id="sq-input" type="text" />
    <label for="dq-input">DoubleQuote Field</label>
    <input id="dq-input" type="text" />
    <label for="ml-area">Multiline Field</label>
    <textarea id="ml-area"></textarea>
  </section>

  <iframe id="xorigin-frame" name="xorigin-panel" src="http://127.0.0.1:{port_b}/xframe"></iframe>

  <iframe id="sandbox-frame" name="sandbox-panel" sandbox="allow-scripts"
    srcdoc="<!doctype html><html><body style='margin:8px;font-family:sans-serif'><button id='sb-btn' type='button' style='width:150px;height:36px'>Sandbox Action</button><div id='sb-scroll' tabindex='0' role='region' aria-label='Sandbox Scroller' style='margin-top:8px;width:220px;height:60px;overflow-y:scroll;border:1px solid #333'><div style='height:400px'>Scrollable Sandbox</div></div><script>const b=document.getElementById('sb-btn');const s=document.getElementById('sb-scroll');b.addEventListener('click',()=>window.parent.postMessage({{source:'sandbox',kind:'click'}},'*'));b.addEventListener('mouseover',()=>window.parent.postMessage({{source:'sandbox',kind:'hover'}},'*'));s.addEventListener('wheel',()=>window.parent.postMessage({{source:'sandbox',kind:'wheel'}},'*'));</script></body></html>">
  </iframe>

  <script>
    window.__topTrapClicks = 0;
    window.__topTrapHovers = 0;
    window.__outsideClicks = 0;
    window.__frameEvents = [];
    document.getElementById('top-trap').addEventListener('click', () => {{ window.__topTrapClicks += 1; }});
    document.getElementById('top-trap').addEventListener('mouseover', () => {{ window.__topTrapHovers += 1; }});
    document.getElementById('outside-btn').addEventListener('click', () => {{ window.__outsideClicks += 1; }});
    window.addEventListener('message', (ev) => {{
      if (ev.data && ev.data.source && ev.data.kind) {{
        window.__frameEvents.push(ev.data.source + ':' + ev.data.kind);
      }}
    }});
  </script>
</body>
</html>"#
    );

    let server_a = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener_a.accept().await else {
                break;
            };
            let html = main_html.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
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
                    "/" => build_raw_http_response(
                        "200 OK",
                        &[("Content-Type", "text/html; charset=utf-8")],
                        html.as_bytes(),
                    ),
                    "/api/ok" => build_raw_http_response(
                        "200 OK",
                        &[("Content-Type", "application/json")],
                        br#"{"ok":true}"#,
                    ),
                    "/api/not-found" => build_raw_http_response(
                        "404 Not Found",
                        &[("Content-Type", "application/json")],
                        br#"{"error":"missing"}"#,
                    ),
                    "/api/server-err" => build_raw_http_response(
                        "500 Internal Server Error",
                        &[("Content-Type", "application/json")],
                        br#"{"error":"boom"}"#,
                    ),
                    _ => build_raw_http_response("404 Not Found", &[], b""),
                };
                let _ = stream.write_all(&resp).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    Ok((addr_a, addr_b, vec![server_a, server_b]))
}

fn find_handle(snap: &sahasra_core::SnapshotResponse, name: &str) -> TestResult<String> {
    snap.nodes
        .iter()
        .find(|n| n.name == name)
        .map(|n| n.handle.clone())
        .ok_or_else(|| fail(format!("missing handle `{name}` in:\n{}", snap.text)))
}

#[tokio::test]
async fn real_chrome_issue_42_all_cdp_regressions() -> TestResult {
    let Some(chrome_bin) = resolve_chrome_binary()? else {
        eprintln!("SKIP real_chrome_issue_42_all_cdp_regressions: no Chrome/Chromium binary found");
        return Ok(());
    };

    let (addr_a, _addr_b, servers) = spawn_dual_origin_fixture().await?;
    let session = ChromeSession::launch(&chrome_bin).await?;
    let driver = ChromiumCdpDriver::connect_http(&session.http_endpoint).await?;
    let hand = HandId::new("h42");
    let url = format!("http://127.0.0.1:{}/", addr_a.port());

    driver.navigate(&url).await?;
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::WaitForSelector {
                    state: sahasra_core::SelectorState::Attached,
                    selector: "#sandbox-frame".to_owned(),
                    timeout_ms: 5_000,
                }],
            },
        )
        .await?;

    // Wait until both iframes finish loading into the AXTree.
    let mut full_snap = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while (!full_snap.text.contains("XOrigin Action") || !full_snap.text.contains("Sandbox Action"))
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        full_snap = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    include_iframes: true,
                    ..SnapshotRequest::default()
                },
            )
            .await?;
    }
    assert!(
        full_snap.text.contains("XOrigin Action") && full_snap.text.contains("Sandbox Action"),
        "iframes failed to load into AXTree:\n{}",
        full_snap.text
    );

    // ------------------------------------------------------------------------
    // Item 2: ASCII punctuation & multiline `\n` typing on real Chrome
    // ------------------------------------------------------------------------
    let email_h = find_handle(&full_snap, "Email Field")?;
    let punct_h = find_handle(&full_snap, "Punct Field")?;
    let sq_h = find_handle(&full_snap, "SingleQuote Field")?;
    let dq_h = find_handle(&full_snap, "DoubleQuote Field")?;
    let ml_h = find_handle(&full_snap, "Multiline Field")?;

    let all_punct = "a!@#$%^&*()_+-=[]{}|;:,./<>?~`";
    let type_res = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: email_h,
                        text: "email+tag@example.com".to_owned(),
                        submit: false,
                    },
                    ActKind::Type {
                        handle: punct_h,
                        text: all_punct.to_owned(),
                        submit: false,
                    },
                    ActKind::Type {
                        handle: sq_h,
                        text: "hello'world".to_owned(),
                        submit: false,
                    },
                    ActKind::Type {
                        handle: dq_h,
                        text: "hello\"world".to_owned(),
                        submit: false,
                    },
                    ActKind::Type {
                        handle: ml_h,
                        text: "line1\nline2!".to_owned(),
                        submit: false,
                    },
                    ActKind::Eval {
                        expression: "({ email: document.getElementById('email-input').value, punct: document.getElementById('punct-input').value, sq: document.getElementById('sq-input').value, dq: document.getElementById('dq-input').value, ml: document.getElementById('ml-area').value })".to_owned(),
                    },
                ],
            },
        )
        .await?;
    let vals = type_res
        .eval_results
        .first()
        .ok_or_else(|| fail("missing typing eval result"))?;
    assert_eq!(vals["email"].as_str(), Some("email+tag@example.com"));
    assert_eq!(vals["punct"].as_str(), Some(all_punct));
    assert_eq!(vals["sq"].as_str(), Some("hello'world"));
    assert_eq!(vals["dq"].as_str(), Some("hello\"world"));
    assert_eq!(vals["ml"].as_str(), Some("line1\nline2!"));

    // ------------------------------------------------------------------------
    // Item 3: Click, Hover, Scroll on Cross-Origin & `sandbox="allow-scripts"` iframes
    // ------------------------------------------------------------------------
    let xo_btn = find_handle(&full_snap, "XOrigin Action")?;
    let xo_scroll = find_handle(&full_snap, "XOrigin Scroller")?;
    let sb_btn = find_handle(&full_snap, "Sandbox Action")?;
    let sb_scroll = find_handle(&full_snap, "Sandbox Scroller")?;

    // Both child documents can hit their own button while the parent intercepts
    // the dispatch point. Validate the parent in its own execution context.
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: r"
            window.intercepted = 0;
            window.cover = document.createElement('div');
            cover.style.cssText = 'position:fixed;inset:0;z-index:2147483647';
            cover.addEventListener('click', () => intercepted++);
            document.body.append(cover)
        "
                    .to_owned(),
                }],
            },
        )
        .await?;
    for button in [&xo_btn, &sb_btn] {
        let blocked = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: button.clone(),
                    }],
                },
            )
            .await;
        assert!(blocked.is_err_and(|e| {
            e.to_string()
                .contains("target frame does not receive pointer events")
        }));
    }
    let verified = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "cover.remove(); intercepted".to_owned(),
                }],
            },
        )
        .await?;
    assert_eq!(
        verified.eval_results.first().and_then(Value::as_i64),
        Some(0)
    );

    let iframe_res = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Hover {
                        handle: xo_btn.clone(),
                    },
                    ActKind::Click { handle: xo_btn },
                    ActKind::Scroll {
                        handle: Some(xo_scroll),
                        delta_x: 0,
                        delta_y: 120,
                    },
                    ActKind::Hover {
                        handle: sb_btn.clone(),
                    },
                    ActKind::Click { handle: sb_btn },
                    ActKind::Scroll {
                        handle: Some(sb_scroll),
                        delta_x: 0,
                        delta_y: 120,
                    },
                    ActKind::WaitMs { ms: 100 },
                    ActKind::Eval {
                        expression: "({ trapClicks: window.__topTrapClicks, trapHovers: window.__topTrapHovers, events: window.__frameEvents })".to_owned(),
                    },
                ],
            },
        )
        .await?;
    let iframe_state = iframe_res
        .eval_results
        .first()
        .ok_or_else(|| fail("missing iframe eval result"))?;
    assert_eq!(
        iframe_state["trapClicks"].as_i64(),
        Some(0),
        "iframe click accidentally hit #top-trap: {iframe_state}"
    );
    assert_eq!(
        iframe_state["trapHovers"].as_i64(),
        Some(0),
        "iframe hover accidentally hit #top-trap: {iframe_state}"
    );
    let events: Vec<&str> = iframe_state["events"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for expected in [
        "xorigin:hover",
        "xorigin:click",
        "xorigin:wheel",
        "sandbox:hover",
        "sandbox:click",
        "sandbox:wheel",
    ] {
        assert!(
            events.contains(&expected),
            "missing expected iframe event `{expected}` in {events:?}"
        );
    }

    // ------------------------------------------------------------------------
    // Item 6: `snapshot --selector` and `--max-nodes` preserve other handles & diff baseline
    // ------------------------------------------------------------------------
    let baseline = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let outside_btn = find_handle(&baseline, "Outside Action")?;

    let scoped = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                selector: Some("#typing-panel".to_owned()),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(!scoped.nodes.iter().any(|n| n.name == "Outside Action"));

    let truncated = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                max_nodes: Some(2),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert_eq!(truncated.nodes.len(), 2);

    // Outside handle from baseline must STILL work after both --selector and --max-nodes!
    let click_outside = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Click {
                        handle: outside_btn,
                    },
                    ActKind::Eval {
                        expression: "window.__outsideClicks".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(
        click_outside.eval_results.first().and_then(Value::as_i64),
        Some(1)
    );

    // Full `--diff` with `since_rev: None` must see the preserved baseline (unchanged)!
    let diff_unchanged = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: None,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(
        !diff_unchanged.changed,
        "scoped/truncated snapshot corrupted diff baseline:\n{}",
        diff_unchanged.text
    );

    // ------------------------------------------------------------------------
    // Item 7: `evaluate_js` preserves real JS exception & `wait-selector` fast-fails
    // ------------------------------------------------------------------------
    let eval_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Eval {
                        expression: "throw new TypeError('real-exception-detail-42')".to_owned(),
                    }],
                },
            )
            .await,
        "JS eval TypeError",
    )?;
    assert!(
        eval_err.to_string().contains("real-exception-detail-42"),
        "evaluate_js discarded real exception message: {eval_err}"
    );

    let t0 = Instant::now();
    let bad_sel_err = expect_err(
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::WaitForSelector {
                        state: sahasra_core::SelectorState::Attached,
                        selector: "div[".to_owned(),
                        timeout_ms: 10_000,
                    }],
                },
            )
            .await,
        "invalid CSS selector must fast-fail",
    )?;
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "WaitForSelector did not fast-fail on invalid CSS syntax (took {:?})",
        t0.elapsed()
    );
    let bad_sel_lower = bad_sel_err.to_string().to_ascii_lowercase();
    assert!(
        bad_sel_lower.contains("syntaxerror") || bad_sel_lower.contains("not a valid selector"),
        "unexpected invalid CSS selector error: {bad_sel_err}"
    );

    // ------------------------------------------------------------------------
    // Item 5: `network --failed-only` includes HTTP 404 & 500
    // ------------------------------------------------------------------------
    let _ = driver
        .network_logs(
            &hand,
            &NetworkQuery {
                clear: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "(async () => { await fetch('/api/ok'); await fetch('/api/not-found'); await fetch('/api/server-err'); return true; })()".to_owned(),
                }],
            },
        )
        .await?;

    let mut failed_net = driver
        .network_logs(
            &hand,
            &NetworkQuery {
                failed_only: true,
                ..NetworkQuery::default()
            },
        )
        .await?;
    let net_deadline = Instant::now() + Duration::from_secs(3);
    while (!failed_net.entries.iter().any(|e| e.status == Some(404))
        || !failed_net.entries.iter().any(|e| e.status == Some(500)))
        && Instant::now() < net_deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
        failed_net = driver
            .network_logs(
                &hand,
                &NetworkQuery {
                    failed_only: true,
                    ..NetworkQuery::default()
                },
            )
            .await?;
    }
    assert!(
        failed_net
            .entries
            .iter()
            .any(|e| e.status == Some(404) && e.url.contains("/api/not-found")),
        "failed_only omitted HTTP 404: {:?}",
        failed_net.entries
    );
    assert!(
        failed_net
            .entries
            .iter()
            .any(|e| e.status == Some(500) && e.url.contains("/api/server-err")),
        "failed_only omitted HTTP 500: {:?}",
        failed_net.entries
    );
    assert!(
        !failed_net.entries.iter().any(|e| e.url.contains("/api/ok")),
        "failed_only unexpectedly included HTTP 200: {:?}",
        failed_net.entries
    );

    // ------------------------------------------------------------------------
    // Item 8: `screenshot --selector` offscreen negative-offset clip bug
    // ------------------------------------------------------------------------
    let offscreen_err = expect_err(
        driver
            .capture_screenshot(
                &hand,
                &ScreenshotRequest {
                    selector: Some("#offscreen-box".to_owned()),
                    ..ScreenshotRequest::default()
                },
            )
            .await,
        "completely offscreen negative-offset selector screenshot",
    )?;
    assert!(matches!(offscreen_err, SahasraError::ProtocolError(_)));

    let partial_shot = driver
        .capture_screenshot(
            &hand,
            &ScreenshotRequest {
                selector: Some("#partial-offscreen".to_owned()),
                ..ScreenshotRequest::default()
            },
        )
        .await?;
    // Element is at left=-40, width=140 -> clipped intersection width is 100 (NOT 140!).
    assert_eq!(
        partial_shot.width, 100,
        "partially offscreen selector clip should intersect with [0, ∞): got {}x{}",
        partial_shot.width, partial_shot.height
    );

    // ------------------------------------------------------------------------
    // Item 11: Real Chrome `webp` screenshot format & `bmp` rejection
    // ------------------------------------------------------------------------
    let webp_shot = driver
        .capture_screenshot(
            &hand,
            &ScreenshotRequest {
                format: "webp".to_owned(),
                quality: Some(75),
                selector: Some("#visible-card".to_owned()),
                ..ScreenshotRequest::default()
            },
        )
        .await?;
    assert_eq!(webp_shot.format, "webp");
    assert_eq!(webp_shot.mime_type, "image/webp");
    assert_eq!(webp_shot.width, 180);
    assert_eq!(webp_shot.height, 80);
    assert!(webp_shot.byte_len > 20);

    let bmp_err = expect_err(
        driver
            .capture_screenshot(
                &hand,
                &ScreenshotRequest {
                    format: "bmp".to_owned(),
                    ..ScreenshotRequest::default()
                },
            )
            .await,
        "unsupported bmp screenshot format",
    )?;
    assert!(matches!(bmp_err, SahasraError::InvalidConfig(_)));

    driver.close().await?;
    for srv in servers {
        srv.abort();
    }
    Ok(())
}
