//! Integration tests for Wave H Worker 1 (`h-daemon-sec`):
//! 1. Global RBAC middleware across HTTP routes and WebSocket `/v1/events?token=...`
//!    (role matrix, enclave scoping, `DELETE /v1/rbac/tokens/{id}` revocation, strict & fallback modes,
//!    and dynamic `reload_config`).
//! 2. SQLite WAL restart durability for RBAC tokens, revocations, and Cloud Hybrid fleet nodes
//!    (with zero plaintext secrets on disk).
//! 3. `DesktopHand` live OS mutation opt-in (`allow_live_desktop_mutations`) and policy guards.
//! 4. `MultiCursorService` real follower browser execution (`Navigate`, `Type`, failure accounting,
//!    and zero secret leakage).

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ApiEnvelope, ApiErrorBody, BrowserEngine, CloudNodeHealth, CloudNodeSpec, CreateHandRequest,
    DaemonEvent, EnclaveConfig, EnclavePolicyMode, ErrorCode, FleetSnapshot, GlobalConfig, HandId,
    HandSummary, HealthResponse, OverflowMode, RbacRole, SnapshotMode, SnapshotRequest,
    SnapshotResponse,
};
use sahasra_runtime::{DesktopAction, DesktopActionResult};
use sahasra_swarm::{FollowerDeliveryStatus, SemanticAction, SemanticTarget};
use sahasrad::{
    AppState, ConfigReloadRequest, ConfigReloadResponse, ControlPlaneBackend,
    CreateMultiCursorGroupRequest, DeleteFleetNodeResponse, DesktopHandActionRequest,
    EnclaveIsolationReport, EnclaveProxyStatus, ListenTarget, LiveChromiumBackend,
    LocalDaemonBackend, MintTokenRequest, MintTokenResponse, MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary, MultiCursorFollowerSpec, MultiCursorGroupInfo, RbacStatusResponse,
    RegisterFleetNodeRequest, RevokeTokenResponse, StartProxyRequest, TakeoverResponse,
    build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const WS_TEST_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const WS_EXPECTED_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}

async fn send_router<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    body_bytes: Option<Vec<u8>>,
    bearer_token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer_token {
        let auth_val = if token.starts_with("Bearer ") {
            token.to_owned()
        } else {
            format!("Bearer {token}")
        };
        builder = builder.header(header::AUTHORIZATION, auth_val);
    }
    let body = if let Some(bytes) = body_bytes {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(bytes)
    } else {
        Body::empty()
    };

    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes).map_err(|err| {
        fail(format!(
            "failed to decode ApiEnvelope for {uri} (HTTP {status}): {err}; body={raw}"
        ))
    })?;
    Ok((status, envelope, raw))
}

async fn send_json_auth<Req: Serialize, Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    payload: &Req,
    token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    let bytes = serde_json::to_vec(payload)?;
    send_router(router, method, uri, Some(bytes), token).await
}

async fn send_no_body_auth<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    send_router(router, method, uri, None, token).await
}

fn require_ok<T>(env: ApiEnvelope<T>, ctx: &str) -> TestResult<T> {
    if !env.ok {
        return Err(fail(format!(
            "{ctx}: expected ok=true, got error={:?}",
            env.error
        )));
    }
    env.data
        .ok_or_else(|| fail(format!("{ctx}: missing data payload")))
}

fn require_err<T>(env: ApiEnvelope<T>, ctx: &str) -> TestResult<ApiErrorBody> {
    if env.ok {
        return Err(fail(format!("{ctx}: expected ok=false")));
    }
    env.error
        .ok_or_else(|| fail(format!("{ctx}: missing error body")))
}

async fn assert_denied(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Vec<u8>>,
    token: Option<&str>,
    ctx: &str,
) -> TestResult {
    let (status, env, _): (StatusCode, ApiEnvelope<Value>, String) =
        send_router(router, method, uri, body, token).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{ctx}: expected 403");
    assert_eq!(
        require_err(env, ctx)?.code,
        ErrorCode::PolicyDenied,
        "{ctx}: expected PolicyDenied"
    );
    Ok(())
}

async fn mint_token_http(
    router: &Router,
    principal: &str,
    role: RbacRole,
    allowed_enclaves: Vec<&str>,
    auth_token: Option<&str>,
) -> TestResult<MintTokenResponse> {
    let req = MintTokenRequest {
        principal: principal.to_owned(),
        role,
        allowed_enclaves: allowed_enclaves
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        ttl_secs: Some(3600),
    };
    let (status, env, _): (StatusCode, ApiEnvelope<MintTokenResponse>, String) =
        send_json_auth(router, Method::POST, "/v1/rbac/tokens", &req, auth_token).await?;
    assert_eq!(status, StatusCode::CREATED);
    require_ok(env, "POST /v1/rbac/tokens")
}

