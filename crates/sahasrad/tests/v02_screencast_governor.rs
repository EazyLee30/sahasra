//! Integration and real-Chromium E2E tests for `sahasrad` v0.2 control-plane features:
//! 1. Live WebSocket screencast streaming (`GET /v1/hands/{id}/stream`)
//! 2. Human takeover interactive input forwarding (`POST /v1/hands/{id}/input`)
//! 3. RAM governor status and LRU auto-eviction enforcement (`GET /v1/governor/status`,
//!    `POST /v1/governor/enforce`)
//! 4. Real Chrome E2E screencast, CDP pointer/key takeover input, and live RSS governor
//!    eviction (`#[cfg(unix)]`, gated cleanly by Chrome availability /
//!    `SAHASRA_E2E_CHROME_REQUIRED=1`)

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ApiEnvelope, AuditRecord, CreateHandRequest, DaemonEvent, EngineMode, ErrorCode, GlobalConfig,
    HandId, HandState, HandSummary, InteractionMode, OverflowMode, TakeoverRequest,
};
use sahasrad::{
    AppState, HibernateRequest, HibernateResponse, HumanInputRequest, HumanInputResponse,
    NavigateAction, NavigateRequest, NavigateResponse, RamGovernorEnforceRequest,
    RamGovernorEnforceResponse, RamGovernorStatus, ScreencastWireFrame, TakeoverResponse,
    build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const WS_TEST_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const WS_EXPECTED_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}

fn require_ok<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<T> {
    if !envelope.ok {
        return Err(fail(format!(
            "{context}: expected ok=true, got error={:?}",
            envelope.error
        )));
    }
    if envelope.error.is_some() {
        return Err(fail(format!("{context}: expected error=None when ok=true")));
    }
    envelope
        .data
        .ok_or_else(|| fail(format!("{context}: expected data=Some(_)")))
}

fn require_err_code<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<(ErrorCode, bool)> {
    if envelope.ok {
        return Err(fail(format!("{context}: expected ok=false")));
    }
    if envelope.data.is_some() {
        return Err(fail(format!("{context}: expected data=None when ok=false")));
    }
    let body = envelope
        .error
        .ok_or_else(|| fail(format!("{context}: expected error=Some(_)")))?;
    Ok((body.code, body.retryable))
}

struct LoopbackServer {
    addr: SocketAddr,
    shutdown: CancellationToken,
    task: Option<JoinHandle<sahasra_core::SahasraResult<()>>>,
}

impl LoopbackServer {
    async fn start_local(config: GlobalConfig) -> TestResult<Self> {
        let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
        let (listener, local_addr) = sahasrad::uds::bind_tcp_listener(loopback).await?;
        let state = AppState::local_default(config, format!("http://{local_addr}"));
        let router = build_router(state);
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            sahasrad::uds::serve_tcp_listener(listener, router, server_shutdown).await
        });
        Ok(Self {
            addr: local_addr,
            shutdown,
            task: Some(task),
        })
    }

    async fn stop(mut self) -> TestResult {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            let server_res = timeout(IO_TIMEOUT, task).await??;
            server_res?;
        }
        Ok(())
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn send_http_raw<Resp: DeserializeOwned>(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    json_body: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let stream = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
    let (mut sender, conn) = timeout(
        IO_TIMEOUT,
        hyper::client::conn::http1::handshake(TokioIo::new(stream)),
    )
    .await??;
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, addr.to_string());
    let body = if let Some(text) = json_body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Full::new(Bytes::from(text.to_owned()))
    } else {
        Full::new(Bytes::new())
    };

    let req = builder.body(body)?;
    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();

    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode ApiEnvelope for {uri} (HTTP {status}): {err}; body={}",
            String::from_utf8_lossy(&bytes)
        ))
    })?;
    Ok((status, envelope))
}

async fn send_http_json<Req: Serialize, Resp: DeserializeOwned>(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    payload: &Req,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let body = serde_json::to_string(payload)?;
    send_http_raw(addr, method, uri, Some(&body)).await
}

async fn send_ws_upgrade_expect_error(
    addr: SocketAddr,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<serde_json::Value>)> {
    let stream = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
    let (mut sender, conn) = timeout(
        IO_TIMEOUT,
        hyper::client::conn::http1::handshake(TokioIo::new(stream)),
    )
    .await??;
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::HOST, addr.to_string())
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header("sec-websocket-key", WS_TEST_KEY)
        .header("sec-websocket-version", "13")
        .body(Full::new(Bytes::new()))?;

    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();

    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let envelope: ApiEnvelope<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|err| {
            fail(format!(
                "failed to decode error ApiEnvelope for WS {uri} (HTTP {status}): {err}; body={}",
                String::from_utf8_lossy(&bytes)
            ))
        })?;
    Ok((status, envelope))
}

struct RawWsClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl RawWsClient {
    async fn connect(addr: SocketAddr, path: &str) -> TestResult<Self> {
        let mut stream = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
        let upgrade_req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {WS_TEST_KEY}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        timeout(IO_TIMEOUT, stream.write_all(upgrade_req.as_bytes())).await??;
        timeout(IO_TIMEOUT, stream.flush()).await??;

        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let read_len = timeout(IO_TIMEOUT, stream.read(&mut chunk)).await??;
            if read_len == 0 {
                return Err(fail("EOF while reading WebSocket handshake response"));
            }
            buf.extend_from_slice(&chunk[..read_len]);
        };

        let header_text = std::str::from_utf8(&buf[..header_end])?;
        if !header_text.starts_with("HTTP/1.1 101") {
            return Err(fail(format!(
                "expected HTTP 101 Switching Protocols, got:\n{header_text}"
            )));
        }
        let has_accept = header_text.lines().any(|line| {
            line.to_ascii_lowercase()
                .starts_with("sec-websocket-accept:")
                && line.contains(WS_EXPECTED_ACCEPT)
        });
        if !has_accept {
            return Err(fail(format!(
                "missing or invalid Sec-WebSocket-Accept header:\n{header_text}"
            )));
        }