async fn create_hand_http(
    router: &Router,
    name: &str,
    enclave: &str,
    url: Option<&str>,
    token: Option<&str>,
) -> TestResult<HandSummary> {
    let req = CreateHandRequest {
        name: name.to_owned(),
        enclave: enclave.to_owned(),
        url: url.map(ToOwned::to_owned),
        engine_mode: sahasra_core::EngineMode::Full,
        engine: None,
        interaction_mode: sahasra_core::InteractionMode::Headless,
    };
    let (status, env, _): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_json_auth(router, Method::POST, "/v1/hands", &req, token).await?;
    assert_eq!(status, StatusCode::CREATED);
    require_ok(env, "POST /v1/hands")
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
                return Err(fail("EOF while reading WebSocket handshake"));
            }
            buf.extend_from_slice(&chunk[..read_len]);
        };

        let header_text = std::str::from_utf8(&buf[..header_end])?;
        if !header_text.starts_with("HTTP/1.1 101") {
            return Err(fail(format!("expected 101, got:\n{header_text}")));
        }
        let has_accept = header_text.lines().any(|line| {
            line.to_ascii_lowercase()
                .starts_with("sec-websocket-accept:")
                && line.contains(WS_EXPECTED_ACCEPT)
        });
        if !has_accept {
            return Err(fail(format!(
                "invalid Sec-WebSocket-Accept:\n{header_text}"
            )));
        }

        let leftover = buf.split_off(header_end + 4);
        Ok(Self {
            stream,
            buf: leftover,
        })
    }

    async fn read_exact(&mut self, len: usize) -> TestResult<Vec<u8>> {
        let mut chunk = [0u8; 4096];
        while self.buf.len() < len {
            let read_len = timeout(IO_TIMEOUT, self.stream.read(&mut chunk)).await??;
            if read_len == 0 {
                return Err(fail("unexpected EOF reading WS frame"));
            }
            self.buf.extend_from_slice(&chunk[..read_len]);
        }
        Ok(self.buf.drain(..len).collect())
    }

    async fn next_text_frame(&mut self) -> TestResult<String> {
        let mut message = Vec::new();
        loop {
            let hdr = self.read_exact(2).await?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let payload_len = match hdr[1] & 0x7F {
                n @ 0..=125 => usize::from(n),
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
                _ => return Err(fail("invalid WS frame length")),
            };

            let mask_key = if masked {
                let raw = self.read_exact(4).await?;
                Some([raw[0], raw[1], raw[2], raw[3]])
            } else {
                None
            };
            let mut payload = self.read_exact(payload_len).await?;
            if let Some(mask) = mask_key {
                for (idx, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[idx % 4];
                }
            }

            match opcode {
                0x1 | 0x0 => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return Ok(String::from_utf8(message)?);
                    }
                }
                0x9 => self.send_masked_frame(0xA, &payload).await?,
                0xA => {}
                0x8 => return Err(fail("unexpected WS Close frame")),
                other => return Err(fail(format!("unsupported WS opcode {other:#x}"))),
            }
        }
    }

    async fn send_masked_frame(&mut self, opcode: u8, payload: &[u8]) -> TestResult {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(6 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));
        let len_u8 = u8::try_from(payload.len())?;
        frame.push(0x80 | len_u8);
        frame.extend_from_slice(&mask);
        for (idx, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[idx % 4]);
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

async fn send_ws_upgrade_expect_error(
    addr: SocketAddr,
    uri: &str,
) -> TestResult<(StatusCode, ApiEnvelope<Value>)> {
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

    let env: ApiEnvelope<Value> = serde_json::from_slice(&bytes)?;
    Ok((status, env))
}

async fn send_http_post_tcp<Req: Serialize, Resp: DeserializeOwned>(
    addr: SocketAddr,
    uri: &str,
    payload: &Req,
    token: &str,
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

    let body_bytes = serde_json::to_vec(payload)?;
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Full::new(Bytes::from(body_bytes)))?;

    let resp = timeout(IO_TIMEOUT, sender.send_request(req)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();
    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, env))
}

async fn free_loopback_addr() -> TestResult<SocketAddr> {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
    Ok(listener.local_addr()?)
}

fn start_tcp_server(
    router: Router,
    addr: SocketAddr,
) -> (
    CancellationToken,
    JoinHandle<sahasra_core::SahasraResult<()>>,
) {
    let shutdown = CancellationToken::new();
    let server_shutdown = shutdown.clone();
    let handle = tokio::spawn(async move {
        sahasrad::uds::serve(ListenTarget::Tcp(addr), router, server_shutdown).await
    });
    (shutdown, handle)
}

async fn wait_for_tcp_health(addr: SocketAddr) -> TestResult {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(stream) = TcpStream::connect(addr).await {
            drop(stream);
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(fail("timed out waiting for TCP listener"));
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

// ============================================================================
// 1. Global RBAC Middleware, Role Matrix, Enclave Scope, Revocation & WS Auth
// ============================================================================

async fn assert_viewer_matrix(router: &Router, viewer_tok: &str) -> TestResult {
    for uri in [
        "/v1/hands",
        "/v1/enclaves",
        "/v1/audit",
        "/v1/fleet/nodes",
        "/v1/license",
        "/v1/rbac/status",
    ] {
        let (status, _, _) =
            send_no_body_auth::<Value>(router, Method::GET, uri, Some(viewer_tok)).await?;
        assert_eq!(status, StatusCode::OK, "viewer GET {uri}");
    }

    assert_denied(
        router,
        Method::GET,
        "/v1/audit/export",
        None,
        Some(viewer_tok),
        "viewer audit export",
    )
    .await?;
    assert_denied(
        router,
        Method::POST,
        "/v1/hands",
        Some(br#"{"name":"deny-v","enclave":"default"}"#.to_vec()),
        Some(viewer_tok),
        "viewer create hand",
    )
    .await?;
    assert_denied(
        router,
        Method::POST,
        "/v1/rbac/tokens",
        Some(br#"{"principal":"x","role":"viewer"}"#.to_vec()),
        Some(viewer_tok),
        "viewer mint token",
    )
    .await?;
    Ok(())
}

async fn assert_operator_and_admin_matrix(
    router: &Router,
    op_tok: &str,
    admin_tok: &str,
) -> TestResult {
    let op_hand = create_hand_http(router, "op-hand", "default", None, Some(op_tok)).await?;
    let takeover_uri = format!("/v1/hands/{}/takeover", op_hand.hand_id);
    let (status, env, _) = send_json_auth::<Value, TakeoverResponse>(
        router,
        Method::POST,
        &takeover_uri,
        &json!({"reason": "op test"}),
        Some(op_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = require_ok(env, "operator takeover")?;

    let resume_uri = format!("/v1/hands/{}/resume", op_hand.hand_id);
    let (status, _, _) =
        send_no_body_auth::<Value>(router, Method::POST, &resume_uri, Some(op_tok)).await?;
    assert_eq!(status, StatusCode::OK);

    assert_denied(
        router,
        Method::GET,
        "/v1/audit/export",
        None,
        Some(op_tok),
        "operator audit export",
    )
    .await?;
    assert_denied(
        router,
        Method::POST,
        "/v1/enclaves/default/proxy/start",
        None,
        Some(op_tok),
        "operator manage enclave proxy",
    )
    .await?;
    assert_denied(
        router,
        Method::POST,
        "/v1/shutdown",
        Some(br#"{"force":false}"#.to_vec()),
        Some(op_tok),
        "operator shutdown daemon",
    )
    .await?;
    assert_denied(
        router,
        Method::POST,
        "/v1/daemon/shutdown",
        Some(br#"{"force":false}"#.to_vec()),
        Some(op_tok),
        "operator legacy daemon shutdown alias",
    )
    .await?;

    // Admin succeeds on privileged routes
    let (status, _, _) =
        send_no_body_auth::<Value>(router, Method::GET, "/v1/audit/export", Some(admin_tok))
            .await?;
    assert_eq!(status, StatusCode::OK);

    let (status, start_env, _) = send_json_auth::<StartProxyRequest, EnclaveProxyStatus>(
        router,
        Method::POST,
        "/v1/enclaves/default/proxy/start",
        &StartProxyRequest::default(),
        Some(admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(require_ok(start_env, "admin start proxy")?.running);

    let (status, _, _) = send_no_body_auth::<Value>(
        router,
        Method::POST,
        "/v1/enclaves/default/proxy/stop",
        Some(admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

async fn assert_enclave_scope_and_revocation(
    router: &Router,
    work_tok: &str,
    viewer: &MintTokenResponse,
    admin_tok: &str,
) -> TestResult {
    let work_hand = create_hand_http(router, "work-h", "work", None, Some(work_tok)).await?;
    let personal_hand =
        create_hand_http(router, "personal-h", "personal", None, Some(admin_tok)).await?;

    assert_denied(
        router,
        Method::POST,
        "/v1/hands",
        Some(br#"{"name":"deny-enc","enclave":"personal"}"#.to_vec()),
        Some(work_tok),
        "work token create personal hand",
    )
    .await?;

    let (status, _, _) = send_no_body_auth::<HandSummary>(
        router,
        Method::GET,
        &format!("/v1/hands/{}", work_hand.hand_id),
        Some(work_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    assert_denied(
        router,
        Method::GET,
        &format!("/v1/hands/{}", personal_hand.hand_id),
        None,
        Some(work_tok),
        "work token get personal hand",
    )
    .await?;

    let (status, _, _) = send_no_body_auth::<EnclaveIsolationReport>(
        router,
        Method::GET,
        "/v1/enclaves/work/isolation",
        Some(work_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    assert_denied(
        router,
        Method::GET,
        "/v1/enclaves/personal/isolation",
        None,
        Some(work_tok),
        "work token personal enclave isolation",
    )
    .await?;
    assert_denied(
        router,
        Method::GET,
        "/v1/hands?enclave=personal",
        None,
        Some(work_tok),
        "work token query personal hands",
    )
    .await?;

    // Operator cannot revoke tokens; Admin can and revocation takes immediate effect.
    assert_denied(
        router,
        Method::DELETE,
        &format!("/v1/rbac/tokens/{}", viewer.token_id),
        None,
        Some(work_tok),
        "operator revoke token",
    )
    .await?;

    let (status, rev_env, _) = send_no_body_auth::<RevokeTokenResponse>(
        router,
        Method::DELETE,
        &format!("/v1/rbac/tokens/{}", viewer.token_id),
        Some(admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rev = require_ok(rev_env, "admin revoke viewer token")?;
    assert!(rev.revoked);
    assert_eq!(rev.token_id, viewer.token_id);

    assert_denied(
        router,
        Method::GET,
        "/v1/hands",
        None,
        Some(&viewer.token),
        "revoked viewer token rejected immediately",
    )
    .await?;

    let (status, missing_env, _) = send_no_body_auth::<RevokeTokenResponse>(
        router,
        Method::DELETE,
        "/v1/rbac/tokens/tok-missing",
        Some(admin_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!require_ok(missing_env, "revoke missing token")?.revoked);
    Ok(())
}

async fn assert_ws_events_rbac(router: Router, op_tok: &str, revoked_tok: &str) -> TestResult {
    let addr = free_loopback_addr().await?;
    let (shutdown, server_task) = start_tcp_server(router, addr);
    wait_for_tcp_health(addr).await?;

    let (status_no_tok, env_no_tok) = send_ws_upgrade_expect_error(addr, "/v1/events").await?;
    assert_eq!(status_no_tok, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env_no_tok, "WS without token")?.code,
        ErrorCode::PolicyDenied
    );

    let (status_rev, env_rev) =
        send_ws_upgrade_expect_error(addr, &format!("/v1/events?token={revoked_tok}")).await?;
    assert_eq!(status_rev, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env_rev, "WS with revoked token")?.code,
        ErrorCode::PolicyDenied
    );

    let mut ws = RawWsClient::connect(addr, &format!("/v1/events?token={op_tok}")).await?;
    let (status, hand_env): (StatusCode, ApiEnvelope<HandSummary>) = send_http_post_tcp(
        addr,
        "/v1/hands",
        &CreateHandRequest {
            name: "ws-rbac-hand".to_owned(),
            enclave: "default".to_owned(),
            url: Some("https://example.com/ws-rbac".to_owned()),
            engine_mode: sahasra_core::EngineMode::Full,
            engine: None,
            interaction_mode: sahasra_core::InteractionMode::Headless,
        },
        op_tok,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let created = require_ok(hand_env, "TCP create hand")?;

    let mut saw_event = false;
    for _ in 0..8 {
        let raw = ws.next_text_frame().await?;
        let evt: DaemonEvent = serde_json::from_str(&raw)?;
        if matches!(
            evt,
            DaemonEvent::HandStateChanged { ref hand_id, .. } if *hand_id == created.hand_id
        ) {
            saw_event = true;
            break;
        }
    }
    assert!(
        saw_event,
        "expected HandStateChanged event on authenticated /v1/events"
    );

    ws.close().await;
    shutdown.cancel();
    let _ = timeout(IO_TIMEOUT, server_task).await;
    Ok(())
}

async fn setup_rbac_reload_fixture(
    dir: &Path,
) -> TestResult<(Router, Arc<LocalDaemonBackend>, std::path::PathBuf)> {
    let config_path = dir.join("config.toml");
    let enclaves_dir = dir.join("enclaves");
    fs::create_dir_all(enclaves_dir.join("work"))?;
    fs::create_dir_all(enclaves_dir.join("personal"))?;
    fs::write(
        &config_path,
        "schema_version = 1\nrequire_rbac = false\nallow_live_desktop_mutations = false\n",
    )?;
    fs::write(
        enclaves_dir.join("work/enclave.toml"),
        EnclaveConfig::default_for("work").to_toml_string()?,
    )?;
    fs::write(
        enclaves_dir.join("personal/enclave.toml"),
        EnclaveConfig::default_for("personal").to_toml_string()?,
    )?;

    let backend = Arc::new(
        LocalDaemonBackend::open_with_vault(
            GlobalConfig::default(),
            "/tmp/sahasrad-loop1-rbac.sock",
            &dir.join("vault.db"),
        )
        .await?,
    );
    backend
        .register_enclave(EnclaveConfig::default_for("work"))
        .await?;
    backend
        .register_enclave(EnclaveConfig::default_for("personal"))
        .await?;
    let state = AppState::with_runtime_dirs(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>,
        dir,
        Some(config_path.clone()),
        Some(enclaves_dir),
    );
    Ok((build_router(state), backend, config_path))
}

#[tokio::test]
async fn rbac_middleware_enforces_role_matrix_enclaves_revocation_and_ws_tokens() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (router, backend, config_path) = setup_rbac_reload_fixture(dir.path()).await?;

    let admin = mint_token_http(&router, "admin@test", RbacRole::Admin, vec![], None).await?;
    let op = mint_token_http(&router, "op@test", RbacRole::Operator, vec![], None).await?;
    let viewer = mint_token_http(&router, "viewer@test", RbacRole::Viewer, vec![], None).await?;
    let work_op =
        mint_token_http(&router, "work@test", RbacRole::Operator, vec!["work"], None).await?;

    // With require_rbac=false, unauthenticated requests remain backward compatible,
    // while invalid Bearer tokens are always denied.
    let (status, _, _) =
        send_no_body_auth::<Value>(&router, Method::GET, "/v1/hands", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_denied(
        &router,
        Method::GET,
        "/v1/hands",
        None,
        Some("shs_bad_token"),
        "invalid bearer rejected even when require_rbac=false",
    )
    .await?;

    // Dynamically enable require_rbac=true and allow_live_desktop_mutations=true via reload.
    fs::write(
        &config_path,
        "schema_version = 1\nrequire_rbac = true\nallow_live_desktop_mutations = true\n",
    )?;
    let (status, reload_env, _) = send_json_auth::<ConfigReloadRequest, ConfigReloadResponse>(
        &router,
        Method::POST,
        "/v1/system/reload",
        &ConfigReloadRequest::default(),
        Some(&admin.token),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(require_ok(reload_env, "reload_config")?.reloaded);
    assert!(backend.phase7().require_rbac());
    assert!(backend.phase7().allow_live_desktop_mutations());

    // Public /v1/health stays 200 OK; unauthenticated routes fail closed with 403.
    let (health_status, health_env, _) =
        send_no_body_auth::<HealthResponse>(&router, Method::GET, "/v1/health", None).await?;
    assert_eq!(health_status, StatusCode::OK);
    assert_eq!(require_ok(health_env, "GET /v1/health")?.status, "ok");
    assert_denied(
        &router,
        Method::GET,
        "/v1/hands",
        None,
        None,
        "unauthenticated GET /v1/hands when require_rbac=true",
    )
    .await?;
    assert_denied(
        &router,
        Method::GET,
        "/v1/rbac/status",
        None,
        None,
        "unauthenticated GET /v1/rbac/status when require_rbac=true",
    )
    .await?;

    assert_viewer_matrix(&router, &viewer.token).await?;
    assert_operator_and_admin_matrix(&router, &op.token, &admin.token).await?;
    assert_enclave_scope_and_revocation(&router, &work_op.token, &viewer, &admin.token).await?;
    assert_ws_events_rbac(router, &op.token, &viewer.token).await?;
    Ok(())
}

// ============================================================================
// 2. SQLite WAL Restart Durability (Tokens, Revocations, Fleet Nodes)
// ============================================================================

fn assert_no_plaintext_secret_in_vault_files(vault_path: &Path, secrets: &[&str]) -> TestResult {
    let mut files = vec![vault_path.to_path_buf()];
    let wal_path = Path::new(&format!("{}-wal", vault_path.display())).to_path_buf();
    if wal_path.exists() {
        files.push(wal_path);
    }
    for path in files {
        let bytes = fs::read(&path)?;
        for secret in secrets {
            if bytes.windows(secret.len()).any(|w| w == secret.as_bytes()) {
                return Err(fail(format!(
                    "plaintext secret leaked inside SQLite file `{}`",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

async fn seed_vault_boot_state(vault_path: &Path) -> TestResult<(String, String, String)> {
    let backend = LocalDaemonBackend::open_with_vault(
        GlobalConfig::default(),
        "/tmp/sahasrad-loop1-vault-1.sock",
        vault_path,
    )
    .await?;
    let router = build_router(AppState::from_local(backend));

    let admin = mint_token_http(&router, "persist-admin", RbacRole::Admin, vec![], None).await?;
    let op_keep = mint_token_http(&router, "persist-op", RbacRole::Operator, vec![], None).await?;
    let viewer_rev =
        mint_token_http(&router, "persist-rev", RbacRole::Viewer, vec![], None).await?;

    let node_req = RegisterFleetNodeRequest {
        node_id: "node-persist-1".to_owned(),
        region: "us-west-2".to_owned(),
        endpoint_url: "https://node-persist-1.sahasra.internal:8443".to_owned(),
        total_ram_mb: 16_384,
        used_ram_mb: 1_024,
        active_hands: 1,
        max_hands: 16,
        supported_engines: vec![BrowserEngine::Chromium],
        health: CloudNodeHealth::Healthy,
        labels: BTreeMap::from([("tier".to_owned(), "durable".to_owned())]),
    };
    let (status, node_env, _) = send_json_auth::<RegisterFleetNodeRequest, CloudNodeSpec>(
        &router,
        Method::POST,
        "/v1/fleet/nodes",
        &node_req,
        Some(&admin.token),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        require_ok(node_env, "register node-persist-1")?.node_id,
        "node-persist-1"
    );

    let (status, rev_env, _) = send_no_body_auth::<RevokeTokenResponse>(
        &router,
        Method::DELETE,
        &format!("/v1/rbac/tokens/{}", viewer_rev.token_id),
        Some(&admin.token),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(require_ok(rev_env, "revoke viewer_rev")?.revoked);

    Ok((admin.token, op_keep.token, viewer_rev.token))
}

#[tokio::test]
async fn vault_sqlite_wal_persists_rbac_tokens_revocations_and_fleet_nodes_across_restart()
-> TestResult {
    let dir = tempfile::tempdir()?;
    let vault_path = dir.path().join("state.db");
    let (admin_tok, op_keep_tok, revoked_tok) = seed_vault_boot_state(&vault_path).await?;
    assert_no_plaintext_secret_in_vault_files(
        &vault_path,
        &[&admin_tok, &op_keep_tok, &revoked_tok],
    )?;

    // Boot 2: reopen with require_rbac=true, verify persisted auth, revocation, and fleet node.
    {
        let cfg = GlobalConfig {
            require_rbac: true,
            overflow_mode: OverflowMode::CloudOnPressure,
            ..GlobalConfig::default()
        };
        let backend = LocalDaemonBackend::open_with_vault(
            cfg,
            "/tmp/sahasrad-loop1-vault-2.sock",
            &vault_path,
        )
        .await?;
        let router = build_router(AppState::from_local(backend));

        let (status, rbac_env, _) = send_no_body_auth::<RbacStatusResponse>(
            &router,
            Method::GET,
            "/v1/rbac/status",
            Some(&op_keep_tok),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let rbac_status = require_ok(rbac_env, "RBAC status after restart")?;
        assert!(rbac_status.enabled);
        assert_eq!(rbac_status.token_count, 3);
        assert_eq!(rbac_status.current_principal, "persist-op");

        assert_denied(
            &router,
            Method::GET,
            "/v1/hands",
            None,
            Some(&revoked_tok),
            "revoked token remains denied after restart",
        )
        .await?;

        let (status, fleet_env, _) = send_no_body_auth::<FleetSnapshot>(
            &router,
            Method::GET,
            "/v1/fleet/nodes",
            Some(&op_keep_tok),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let snap = require_ok(fleet_env, "fleet snapshot after restart")?;
        assert_eq!(snap.total_nodes, 1);
        assert_eq!(snap.nodes[0].node_id, "node-persist-1");

        let (status, del_env, _) = send_no_body_auth::<DeleteFleetNodeResponse>(
            &router,
            Method::DELETE,
            "/v1/fleet/nodes/node-persist-1",
            Some(&admin_tok),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert!(require_ok(del_env, "delete node-persist-1")?.removed);
    }

    // Boot 3: verify deleted fleet node does not reappear after another restart.
    let cfg = GlobalConfig {
        require_rbac: true,
        ..GlobalConfig::default()
    };
    let backend =
        LocalDaemonBackend::open_with_vault(cfg, "/tmp/sahasrad-loop1-vault-3.sock", &vault_path)
            .await?;
    let router = build_router(AppState::from_local(backend));
    let (status, fleet_env, _) = send_no_body_auth::<FleetSnapshot>(
        &router,
        Method::GET,
        "/v1/fleet/nodes",
        Some(&op_keep_tok),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        require_ok(fleet_env, "fleet empty after delete")?.total_nodes,
        0
    );
    Ok(())
}

// ============================================================================
// 3. DesktopHand Live OS Mutation Opt-In & Enclave Policy Guards
// ============================================================================

fn desktop_click_request(enclave: &str, approved: bool, button: &str) -> DesktopHandActionRequest {
    DesktopHandActionRequest {
        enclave: Some(enclave.to_owned()),
        hand_id: Some("desk-live-1".to_owned()),
        approved,
        use_mock: false,
        action: DesktopAction::Click {
            x: 100,
            y: 100,
            button: button.to_owned(),
        },
    }
}

#[tokio::test]
async fn desktop_hand_live_os_mutations_require_opt_in_and_enclave_policy() -> TestResult {
    let mut auto_enc = EnclaveConfig::default_for("desk-auto");
    auto_enc.policy.mode = EnclavePolicyMode::Autonomous;
    let mut sup_enc = EnclaveConfig::default_for("desk-sup");
    sup_enc.policy.mode = EnclavePolicyMode::Supervised;
    let mut human_enc = EnclaveConfig::default_for("desk-human");
    human_enc.policy.mode = EnclavePolicyMode::HumanOnly;

    let denied_backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-loop1-desk-deny.sock",
    );
    denied_backend.register_enclave(auto_enc.clone()).await?;
    let denied_router = build_router(AppState::from_local(denied_backend));

    assert_denied(
        &denied_router,
        Method::POST,
        "/v1/hands/desktop/action",
        Some(serde_json::to_vec(&desktop_click_request(
            "desk-auto",
            true,
            "left",
        ))?),
        None,
        "live desktop click denied when allow_live_desktop_mutations=false",
    )
    .await?;

    let live_backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-loop1-desk-allow.sock",
    )
    .with_allow_live_desktop_mutations(true);
    assert!(live_backend.phase7().allow_live_desktop_mutations());
    live_backend.register_enclave(auto_enc).await?;
    live_backend.register_enclave(sup_enc).await?;
    live_backend.register_enclave(human_enc).await?;
    let live_router = build_router(AppState::from_local(live_backend));

    assert_denied(
        &live_router,
        Method::POST,
        "/v1/hands/desktop/action",
        Some(serde_json::to_vec(&desktop_click_request(
            "desk-human",
            true,
            "left",
        ))?),
        None,
        "HumanOnly denies live desktop click even with opt-in",
    )
    .await?;
    assert_denied(
        &live_router,
        Method::POST,
        "/v1/hands/desktop/action",
        Some(serde_json::to_vec(&desktop_click_request(
            "desk-sup", false, "left",
        ))?),
        None,
        "Supervised unapproved denies live desktop click even with opt-in",
    )
    .await?;

    // Invalid mouse button verifies opt-in passed the live-OS gate without touching host GUI.
    let (status, env, _): (StatusCode, ApiEnvelope<DesktopActionResult>, String) = send_json_auth(
        &live_router,
        Method::POST,
        "/v1/hands/desktop/action",
        &desktop_click_request("desk-auto", true, "invalid_test_button"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        require_err(env, "opt-in reached parameter validation")?.code,
        ErrorCode::InvalidConfig
    );

    let live_chromium = LiveChromiumBackend::new(
        GlobalConfig {
            allow_live_desktop_mutations: true,
            require_rbac: true,
            ..GlobalConfig::default()
        },
        "/tmp/sahasrad-loop1-live-cfg.sock",
    );
    assert!(live_chromium.phase7().allow_live_desktop_mutations());
    assert!(live_chromium.phase7().require_rbac());
    Ok(())
}

// ============================================================================
// 4. MultiCursorService Real Follower Browser Execution & Redaction
// ============================================================================

async fn setup_multicursor_hands_and_group(router: &Router) -> TestResult {
    let h1 = create_hand_http(
        router,
        "leader",
        "mc-live",
        Some("https://example.com/leader"),
        None,
    )
    .await?;
    let h2 = create_hand_http(router, "follower-a", "mc-live", None, None).await?;
    let h3 = create_hand_http(router, "follower-b", "mc-live", None, None).await?;
    assert_eq!(h1.hand_id, HandId::new("h1"));
    assert_eq!(h2.hand_id, HandId::new("h2"));
    assert_eq!(h3.hand_id, HandId::new("h3"));

    let create_group_req = CreateMultiCursorGroupRequest {
        group_id: Some("mc-exec".to_owned()),
        leader: h1.hand_id,
        followers: vec![
            MultiCursorFollowerSpec {
                hand_id: h2.hand_id,
                enclave: Some("mc-live".to_owned()),
                vars: BTreeMap::from([
                    ("email".to_owned(), "alice@example.com".to_owned()),
                    ("path".to_owned(), "alpha".to_owned()),
                ]),
                secrets: BTreeMap::from([("pass".to_owned(), "ALICE-PASS-111".to_owned())]),
            },
            MultiCursorFollowerSpec {
                hand_id: h3.hand_id,
                enclave: Some("mc-live".to_owned()),
                vars: BTreeMap::from([
                    ("email".to_owned(), "bob@example.com".to_owned()),
                    ("path".to_owned(), "beta".to_owned()),
                ]),
                secrets: BTreeMap::from([("pass".to_owned(), "BOB-PASS-222".to_owned())]),
            },
        ],
        jitter_min_ms: 0,
        jitter_max_ms: 5,
    };
    let (status, grp_env, _) =
        send_json_auth::<CreateMultiCursorGroupRequest, MultiCursorGroupInfo>(
            router,
            Method::POST,
            "/v1/multicursor/groups",
            &create_group_req,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(require_ok(grp_env, "create mc-exec")?.followers.len(), 2);
    Ok(())
}

async fn assert_multicursor_navigate_and_type(router: &Router) -> TestResult {
    let nav_bcast = MultiCursorBroadcastRequest {
        action: SemanticAction::Navigate {
            url_template: "https://example.com/{{path}}?api={{api_key}}".to_owned(),
        },
        extra_vars: BTreeMap::new(),
        extra_secrets: BTreeMap::from([("api_key".to_owned(), "KEY-SECRET-777".to_owned())]),
    };
    let (status, nav_env, nav_raw) =
        send_json_auth::<MultiCursorBroadcastRequest, MultiCursorBroadcastSummary>(
            router,
            Method::POST,
            "/v1/multicursor/groups/mc-exec/broadcast",
            &nav_bcast,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let nav_summary = require_ok(nav_env, "broadcast Navigate")?;
    assert_eq!(nav_summary.delivered, 2);
    assert_eq!(nav_summary.failed, 0);
    assert!(!nav_raw.contains("KEY-SECRET-777"));
    assert!(nav_raw.contains("[REDACTED]"));

    let (_, h1_env, _) =
        send_no_body_auth::<HandSummary>(router, Method::GET, "/v1/hands/h1", None).await?;
    let (_, h2_env, _) =
        send_no_body_auth::<HandSummary>(router, Method::GET, "/v1/hands/h2", None).await?;
    let (_, h3_env, _) =
        send_no_body_auth::<HandSummary>(router, Method::GET, "/v1/hands/h3", None).await?;
    assert_eq!(
        require_ok(h1_env, "h1 unchanged")?.url.as_deref(),
        Some("https://example.com/leader")
    );
    assert_eq!(
        require_ok(h2_env, "h2 navigated")?.url.as_deref(),
        Some("https://example.com/alpha?api=KEY-SECRET-777")
    );
    assert_eq!(
        require_ok(h3_env, "h3 navigated")?.url.as_deref(),
        Some("https://example.com/beta?api=KEY-SECRET-777")
    );

    let type_bcast = MultiCursorBroadcastRequest {
        action: SemanticAction::Type {
            target: SemanticTarget::by_role_name("textbox", "Search"),
            text_template: "{{email}}:{{pass}}:{{pin}}".to_owned(),
            submit: true,
        },
        extra_vars: BTreeMap::new(),
        extra_secrets: BTreeMap::from([("pin".to_owned(), "PIN-9090".to_owned())]),
    };
    let (status, type_env, type_raw) =
        send_json_auth::<MultiCursorBroadcastRequest, MultiCursorBroadcastSummary>(
            router,
            Method::POST,
            "/v1/multicursor/groups/mc-exec/broadcast",
            &type_bcast,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let type_summary = require_ok(type_env, "broadcast Type")?;
    assert_eq!(type_summary.delivered, 2);
    assert_eq!(type_summary.failed, 0);
    for secret in ["ALICE-PASS-111", "BOB-PASS-222", "PIN-9090"] {
        assert!(!type_raw.contains(secret), "secret `{secret}` leaked");
    }

    let snap_req = SnapshotRequest {
        mode: SnapshotMode::Full,
        since_rev: None,
        max_nodes: None,
        include_text: false,
        selector: None,
        include_iframes: false,
    };
    for (hand_id, expected_val) in [
        ("h2", "alice@example.com:ALICE-PASS-111:PIN-9090"),
        ("h3", "bob@example.com:BOB-PASS-222:PIN-9090"),
    ] {
        let (_, snap_env, _) = send_json_auth::<SnapshotRequest, SnapshotResponse>(
            router,
            Method::POST,
            &format!("/v1/hands/{hand_id}/snapshot"),
            &snap_req,
            None,
        )
        .await?;
        let snap = require_ok(snap_env, "follower snapshot")?;
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "textbox" && n.value.as_deref() == Some(expected_val))
        );
    }
    Ok(())
}

#[tokio::test]
async fn multicursor_real_follower_execution_updates_hands_and_redacts_secrets() -> TestResult {
    let backend = LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/sahasrad-loop1-multicursor.sock",
    );
    let mut mc_enclave = EnclaveConfig::default_for("mc-live");
    mc_enclave.policy.mode = EnclavePolicyMode::Autonomous;
    mc_enclave.policy.allow_multi_cursor = true;
    mc_enclave.network.deny_domains = vec!["blocked.evil.test".to_owned()];
    backend.register_enclave(mc_enclave).await?;

    let router = build_router(AppState::from_local(backend));
    setup_multicursor_hands_and_group(&router).await?;
    assert_multicursor_navigate_and_type(&router).await?;

    // Blocked navigation fails follower execution, increments failed, and scrubs secrets.
    let blocked_bcast = MultiCursorBroadcastRequest {
        action: SemanticAction::Navigate {
            url_template: "https://blocked.evil.test/{{pass}}".to_owned(),
        },
        extra_vars: BTreeMap::new(),
        extra_secrets: BTreeMap::new(),
    };
    let (status, fail_env, fail_raw) =
        send_json_auth::<MultiCursorBroadcastRequest, MultiCursorBroadcastSummary>(
            &router,
            Method::POST,
            "/v1/multicursor/groups/mc-exec/broadcast",
            &blocked_bcast,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let fail_summary = require_ok(fail_env, "broadcast blocked domain")?;
    assert_eq!(fail_summary.delivered, 0);
    assert_eq!(fail_summary.failed, 2);
    for delivery in &fail_summary.deliveries {
        assert_eq!(delivery.status, FollowerDeliveryStatus::TemplateError);
        assert!(delivery.error.is_some());
    }
    for secret in ["ALICE-PASS-111", "BOB-PASS-222"] {
        assert!(!fail_raw.contains(secret));
    }

    // Unknown handle target also fails follower execution cleanly.
    let missing_click = MultiCursorBroadcastRequest {
        action: SemanticAction::Click {
            target: SemanticTarget::by_handle("@missing:e99"),
        },
        extra_vars: BTreeMap::new(),
        extra_secrets: BTreeMap::new(),
    };
    let (status, click_env, _) =
        send_json_auth::<MultiCursorBroadcastRequest, MultiCursorBroadcastSummary>(
            &router,
            Method::POST,
            "/v1/multicursor/groups/mc-exec/broadcast",
            &missing_click,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let click_summary = require_ok(click_env, "broadcast missing handle")?;
    assert_eq!(click_summary.delivered, 0);
    assert_eq!(click_summary.failed, 2);
    Ok(())
}