        let leftover = buf.split_off(header_end + 4);
        Ok(Self {
            stream,
            buf: leftover,
        })
    }

    async fn read_exact(&mut self, len: usize) -> TestResult<Vec<u8>> {
        let mut chunk = [0u8; 8192];
        while self.buf.len() < len {
            let read_len = timeout(IO_TIMEOUT, self.stream.read(&mut chunk)).await??;
            if read_len == 0 {
                return Err(fail("unexpected EOF while reading WebSocket frame"));
            }
            self.buf.extend_from_slice(&chunk[..read_len]);
        }
        Ok(self.buf.drain(..len).collect())
    }

    async fn next_text_frame(&mut self) -> TestResult<String> {
        let mut message_bytes = Vec::new();
        loop {
            let header = self.read_exact(2).await?;
            let fin = (header[0] & 0x80) != 0;
            let opcode = header[0] & 0x0F;
            let masked = (header[1] & 0x80) != 0;
            let len_code = header[1] & 0x7F;

            let payload_len = match len_code {
                0..=125 => usize::from(len_code),
                126 => {
                    let ext = self.read_exact(2).await?;
                    usize::from(u16::from_be_bytes([ext[0], ext[1]]))
                }
                127 => {
                    let ext = self.read_exact(8).await?;
                    let raw = u64::from_be_bytes([
                        ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                    ]);
                    usize::try_from(raw)?
                }
                _ => return Err(fail("invalid WebSocket frame length code")),
            };

            let mask_key = if masked {
                let raw = self.read_exact(4).await?;
                Some([raw[0], raw[1], raw[2], raw[3]])
            } else {
                None
            };

            let mut payload = self.read_exact(payload_len).await?;
            if let Some(mask) = mask_key {
                for (idx, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[idx % 4];
                }
            }

            match opcode {
                0x1 | 0x0 => {
                    message_bytes.extend_from_slice(&payload);
                    if fin {
                        return Ok(String::from_utf8(message_bytes)?);
                    }
                }
                0x9 => self.send_masked_frame(0xA, &payload).await?,
                0xA => {}
                0x8 => return Err(fail("received WebSocket Close frame unexpectedly")),
                other => return Err(fail(format!("unsupported WebSocket opcode {other:#x}"))),
            }
        }
    }

    async fn send_masked_frame(&mut self, opcode: u8, payload: &[u8]) -> TestResult {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(6 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));
        let len_u8 = u8::try_from(payload.len())
            .map_err(|_| fail("control frame payload exceeds 125 bytes"))?;
        if len_u8 > 125 {
            return Err(fail("control frame payload exceeds 125 bytes"));
        }
        frame.push(0x80 | len_u8);
        frame.extend_from_slice(&mask);
        for (idx, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[idx % 4]);
        }
        timeout(IO_TIMEOUT, self.stream.write_all(&frame)).await??;
        timeout(IO_TIMEOUT, self.stream.flush()).await??;
        Ok(())
    }

    async fn close(mut self) {
        let _ = self.send_masked_frame(0x8, &[]).await;
        let _ = self.stream.shutdown().await;
    }
}

async fn create_hand_http(
    addr: SocketAddr,
    name: &str,
    url: Option<&str>,
) -> TestResult<HandSummary> {
    let req = CreateHandRequest {
        name: name.to_owned(),
        enclave: "default".to_owned(),
        url: url.map(ToOwned::to_owned),
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_http_json(addr, Method::POST, "/v1/hands", &req).await?;
    assert_eq!(status, StatusCode::CREATED);
    require_ok(env, "POST /v1/hands")
}

async fn get_hand_http(addr: SocketAddr, hand_id: &str) -> TestResult<HandSummary> {
    let uri = format!("/v1/hands/{hand_id}");
    let (status, env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_http_raw(addr, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    require_ok(env, &uri)
}

async fn hibernate_hand_http(
    addr: SocketAddr,
    hand_id: &str,
    reason: &str,
) -> TestResult<HibernateResponse> {
    let uri = format!("/v1/hands/{hand_id}/hibernate");
    let req = HibernateRequest {
        reason: Some(reason.to_owned()),
    };
    let (status, env): (StatusCode, ApiEnvelope<HibernateResponse>) =
        send_http_json(addr, Method::POST, &uri, &req).await?;
    assert_eq!(status, StatusCode::OK);
    require_ok(env, &uri)
}

async fn takeover_hand_http(
    addr: SocketAddr,
    hand_id: &str,
    reason: &str,
) -> TestResult<TakeoverResponse> {
    let uri = format!("/v1/hands/{hand_id}/takeover");
    let req = TakeoverRequest {
        reason: Some(reason.to_owned()),
    };
    let (status, env): (StatusCode, ApiEnvelope<TakeoverResponse>) =
        send_http_json(addr, Method::POST, &uri, &req).await?;
    assert_eq!(status, StatusCode::OK);
    require_ok(env, &uri)
}

// ============================================================================
// Test 1 — WebSocket Screencast Streaming (`GET /v1/hands/{id}/stream`)
// ============================================================================

#[tokio::test]
async fn websocket_screencast_streaming_and_error_guards() -> TestResult {
    let server = LoopbackServer::start_local(GlobalConfig::default()).await?;
    let addr = server.addr;

    let live_hand = create_hand_http(addr, "stream-live", Some("https://example.com")).await?;
    let sleepy_hand = create_hand_http(addr, "stream-sleepy", Some("https://example.org")).await?;
    let _ =
        hibernate_hand_http(addr, sleepy_hand.hand_id.as_str(), "test hibernated stream").await?;

    // Missing hand -> 404 HAND_NOT_FOUND
    let (status, missing_env) =
        send_ws_upgrade_expect_error(addr, "/v1/hands/nonexistent/stream").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = require_err_code(missing_env, "GET /v1/hands/nonexistent/stream")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    // Hibernated hand -> 409 INVALID_STATE_TRANSITION
    let sleepy_uri = format!("/v1/hands/{}/stream", sleepy_hand.hand_id);
    let (status, sleepy_env) = send_ws_upgrade_expect_error(addr, &sleepy_uri).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (code, _) = require_err_code(sleepy_env, "GET /v1/hands/{hibernated}/stream")?;
    assert_eq!(code, ErrorCode::InvalidStateTransition);

    // Invalid query parameter -> 400 INVALID_CONFIG
    let bad_query_uri = format!("/v1/hands/{}/stream?fps=notanumber", live_hand.hand_id);
    let (status, bad_query_env) = send_ws_upgrade_expect_error(addr, &bad_query_uri).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (code, _) = require_err_code(bad_query_env, "invalid screencast query")?;
    assert_eq!(code, ErrorCode::InvalidConfig);

    // Live RFC 6455 WebSocket stream receives >= 3 valid consecutive JPEG frames
    let stream_path = format!(
        "/v1/hands/{}/stream?fps=20&quality=75&max_width=640&max_height=360",
        live_hand.hand_id
    );
    let mut ws = RawWsClient::connect(addr, &stream_path).await?;
    let mut prev_seq = 0_u64;
    for _ in 0..3 {
        let text = timeout(IO_TIMEOUT, ws.next_text_frame()).await??;
        let frame: ScreencastWireFrame = serde_json::from_str(&text)?;
        assert_eq!(frame.hand_id, live_hand.hand_id.as_str());
        assert!(
            frame.seq > prev_seq,
            "expected monotonically increasing seq (prev={prev_seq}, got={})",
            frame.seq
        );
        prev_seq = frame.seq;
        assert_eq!(frame.format, "jpeg");
        assert_eq!(frame.fps_target, 20);
        assert_eq!(frame.width, 640);
        assert_eq!(frame.height, 360);
        assert!(!frame.data_base64.is_empty());
        assert!(
            frame.data_base64.starts_with("/9j/"),
            "expected valid JPEG base64 prefix `/9j/`, got `{}`",
            &frame.data_base64[..frame.data_base64.len().min(16)]
        );
        assert!(frame.timestamp_ms > 0);
    }

    // Send WebSocket Close frame and drop socket cleanly
    ws.close().await;
    server.stop().await?;
    Ok(())
}

// ============================================================================
// Test 2 — Human Takeover Interactive Input Forwarding (`POST /v1/hands/{id}/input`)
// ============================================================================

async fn assert_input_ok(
    addr: SocketAddr,
    hand_id: &str,
    req: &HumanInputRequest,
    expected_kind: &str,
) -> TestResult<HumanInputResponse> {
    let uri = format!("/v1/hands/{hand_id}/input");
    let (status, env): (StatusCode, ApiEnvelope<HumanInputResponse>) =
        send_http_json(addr, Method::POST, &uri, req).await?;
    assert_eq!(status, StatusCode::OK);
    let resp = require_ok(env, &uri)?;
    assert_eq!(resp.hand_id, hand_id);
    assert!(resp.accepted);
    assert_eq!(resp.kind, expected_kind);
    Ok(resp)
}

async fn wait_for_cursor_events(
    ws: &mut RawWsClient,
    expected_hand_id: &HandId,
    expected_count: usize,
) -> TestResult<Vec<(f64, f64, Option<String>)>> {
    let mut seen = Vec::with_capacity(expected_count);
    for _ in 0..64 {
        let text = timeout(IO_TIMEOUT, ws.next_text_frame()).await??;
        let event: DaemonEvent = serde_json::from_str(&text)?;
        if let DaemonEvent::CursorMoved {
            hand_id,
            actor,
            color_token,
            x,
            y,
            label,
            ..
        } = event
            && &hand_id == expected_hand_id
            && actor == "human"
        {
            assert_eq!(color_token, "amber");
            seen.push((x, y, label));
            if seen.len() >= expected_count {
                return Ok(seen);
            }
        }
    }
    Err(fail(format!(
        "expected {expected_count} human CursorMoved events for {expected_hand_id}, received {}",
        seen.len()
    )))
}

async fn assert_invalid_input_payloads_rejected(addr: SocketAddr, hand_id: &str) -> TestResult {
    let input_uri = format!("/v1/hands/{hand_id}/input");
    let invalid_payloads = [
        (
            "bad pointer event",
            r#"{"kind":"pointer","event":"teleport","x":10,"y":20}"#,
        ),
        (
            "negative x coord",
            r#"{"kind":"pointer","event":"move","x":-5.0,"y":20}"#,
        ),
        (
            "invalid mouse button",
            r#"{"kind":"pointer","event":"down","x":10,"y":20,"button":"thumb"}"#,
        ),
        (
            "NaN literal in JSON",
            r#"{"kind":"pointer","event":"move","x":NaN,"y":20}"#,
        ),
        ("empty key", r#"{"kind":"key","event":"down","key":""}"#),
        (
            "bad key event",
            r#"{"kind":"key","event":"hold","key":"Enter"}"#,
        ),
        (
            "modifiers out of range",
            r#"{"kind":"key","event":"down","key":"a","modifiers":99}"#,
        ),
    ];

    for (label, raw) in invalid_payloads {
        let (status, env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_http_raw(addr, Method::POST, &input_uri, Some(raw)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {label}");
        let (code, _) = require_err_code(env, label)?;
        assert_eq!(
            code,
            ErrorCode::InvalidConfig,
            "expected INVALID_CONFIG for {label}"
        );
    }

    // Verify in-process NaN coordinate rejection as well
    let nan_req = HumanInputRequest::Pointer {
        event: "move".to_owned(),
        x: f64::NAN,
        y: 10.0,
        button: None,
        click_count: None,
        delta_x: None,
        delta_y: None,
    };
    let nan_err = nan_req
        .to_proto_event()
        .err()
        .ok_or_else(|| fail("expected NaN pointer coordinate to be rejected"))?;
    assert_eq!(nan_err.code(), ErrorCode::InvalidConfig);

    Ok(())
}

fn pointer_req(event: &str, x: f64, y: f64, button: Option<&str>) -> HumanInputRequest {
    HumanInputRequest::Pointer {
        event: event.to_owned(),
        x,
        y,
        button: button.map(ToOwned::to_owned),
        click_count: button.map(|_| 1),
        delta_x: None,
        delta_y: None,
    }
}

fn wheel_req(x: f64, y: f64, delta_x: f64, delta_y: f64) -> HumanInputRequest {
    HumanInputRequest::Pointer {
        event: "wheel".to_owned(),
        x,
        y,
        button: None,
        click_count: None,
        delta_x: Some(delta_x),
        delta_y: Some(delta_y),
    }
}

fn key_req(event: &str, key: &str, code: Option<&str>, text: Option<&str>) -> HumanInputRequest {
    HumanInputRequest::Key {
        event: event.to_owned(),
        key: key.to_owned(),
        code: code.map(ToOwned::to_owned),
        text: text.map(ToOwned::to_owned),
        modifiers: Some(0),
    }
}

#[tokio::test]
async fn human_takeover_input_forwarding_validation_and_state_guards() -> TestResult {
    let server = LoopbackServer::start_local(GlobalConfig::default()).await?;
    let addr = server.addr;

    let hand = create_hand_http(addr, "takeover-input", Some("https://example.com/auth")).await?;
    let mut events_ws = RawWsClient::connect(addr, "/v1/events").await?;

    let takeover = takeover_hand_http(addr, hand.hand_id.as_str(), "interactive MFA").await?;
    assert_eq!(takeover.state, HandState::Paused);
    assert_eq!(takeover.interaction_mode, InteractionMode::Takeover);

    // Send all 4 pointer event kinds
    let pointer_events = [
        pointer_req("move", 120.5, 240.0, None),
        pointer_req("down", 120.5, 240.0, Some("left")),
        pointer_req("up", 120.5, 240.0, Some("left")),
        wheel_req(120.5, 240.0, 0.0, 120.0),
    ];
    for req in &pointer_events {
        let _ = assert_input_ok(addr, hand.hand_id.as_str(), req, "pointer").await?;
    }

    // Send all 3 key event kinds (down, char, up)
    let key_events = [
        key_req("down", "a", Some("KeyA"), None),
        key_req("char", " ", None, Some(" ")),
        key_req("up", "a", Some("KeyA"), None),
    ];
    for req in &key_events {
        let _ = assert_input_ok(addr, hand.hand_id.as_str(), req, "key").await?;
    }

    // Verify all 4 pointer events emitted DaemonEvent::CursorMoved on /v1/events
    let cursors = wait_for_cursor_events(&mut events_ws, &hand.hand_id, 4).await?;
    assert_eq!(cursors.len(), 4);
    assert!((cursors[0].0 - 120.5).abs() < 1e-6);
    assert!((cursors[0].1 - 240.0).abs() < 1e-6);
    assert_eq!(cursors[0].2.as_deref(), Some("human:mouseMoved"));
    assert_eq!(cursors[1].2.as_deref(), Some("human:mousePressed"));
    assert_eq!(cursors[2].2.as_deref(), Some("human:mouseReleased"));
    assert_eq!(cursors[3].2.as_deref(), Some("human:mouseWheel"));

    // Invalid payloads -> 400 Bad Request
    assert_invalid_input_payloads_rejected(addr, hand.hand_id.as_str()).await?;

    // Audit trail contains hand.input records
    let audit_uri = format!("/v1/audit?hand_id={}&limit=20", hand.hand_id);
    let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
        send_http_raw(addr, Method::GET, &audit_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    let audits = require_ok(audit_env, &audit_uri)?;
    assert!(audits.iter().any(|rec| rec.action == "hand.input"));

    // Hibernate hand -> POST /v1/hands/{id}/input returns 409 Conflict
    let _ = hibernate_hand_http(addr, hand.hand_id.as_str(), "pause for input guard test").await?;
    let input_uri = format!("/v1/hands/{}/input", hand.hand_id);
    let (status, hib_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_http_json(addr, Method::POST, &input_uri, &pointer_events[0]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (code, _) = require_err_code(hib_env, "input on hibernated hand")?;
    assert_eq!(code, ErrorCode::InvalidStateTransition);

    // Delete/close a second hand -> removed from store so POST /v1/hands/{id}/input returns 404
    let closed_hand = create_hand_http(addr, "closed-input", None).await?;
    let del_uri = format!("/v1/hands/{}", closed_hand.hand_id);
    let (status, del_env): (StatusCode, ApiEnvelope<HandSummary>) =
        send_http_raw(addr, Method::DELETE, &del_uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    let closed_summary = require_ok(del_env, "DELETE /v1/hands/{id}")?;
    assert_eq!(closed_summary.state, HandState::Closed);

    let closed_input_uri = format!("/v1/hands/{}/input", closed_hand.hand_id);
    let (status, closed_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
        send_http_json(addr, Method::POST, &closed_input_uri, &key_events[0]).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (code, _) = require_err_code(closed_env, "input on deleted/closed hand")?;
    assert_eq!(code, ErrorCode::HandNotFound);

    events_ws.close().await;
    server.stop().await?;
    Ok(())
}

// ============================================================================
// Test 3 — RAM Governor Status & LRU Auto-Eviction Enforcement
// ============================================================================

async fn wait_for_ram_pressure_warning(
    ws: &mut RawWsClient,
    expected_evicted: &HandId,
) -> TestResult<(u64, u64, String)> {
    for _ in 0..64 {
        let text = timeout(IO_TIMEOUT, ws.next_text_frame()).await??;
        let event: DaemonEvent = serde_json::from_str(&text)?;
        if let DaemonEvent::RamPressureWarning {
            used_mb,
            limit_mb,
            watermark,
            affected_hands,
            ..
        } = event
            && affected_hands.contains(expected_evicted)
        {
            return Ok((used_mb, limit_mb, watermark));
        }
    }
    Err(fail(format!(
        "did not observe DaemonEvent::RamPressureWarning containing {expected_evicted}"
    )))
}

async fn get_governor_status_http(addr: SocketAddr) -> TestResult<RamGovernorStatus> {
    let (status, env): (StatusCode, ApiEnvelope<RamGovernorStatus>) =
        send_http_raw(addr, Method::GET, "/v1/governor/status", None).await?;
    assert_eq!(status, StatusCode::OK);
    require_ok(env, "GET /v1/governor/status")
}

async fn enforce_governor_http(
    addr: SocketAddr,
    req: &RamGovernorEnforceRequest,
) -> TestResult<RamGovernorEnforceResponse> {
    let (status, env): (StatusCode, ApiEnvelope<RamGovernorEnforceResponse>) =
        send_http_json(addr, Method::POST, "/v1/governor/enforce", req).await?;
    assert_eq!(status, StatusCode::OK);
    require_ok(env, "POST /v1/governor/enforce")
}

async fn assert_forced_target_eviction_and_protection(addr: SocketAddr) -> TestResult {
    // Explicit force_target_mb evicts h3 while STILL protecting takeover hand h2
    let forced_resp = enforce_governor_http(
        addr,
        &RamGovernorEnforceRequest {
            dry_run: Some(false),
            force_target_mb: Some(160),
        },
    )
    .await?;
    assert!(!forced_resp.dry_run);
    assert_eq!(forced_resp.evicted_hands, vec!["h3".to_owned()]);
    assert_eq!(forced_resp.used_mb_after, 160);
    assert_eq!(
        get_hand_http(addr, "h3").await?.state,
        HandState::Hibernated
    );
    assert_eq!(get_hand_http(addr, "h2").await?.state, HandState::Paused);

    // Even force_target_mb=0 must never evict a takeover-protected hand
    let zero_target_resp = enforce_governor_http(
        addr,
        &RamGovernorEnforceRequest {
            dry_run: Some(false),
            force_target_mb: Some(0),
        },
    )
    .await?;
    assert!(zero_target_resp.evicted_hands.is_empty());
    assert_eq!(zero_target_resp.used_mb_after, 160);
    assert_eq!(get_hand_http(addr, "h2").await?.state, HandState::Paused);

    // Empty body POST /v1/governor/enforce works with default request options
    let (empty_status, empty_env): (StatusCode, ApiEnvelope<RamGovernorEnforceResponse>) =
        send_http_raw(addr, Method::POST, "/v1/governor/enforce", None).await?;
    assert_eq!(empty_status, StatusCode::OK);
    let empty_resp = require_ok(empty_env, "empty body POST /v1/governor/enforce")?;
    assert!(!empty_resp.dry_run);
    assert!(empty_resp.evicted_hands.is_empty());
    Ok(())
}

#[tokio::test]
async fn ram_governor_status_dry_run_lru_eviction_and_takeover_protection() -> TestResult {
    let tight_cfg = GlobalConfig {
        max_ram_mb: 512,
        max_concurrent_hands: 8,
        overflow_mode: OverflowMode::LocalOnly,
        ..GlobalConfig::default()
    };
    let server = LoopbackServer::start_local(tight_cfg).await?;
    let addr = server.addr;

    // Create 3 Full hands (3 * 160 = 480 MiB => 93% of 512 MiB => critical):
    // h1 oldest idle, h2 takeover-protected, h3 most recently active.
    let h1 = create_hand_http(addr, "oldest-idle", Some("https://example.com/1")).await?;
    sleep(Duration::from_millis(15)).await;
    let h2 = create_hand_http(addr, "takeover-protected", Some("https://example.com/2")).await?;
    let _ = takeover_hand_http(addr, h2.hand_id.as_str(), "protect from eviction").await?;
    sleep(Duration::from_millis(15)).await;
    let h3 = create_hand_http(addr, "recent-active", Some("https://example.com/3")).await?;
    let nav_uri = format!("/v1/hands/{}/navigate", h3.hand_id);
    let nav_req = NavigateRequest {
        url: Some("https://example.com/3/active".to_owned()),
        action: NavigateAction::Goto,
    };
    let (status, nav_env): (StatusCode, ApiEnvelope<NavigateResponse>) =
        send_http_json(addr, Method::POST, &nav_uri, &nav_req).await?;
    assert_eq!(status, StatusCode::OK);
    let _ = require_ok(nav_env, "navigate h3")?;

    // Connect /v1/events after setup so we observe enforcement's RamPressureWarning cleanly
    let mut events_ws = RawWsClient::connect(addr, "/v1/events").await?;

    // 1. GET /v1/governor/status reports critical pressure & recommends h1 (never h2)
    let status_before = get_governor_status_http(addr).await?;
    assert_eq!(status_before.watermark, "critical");
    assert_eq!(status_before.used_mb, 480);
    assert_eq!(status_before.limit_mb, 512);
    assert!(status_before.utilization_pct >= 85);
    assert_eq!(status_before.active_hands, 3);
    assert_eq!(status_before.hibernated_hands, 0);
    assert!(
        status_before
            .recommended_evictions
            .contains(&"h1".to_owned())
    );
    assert!(
        !status_before
            .recommended_evictions
            .contains(&"h2".to_owned())
    );

    // 2. Dry-run enforcement plans h1 eviction without mutating RAM or Hand states
    let dry_resp = enforce_governor_http(
        addr,
        &RamGovernorEnforceRequest {
            dry_run: Some(true),
            force_target_mb: None,
        },
    )
    .await?;
    assert!(dry_resp.dry_run);
    assert_eq!(dry_resp.watermark_before, "critical");
    assert_eq!(dry_resp.watermark_after, "critical");
    assert_eq!(dry_resp.used_mb_before, 480);
    assert_eq!(dry_resp.used_mb_after, 480);
    assert!(dry_resp.evicted_hands.contains(&"h1".to_owned()));
    assert!(!dry_resp.evicted_hands.contains(&"h2".to_owned()));
    assert_eq!(get_hand_http(addr, "h1").await?.state, HandState::Running);

    // 3. Real enforcement hibernates h1, preserves takeover-protected h2, emits RamPressureWarning
    let live_resp = enforce_governor_http(
        addr,
        &RamGovernorEnforceRequest {
            dry_run: Some(false),
            force_target_mb: None,
        },
    )
    .await?;
    assert!(!live_resp.dry_run);
    assert_eq!(live_resp.watermark_before, "critical");
    assert_eq!(live_resp.watermark_after, "normal");
    assert_eq!(live_resp.used_mb_before, 480);
    assert!(live_resp.used_mb_after < live_resp.used_mb_before);
    assert_eq!(live_resp.used_mb_after, 320);
    assert!(live_resp.evicted_hands.contains(&"h1".to_owned()));
    assert!(!live_resp.evicted_hands.contains(&"h2".to_owned()));
    assert_eq!(
        get_hand_http(addr, "h1").await?.state,
        HandState::Hibernated
    );
    assert_eq!(get_hand_http(addr, "h2").await?.state, HandState::Paused);
    assert_eq!(get_hand_http(addr, "h3").await?.state, HandState::Running);

    let (evt_used_mb, evt_limit_mb, evt_watermark) =
        wait_for_ram_pressure_warning(&mut events_ws, &h1.hand_id).await?;
    assert_eq!(evt_used_mb, 320);
    assert_eq!(evt_limit_mb, 512);
    assert_eq!(evt_watermark, "normal");

    // 4. GET /v1/governor/status reflects hibernated_hands >= 1 and lower used_mb
    let status_after = get_governor_status_http(addr).await?;
    assert_eq!(status_after.watermark, "normal");
    assert_eq!(status_after.used_mb, 320);
    assert_eq!(status_after.active_hands, 2);
    assert!(status_after.hibernated_hands >= 1);
    assert!(status_after.recommended_evictions.is_empty());

    // 5. Explicit force_target_mb & empty-body defaults
    assert_forced_target_eviction_and_protection(addr).await?;

    events_ws.close().await;
    server.stop().await?;
    Ok(())
}

// ============================================================================
// Test 4 — Real Chrome E2E (`#[cfg(unix)]`, Chrome / SAHASRA_E2E_CHROME_REQUIRED)
// ============================================================================

#[cfg(unix)]
mod real_chrome_v02_e2e {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::http::{Method, StatusCode};
    use axum::response::Html;
    use axum::routing::get;
    use sahasra_core::{
        ApiEnvelope, GlobalConfig, HandId, HandState, SnapshotMode, SnapshotRequest,
        SnapshotResponse,
    };
    use sahasra_proto::ScreencastConfig;
    use sahasra_runtime::discover_chromium;
    use sahasrad::{
        AppState, ControlPlaneBackend, LiveChromiumBackend, RamGovernorEnforceRequest,
        ResumeRequest, ResumeResponse, ScreencastWireFrame, build_router,
    };
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};
    use tokio_util::sync::CancellationToken;

    use super::{
        RawWsClient, TestResult, assert_input_ok, create_hand_http, enforce_governor_http, fail,
        get_governor_status_http, get_hand_http, key_req, pointer_req, require_ok, send_http_json,
        takeover_hand_http, wait_for_cursor_events, wheel_req,
    };

    const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
    const CHROME_OP_TIMEOUT: Duration = Duration::from_secs(20);
    const PROCESS_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

    const INTERACTIVE_FIXTURE_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra v0.2 Takeover Fixture</title>
  <style>
    html, body { margin: 0; padding: 0; width: 100%; height: 100%; background: #ffffff; }
    #takeover-input {
      position: fixed; left: 20px; top: 20px; width: 240px; height: 40px;
      box-sizing: border-box; font-size: 16px;
    }
    #takeover-btn {
      position: fixed; left: 20px; top: 80px; width: 240px; height: 48px;
      box-sizing: border-box; font-size: 16px;
    }
    #status-banner {
      position: fixed; left: 20px; top: 150px; font-size: 18px;
    }
  </style>
</head>
<body>
  <input id="takeover-input" type="text" aria-label="Takeover Input" value="" />
  <button id="takeover-btn" type="button" aria-label="Apply Takeover">Apply Takeover</button>
  <div id="status-banner" role="status">Idle</div>
  <script>
    (() => {
      const input = document.getElementById('takeover-input');
      const btn = document.getElementById('takeover-btn');
      const status = document.getElementById('status-banner');
      btn.addEventListener('click', () => {
        const val = input.value || 'empty';
        status.textContent = 'HumanClicked: ' + val;
        document.title = 'HumanClicked: ' + val;
      });
    })();
  </script>
</body>
</html>"#;

    fn chrome_required() -> bool {
        std::env::var(CHROME_REQUIRED_ENV).ok().as_deref() == Some("1")
    }

    fn process_is_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    async fn wait_for_pid_exit(pid: u32, max_wait: Duration) -> bool {
        let deadline = Instant::now() + max_wait;
        loop {
            if !process_is_alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(Duration::from_millis(25)).await;
        }
    }

    struct FixtureServer {
        base_url: String,
        shutdown: CancellationToken,
        task: Option<JoinHandle<()>>,
    }

    impl FixtureServer {
        async fn start() -> TestResult<Self> {
            let router = Router::new().route("/", get(|| async { Html(INTERACTIVE_FIXTURE_HTML) }));
            let listener =
                TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
            let local_addr = listener.local_addr()?;
            let shutdown = CancellationToken::new();
            let server_shutdown = shutdown.clone();
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(server_shutdown.cancelled_owned())
                    .await;
            });
            Ok(Self {
                base_url: format!("http://{local_addr}"),
                shutdown,
                task: Some(task),
            })
        }

        async fn stop(mut self) {
            self.shutdown.cancel();
            if let Some(task) = self.task.take() {
                let _ = timeout(Duration::from_secs(2), task).await;
            }
        }
    }

    impl Drop for FixtureServer {
        fn drop(&mut self) {
            self.shutdown.cancel();
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    async fn verify_live_screencast(
        live: &Arc<LiveChromiumBackend>,
        addr: SocketAddr,
        hand_id: &HandId,
    ) -> TestResult {
        // 1. Direct ControlPlaneBackend::start_hand_screencast over real Chromium CDP
        let cfg = ScreencastConfig {
            format: "jpeg".to_owned(),
            quality: 75,
            max_width: 800,
            max_height: 600,
            every_nth_frame: 3,
        };
        let viewport = live
            .capture_screenshot(hand_id, sahasra_core::ScreenshotRequest::default())
            .await?;
        assert!(viewport.width > 0 && viewport.height > 0);
        let mut rx = live.start_hand_screencast(hand_id.clone(), cfg).await?;
        let mut prev_seq = 0_u64;
        for _ in 0..2 {
            let frame = timeout(CHROME_OP_TIMEOUT, rx.recv())
                .await?
                .ok_or_else(|| fail("live Chromium screencast channel closed prematurely"))?;
            assert_eq!(frame.hand_id, hand_id.as_str());
            assert_eq!(
                (frame.width, frame.height),
                (viewport.width, viewport.height)
            );
            assert!(frame.seq > prev_seq);
            prev_seq = frame.seq;
            assert!(!frame.data_base64.is_empty());
            assert!(
                frame.data_base64.starts_with("/9j/"),
                "expected real Chromium JPEG prefix `/9j/`, got `{}`",
                &frame.data_base64[..frame.data_base64.len().min(16)]
            );
            assert!(frame.timestamp_ms > 0);
        }
        // 2. Switch profiles while the first receiver is still alive. A late
        // disconnect must not tear down either WebSocket sharing the new capture.
        let ws_path =
            format!("/v1/hands/{hand_id}/stream?fps=10&quality=70&max_width=800&max_height=600");
        let mut ws = RawWsClient::connect(addr, &ws_path).await?;
        let mut other = RawWsClient::connect(addr, &ws_path).await?;
        let first = timeout(CHROME_OP_TIMEOUT, other.next_text_frame()).await??;
        let frame: ScreencastWireFrame = serde_json::from_str(&first)?;
        assert_eq!(frame.hand_id, hand_id.as_str());
        assert!(frame.data_base64.starts_with("/9j/"));
        drop(rx);
        other.close().await;
        let mut ws_prev_seq = 0_u64;
        for _ in 0..2 {
            let text = timeout(CHROME_OP_TIMEOUT, ws.next_text_frame()).await??;
            let frame: ScreencastWireFrame = serde_json::from_str(&text)?;
            assert_eq!(frame.hand_id, hand_id.as_str());
            assert!(frame.seq > ws_prev_seq);
            ws_prev_seq = frame.seq;
            assert_eq!(frame.fps_target, 10);
            assert_eq!(
                (frame.width, frame.height),
                (viewport.width, viewport.height)
            );
            assert!(!frame.data_base64.is_empty());
            assert!(frame.data_base64.starts_with("/9j/"));
            assert!(frame.timestamp_ms > 0);
        }
        ws.close().await;
        Ok(())
    }

    async fn verify_live_takeover_input_and_dom(
        addr: SocketAddr,
        hand_id: &HandId,
        events_ws: &mut RawWsClient,
    ) -> TestResult {
        let takeover = takeover_hand_http(addr, hand_id.as_str(), "real chrome takeover").await?;
        assert_eq!(takeover.state, HandState::Paused);

        // Click #takeover-input center at (100, 40) to focus input
        let focus_clicks = [
            pointer_req("move", 100.0, 40.0, None),
            pointer_req("down", 100.0, 40.0, Some("left")),
            pointer_req("up", 100.0, 40.0, Some("left")),
        ];
        for req in &focus_clicks {
            let _ = assert_input_ok(addr, hand_id.as_str(), req, "pointer").await?;
        }
        let _ = wait_for_cursor_events(events_ws, hand_id, 3).await?;

        // Dispatch real CDP key down, up, and char events typing "hi"
        let key_steps = [
            key_req("down", "h", Some("KeyH"), None),
            key_req("up", "h", Some("KeyH"), None),
            key_req("char", "i", None, Some("i")),
        ];
        for req in &key_steps {
            let _ = assert_input_ok(addr, hand_id.as_str(), req, "key").await?;
        }

        // Click #takeover-btn center at (100, 104) and send wheel event
        let button_clicks = [
            pointer_req("move", 100.0, 104.0, None),
            pointer_req("down", 100.0, 104.0, Some("left")),
            pointer_req("up", 100.0, 104.0, Some("left")),
            wheel_req(100.0, 104.0, 0.0, 40.0),
        ];
        for req in &button_clicks {
            let _ = assert_input_ok(addr, hand_id.as_str(), req, "pointer").await?;
        }
        let _ = wait_for_cursor_events(events_ws, hand_id, 4).await?;

        // Resume hand and verify real Chrome DOM captured human keystrokes and click
        let resume_uri = format!("/v1/hands/{hand_id}/resume");
        let resume_req = ResumeRequest {
            human_note: Some("verified real CDP input".to_owned()),
            snapshot: true,
        };
        let (status, resume_env): (StatusCode, ApiEnvelope<ResumeResponse>) =
            send_http_json(addr, Method::POST, &resume_uri, &resume_req).await?;
        assert_eq!(status, StatusCode::OK);
        let resumed = require_ok(resume_env, &resume_uri)?;
        assert_eq!(resumed.state, HandState::Running);

        let snap_uri = format!("/v1/hands/{hand_id}/snapshot");
        let snap_req = SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        };
        let (status, snap_env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
            send_http_json(addr, Method::POST, &snap_uri, &snap_req).await?;
        assert_eq!(status, StatusCode::OK);
        let snap = require_ok(snap_env, &snap_uri)?;
        assert_eq!(
            snap.title, "HumanClicked: hi",
            "expected real Chrome DOM click + keyboard input to update title; snapshot:\n{}",
            snap.text
        );
        assert!(
            snap.text.contains("HumanClicked: hi"),
            "expected snapshot text to contain `HumanClicked: hi`; got:\n{}",
            snap.text
        );

        Ok(())
    }

    async fn verify_live_governor_eviction(
        addr: SocketAddr,
        hand_id: &HandId,
        chrome_pid: u32,
    ) -> TestResult {
        let status_before = get_governor_status_http(addr).await?;
        assert!(
            status_before.used_mb > 0,
            "expected positive sampled RSS on LiveChromiumBackend, got {}",
            status_before.used_mb
        );
        assert_eq!(status_before.active_hands, 1);
        assert_eq!(status_before.hibernated_hands, 0);

        let enforced = enforce_governor_http(
            addr,
            &RamGovernorEnforceRequest {
                dry_run: Some(false),
                force_target_mb: Some(0),
            },
        )
        .await?;
        assert!(!enforced.dry_run);
        assert!(enforced.used_mb_before > 0);
        assert_eq!(enforced.used_mb_after, 0);
        assert_eq!(enforced.evicted_hands, vec![hand_id.to_string()]);

        let hibernated = get_hand_http(addr, hand_id.as_str()).await?;
        assert_eq!(hibernated.state, HandState::Hibernated);
        assert_eq!(hibernated.pid, None);
        assert_eq!(hibernated.rss_mb, 0);

        let exited = wait_for_pid_exit(chrome_pid, PROCESS_EXIT_TIMEOUT).await;
        assert!(
            exited,
            "expected real Chrome process pid={chrome_pid} to exit after governor hibernation"
        );

        let status_after = get_governor_status_http(addr).await?;
        assert_eq!(status_after.active_hands, 0);
        assert_eq!(status_after.hibernated_hands, 1);
        assert_eq!(status_after.used_mb, 0);

        println!(
            "real_chrome_v02_e2e: hand={hand_id} chrome_pid={chrome_pid} rss_before_mb={} rss_after_mb={} evicted={:?}",
            enforced.used_mb_before, enforced.used_mb_after, enforced.evicted_hands
        );
        Ok(())
    }

    #[tokio::test]
    async fn real_chrome_v02_screencast_input_and_governor_e2e() -> TestResult {
        let browser = match discover_chromium(None) {
            Ok(found) => found,
            Err(err) => {
                if chrome_required() {
                    return Err(fail(format!(
                        "{CHROME_REQUIRED_ENV}=1 but no Chrome/Chromium binary found: {err}"
                    )));
                }
                eprintln!(
                    "SKIP real_chrome_v02_screencast_input_and_governor_e2e: no Chrome/Chromium binary found ({err})"
                );
                return Ok(());
            }
        };

        let fixture = FixtureServer::start().await?;
        let tmp_dir = tempfile::tempdir()?;
        let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
        let (listener, local_addr) = sahasrad::uds::bind_tcp_listener(loopback).await?;

        let cfg = GlobalConfig {
            max_ram_mb: 2048,
            max_concurrent_hands: 4,
            chromium_bin: Some(browser.path.to_string_lossy().into_owned()),
            ..GlobalConfig::default()
        };
        let live = Arc::new(
            LiveChromiumBackend::new(cfg, format!("http://{local_addr}"))
                .with_enclaves_dir(tmp_dir.path().join("enclaves")),
        );
        let backend: Arc<dyn ControlPlaneBackend> =
            Arc::clone(&live) as Arc<dyn ControlPlaneBackend>;
        let router = build_router(AppState::new(backend));

        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_task = tokio::spawn(async move {
            sahasrad::uds::serve_tcp_listener(listener, router, server_shutdown).await
        });

        let outcome: TestResult = async {
            let mut events_ws = RawWsClient::connect(local_addr, "/v1/events").await?;
            let hand =
                create_hand_http(local_addr, "live-v02-chrome", Some(&fixture.base_url)).await?;
            let chrome_pid = hand
                .pid
                .ok_or_else(|| fail("expected real Chrome PID on LiveChromiumBackend hand"))?;

            verify_live_screencast(&live, local_addr, &hand.hand_id).await?;
            verify_live_takeover_input_and_dom(local_addr, &hand.hand_id, &mut events_ws).await?;
            verify_live_governor_eviction(local_addr, &hand.hand_id, chrome_pid).await?;

            events_ws.close().await;
            Ok(())
        }
        .await;

        // Always tear down server, Chromium processes, and fixture server so zero Chrome leaks
        shutdown.cancel();
        let _ = timeout(Duration::from_secs(5), server_task).await;
        live.shutdown().await;
        fixture.stop().await;

        outcome
    }
}
