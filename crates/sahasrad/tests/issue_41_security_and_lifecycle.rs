//! End-to-end regression tests covering all 17 fixes from GitHub Issue #41:
//! 1. `?enclave=` query-parameter spoofing & duplicate query param pollution
//! 2. Enclave-scoped Admin privilege escalation & cross-scope token revocation
//! 3. Cross-enclave `HttpOnly` cookie theft & execution across scripts, schedules,
//!    multi-cursor groups, DAG runs, and Swarms (+ `enclaves` on `DagRunSummary` & Swarm response)
//! 4. Reserved hand names (`api`, `script`, `mcp`, `desktop`) & path-unsafe hand/enclave names
//! 5. `human_only` & `supervised` (`pause_on_urls` / `pause_on_actions`) caller-source enforcement
//! 6. Unscoped list & audit endpoints filtered strictly to caller `allowed_enclaves`
//! 7. RBAC `status()` vs enforcement mode consistency when `require_rbac = false`
//! 8. Real RBAC principal audit actor attribution & persisted SQLite hash-chain tamper detection
//! 9. Name-based `takeover`/`resume`/`hibernate`/`delete` canonicalizing `hand_id`
//! 10. Viewer role blocked from clearing console/network logs via `?clear=true`
//! 11. Cross-enclave duplicate hand-name errors hiding foreign `hand_id`
//! 12. `act wait <ms>` cap aligned to `30_000` (no silent 2000ms truncation)
//! 13. (Covered in `live_backend::tests::live_backend_delete_hand_cancels_*`)
//! 14. Scheduler atomic-save mutex + unique temp filename race elimination
//! 15. Simulated backend accepting `"webp"` screenshots (`image/webp`)
//! 16. Query (`include_hibernated`, `actor`/`action`/`outcome`/`since`) & WS `/v1/events` subscribe filtering
//! 17. Simulated recorder capturing `ActKind::Navigate`

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use chrono::Utc;
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ActKind, ActRequest, ApiEnvelope, ApiErrorBody, AuditRecord, CreateHandRequest, DaemonEvent,
    EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig, HandState, HandSummary,
    InteractionMode, RbacRole, ScreenshotRequest, ScreenshotResponse,
};
use sahasrad::{
    AppState, AuditExportResponse, ControlPlaneBackend, CreateMultiCursorGroupRequest,
    CreateScheduleRequest, DagApproveRequest, DagRunSummary, HibernateRequest, HibernateResponse,
    LocalDaemonBackend, MintTokenRequest, MintTokenResponse, MultiCursorFollowerSpec,
    MultiCursorGroupInfo, NavigateRequest, RbacStatusResponse, ResumeRequest, ResumeResponse,
    RevokeTokenResponse, ScheduleManager, ScheduleTaskSummary, StartScriptRecordingRequest,
    StopScriptRecordingRequest, StopScriptRecordingResponse, SwarmRunStatusResponse,
    TakeoverResponse, WatchTrigger, build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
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

fn enclave_cfg(name: &str, mode: EnclavePolicyMode) -> EnclaveConfig {
    let mut cfg = EnclaveConfig::default_for(name);
    cfg.policy.mode = mode;
    if mode != EnclavePolicyMode::HumanOnly {
        cfg.policy.allow_multi_cursor = true;
    }
    cfg
}

fn strict_rbac_config() -> GlobalConfig {
    GlobalConfig {
        require_rbac: true,
        ..GlobalConfig::default()
    }
}

async fn send_router_with_headers<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    body_bytes: Option<Vec<u8>>,
    bearer_token: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer_token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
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

async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    payload: &Req,
    token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    let bytes = serde_json::to_vec(payload)?;
    send_router_with_headers(router, method, uri, Some(bytes), token, &[]).await
}

async fn send_no_body<Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>, String)> {
    send_router_with_headers(router, method, uri, None, token, &[]).await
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

async fn assert_forbidden_headers(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Value>,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    ctx: &str,
) -> TestResult<ApiErrorBody> {
    let body = payload.map(serde_json::to_vec).transpose()?;
    let (status, env, raw): (StatusCode, ApiEnvelope<Value>, String) =
        send_router_with_headers(router, method, uri, body, token, extra_headers).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{ctx}: raw={raw}");
    let err = require_err(env, ctx)?;
    assert_eq!(err.code, ErrorCode::PolicyDenied, "{ctx}: raw={raw}");
    Ok(err)
}

async fn assert_forbidden(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Value>,
    token: Option<&str>,
    ctx: &str,
) -> TestResult<ApiErrorBody> {
    assert_forbidden_headers(router, method, uri, payload, token, &[], ctx).await
}

async fn assert_bad_request(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Value>,
    token: Option<&str>,
    ctx: &str,
) -> TestResult<ApiErrorBody> {
    let body = payload.map(serde_json::to_vec).transpose()?;
    let (status, env, raw): (StatusCode, ApiEnvelope<Value>, String) =
        send_router_with_headers(router, method, uri, body, token, &[]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{ctx}: raw={raw}");
    let err = require_err(env, ctx)?;
    assert_eq!(err.code, ErrorCode::InvalidConfig, "{ctx}: raw={raw}");
    Ok(err)
}

async fn mint_token(
    router: &Router,
    principal: &str,
    role: RbacRole,
    allowed_enclaves: &[&str],
    auth_token: Option<&str>,
) -> TestResult<MintTokenResponse> {
    let req = MintTokenRequest {
        principal: principal.to_owned(),
        role,
        allowed_enclaves: allowed_enclaves.iter().map(|s| (*s).to_owned()).collect(),
        ttl_secs: Some(3600),
    };
    let (status, env, raw): (StatusCode, ApiEnvelope<MintTokenResponse>, String) =
        send_json(router, Method::POST, "/v1/rbac/tokens", &req, auth_token).await?;
    assert_eq!(status, StatusCode::CREATED, "mint {principal}: {raw}");
    require_ok(env, "mint_token")
}

async fn create_hand(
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
        engine_mode: EngineMode::Full,
        engine: None,
        interaction_mode: InteractionMode::Headless,
    };
    let (status, env, raw): (StatusCode, ApiEnvelope<HandSummary>, String) =
        send_json(router, Method::POST, "/v1/hands", &req, token).await?;
    assert_eq!(status, StatusCode::CREATED, "create_hand {name}: {raw}");
    require_ok(env, "create_hand")
}

async fn setup_strict_work_personal() -> TestResult<(
    Arc<LocalDaemonBackend>,
    Router,
    MintTokenResponse,
    MintTokenResponse,
)> {
    let backend = Arc::new(LocalDaemonBackend::new(
        strict_rbac_config(),
        "/tmp/issue41-strict.sock",
    ));
    backend
        .register_enclave(enclave_cfg("work", EnclavePolicyMode::Autonomous))
        .await?;
    backend
        .register_enclave(enclave_cfg("personal", EnclavePolicyMode::Autonomous))
        .await?;

    let owner = backend
        .mint_rbac_token(MintTokenRequest {
            principal: "root-owner@test".to_owned(),
            role: RbacRole::Owner,
            allowed_enclaves: Vec::new(),
            ttl_secs: Some(3600),
        })
        .await?;
    let router = build_router(AppState::new(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>
    ));
    let work_op = mint_token(
        &router,
        "work-op@test",
        RbacRole::Operator,
        &["work"],
        Some(&owner.token),
    )
    .await?;
    Ok((backend, router, owner, work_op))
}

async fn send_http_tcp<Resp: DeserializeOwned>(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    payload: Option<&Value>,
    bearer: Option<&str>,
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
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let body = if let Some(val) = payload {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Full::new(Bytes::from(serde_json::to_vec(val)?))
    } else {
        Full::new(Bytes::new())
    };

    let resp = timeout(IO_TIMEOUT, sender.send_request(builder.body(body)?)).await??;
    let status = resp.status();
    let bytes = timeout(IO_TIMEOUT, resp.into_body().collect())
        .await??
        .to_bytes();
    drop(sender);
    let _ = timeout(IO_TIMEOUT, conn_task).await;

    let env: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, env))
}

struct RawWsClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl RawWsClient {
    async fn connect(addr: SocketAddr, path: &str) -> TestResult<Self> {
        let mut stream = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {WS_TEST_KEY}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        timeout(IO_TIMEOUT, stream.write_all(req.as_bytes())).await??;
        timeout(IO_TIMEOUT, stream.flush()).await??;

        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = timeout(IO_TIMEOUT, stream.read(&mut chunk)).await??;
            if n == 0 {
                return Err(fail("EOF during WebSocket handshake"));
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let header_text = std::str::from_utf8(&buf[..header_end])?;
        if !header_text.starts_with("HTTP/1.1 101") || !header_text.contains(WS_EXPECTED_ACCEPT) {
            return Err(fail(format!(
                "unexpected WS upgrade response:\n{header_text}"
            )));
        }

        let leftover = buf.split_off(header_end + 4);
        Ok(Self {
            stream,
            buf: leftover,
        })
    }

    async fn read_exact_timeout(&mut self, len: usize, wait: Duration) -> TestResult<Vec<u8>> {
        let mut chunk = [0u8; 4096];
        while self.buf.len() < len {
            let n = timeout(wait, self.stream.read(&mut chunk)).await??;
            if n == 0 {
                return Err(fail("EOF reading WS frame"));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
        Ok(self.buf.drain(..len).collect())
    }

    async fn next_text_frame(&mut self, wait: Duration) -> TestResult<String> {
        let mut msg = Vec::new();
        loop {
            let hdr = self.read_exact_timeout(2, wait).await?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let payload_len = match hdr[1] & 0x7F {
                n @ 0..=125 => usize::from(n),
                126 => {
                    let ext = self.read_exact_timeout(2, wait).await?;
                    usize::from(u16::from_be_bytes([ext[0], ext[1]]))
                }
                127 => {
                    let ext = self.read_exact_timeout(8, wait).await?;
                    let raw = u64::from_be_bytes([
                        ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                    ]);
                    usize::try_from(raw)?
                }
                _ => return Err(fail("invalid WS payload len")),
            };

            let mask_key = if masked {
                let raw = self.read_exact_timeout(4, wait).await?;
                Some([raw[0], raw[1], raw[2], raw[3]])
            } else {
                None
            };
            let mut payload = self.read_exact_timeout(payload_len, wait).await?;
            if let Some(mask) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }
            }

            match opcode {
                0x1 | 0x0 => {
                    msg.extend_from_slice(&payload);
                    if fin {
                        return Ok(String::from_utf8(msg)?);
                    }
                }
                0x9 => self.send_masked_frame(0xA, &payload).await?,
                0xA => {}
                0x8 => return Err(fail("unexpected WS Close")),
                other => return Err(fail(format!("unexpected WS opcode {other:#x}"))),
            }
        }
    }

    async fn send_masked_frame(&mut self, opcode: u8, payload: &[u8]) -> TestResult {
        let mask = [0x11u8, 0x22, 0x33, 0x44];
        let mut frame = Vec::with_capacity(10 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));
        if payload.len() <= 125 {
            frame.push(0x80 | u8::try_from(payload.len())?);
        } else {
            frame.push(0x80 | 0x7e);
            frame.extend_from_slice(&u16::try_from(payload.len())?.to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        timeout(IO_TIMEOUT, self.stream.write_all(&frame)).await??;
        timeout(IO_TIMEOUT, self.stream.flush()).await??;
        Ok(())
    }

    async fn send_text(&mut self, text: &str) -> TestResult {
        self.send_masked_frame(0x1, text.as_bytes()).await
    }

    async fn close(mut self) {
        let _ = self.send_masked_frame(0x8, &[]).await;
        let _ = self.stream.shutdown().await;
    }
}

#[tokio::test]
async fn item1_query_enclave_spoofing_and_duplicate_query_params_rejected() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let work_hand = create_hand(
        &router,
        "w-hand",
        "work",
        Some("https://work.example"),
        Some(&owner.token),
    )
    .await?;
    let p_hand = create_hand(
        &router,
        "p-hand",
        "personal",
        Some("https://personal.example"),
        Some(&owner.token),
    )
    .await?;
    let act_body = json!({ "actions": [{ "kind": "wait_ms", "ms": 1 }] });
    let create_personal = json!({ "name": "spoofed", "enclave": "personal" });

    let blocked = [
        (
            Method::POST,
            format!("/v1/hands/{}/act?enclave=work", p_hand.hand_id),
            Some(&act_body),
        ),
        (
            Method::GET,
            format!("/v1/hands/{}?enclave=work", p_hand.hand_id),
            None,
        ),
        (
            Method::DELETE,
            format!("/v1/hands/{}?enclave=work", p_hand.hand_id),
            None,
        ),
        (
            Method::POST,
            "/v1/hands?enclave=work".to_owned(),
            Some(&create_personal),
        ),
        (
            Method::GET,
            "/v1/enclaves/personal/isolation?enclave=work".to_owned(),
            None,
        ),
        (
            Method::GET,
            "/v1/hands?enclave=work&enclave=personal".to_owned(),
            None,
        ),
        (
            Method::GET,
            "/v1/audit?enclave=work&enclave=personal".to_owned(),
            None,
        ),
    ];
    for (method, uri, body) in blocked {
        assert_forbidden(&router, method, &uri, body, Some(&work_op.token), &uri).await?;
    }

    let (status, env, _): (StatusCode, ApiEnvelope<Vec<HandSummary>>, String) = send_no_body(
        &router,
        Method::GET,
        "/v1/hands?enclave=work",
        Some(&work_op.token),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let hands = require_ok(env, "GET /v1/hands?enclave=work")?;
    assert_eq!(hands.len(), 1);
    assert_eq!(hands[0].hand_id, work_hand.hand_id);
    Ok(())
}

#[tokio::test]
async fn item2_enclave_scoped_admin_cannot_escalate_or_revoke_foreign_tokens() -> TestResult {
    let (_backend, router, owner, _work_op) = setup_strict_work_personal().await?;
    let global_admin = mint_token(
        &router,
        "global-admin@test",
        RbacRole::Admin,
        &[],
        Some(&owner.token),
    )
    .await?;
    let work_admin = mint_token(
        &router,
        "work-admin@test",
        RbacRole::Admin,
        &["work"],
        Some(&owner.token),
    )
    .await?;
    let personal_op = mint_token(
        &router,
        "personal-op@test",
        RbacRole::Operator,
        &["personal"],
        Some(&owner.token),
    )
    .await?;

    for payload in [
        json!({ "principal": "e1", "role": "owner", "allowed_enclaves": ["work"] }),
        json!({ "principal": "e2", "role": "admin", "allowed_enclaves": [] }),
        json!({ "principal": "e3", "role": "operator", "allowed_enclaves": ["*"] }),
        json!({ "principal": "e4", "role": "operator", "allowed_enclaves": ["personal"] }),
        json!({ "principal": "e5", "role": "operator", "allowed_enclaves": ["work", "personal"] }),
    ] {
        assert_forbidden(
            &router,
            Method::POST,
            "/v1/rbac/tokens",
            Some(&payload),
            Some(&work_admin.token),
            "scoped admin escalation",
        )
        .await?;
    }

    let esc_owner = json!({ "principal": "e6", "role": "owner", "allowed_enclaves": [] });
    assert_forbidden(
        &router,
        Method::POST,
        "/v1/rbac/tokens",
        Some(&esc_owner),
        Some(&global_admin.token),
        "global admin mint Owner",
    )
    .await?;
    assert_forbidden(
        &router,
        Method::DELETE,
        &format!("/v1/rbac/tokens/{}", owner.token_id),
        None,
        Some(&global_admin.token),
        "global admin revoke Owner",
    )
    .await?;

    for target_id in [
        &owner.token_id,
        &global_admin.token_id,
        &personal_op.token_id,
    ] {
        assert_forbidden(
            &router,
            Method::DELETE,
            &format!("/v1/rbac/tokens/{target_id}"),
            None,
            Some(&work_admin.token),
            "scoped admin revoke foreign",
        )
        .await?;
    }

    let delegated = mint_token(
        &router,
        "delegated-work-op@test",
        RbacRole::Operator,
        &["work"],
        Some(&work_admin.token),
    )
    .await?;
    let (status, env, _): (StatusCode, ApiEnvelope<RevokeTokenResponse>, String) = send_no_body(
        &router,
        Method::DELETE,
        &format!("/v1/rbac/tokens/{}", delegated.token_id),
        Some(&work_admin.token),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(require_ok(env, "work_admin revoke delegated")?.revoked);
    Ok(())
}

#[tokio::test]
async fn item3a_cross_enclave_script_schedule_and_multicursor_blocked() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let w_hand = create_hand(&router, "w-src", "work", None, Some(&owner.token)).await?;
    let p_hand = create_hand(&router, "p-src", "personal", None, Some(&owner.token)).await?;

    let script_payload = json!({
        "kind": "protocol_pipeline",
        "enclave": "work",
        "source_hand_id": p_hand.hand_id.to_string(),
        "pipeline": {
            "name": "probe",
            "steps": [{ "name": "s1", "method": "GET", "url": "https://work.example/api" }]
        }
    });
    for tok in [&work_op.token, &owner.token] {
        assert_forbidden(
            &router,
            Method::POST,
            "/v1/hands/script/run",
            Some(&script_payload),
            Some(tok),
            "cross-enclave script source_hand_id",
        )
        .await?;
    }

    let sched_payload = json!({
        "name": "x-enclave-watch",
        "enclave": "work",
        "url": "https://work.example/watch",
        "existing_hand_id": p_hand.hand_id.to_string(),
        "trigger": { "kind": "poll", "interval_ms": 60000 }
    });
    for tok in [&work_op.token, &owner.token] {
        assert_forbidden(
            &router,
            Method::POST,
            "/v1/schedules",
            Some(&sched_payload),
            Some(tok),
            "cross-enclave schedule existing_hand_id",
        )
        .await?;
    }

    let mc_payload = json!({
        "group_id": "spoofed-mc",
        "leader": w_hand.hand_id.to_string(),
        "followers": [{ "hand_id": p_hand.hand_id.to_string(), "enclave": "work" }]
    });
    assert_forbidden(
        &router,
        Method::POST,
        "/v1/multicursor/groups",
        Some(&mc_payload),
        Some(&work_op.token),
        "cross-enclave multicursor follower",
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn item3b_cross_enclave_dag_isolation_and_enclaves_field() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;

    let cross_dag = json!({
        "name": "mixed-dag",
        "enclave": "work",
        "nodes": [
            { "id": "n1", "kind": "browser", "enclave": "work", "url": "https://work.example" },
            { "id": "n2", "kind": "approval", "enclave": "personal", "prompt": "ok?", "depends_on": ["n1"] }
        ]
    });
    assert_forbidden(
        &router,
        Method::POST,
        "/v1/dags/runs",
        Some(&cross_dag),
        Some(&work_op.token),
        "work_op cross-enclave DAG",
    )
    .await?;

    let (status, env, raw): (StatusCode, ApiEnvelope<DagRunSummary>, String) = send_json(
        &router,
        Method::POST,
        "/v1/dags/runs",
        &cross_dag,
        Some(&owner.token),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "owner mixed DAG: {raw}");
    let dag = require_ok(env, "owner mixed DAG")?;
    assert_eq!(dag.enclaves, vec!["personal".to_owned(), "work".to_owned()]);

    assert_forbidden(
        &router,
        Method::GET,
        &format!("/v1/dags/runs/{}", dag.run_id),
        None,
        Some(&work_op.token),
        "work_op GET mixed DAG",
    )
    .await?;
    let approve = serde_json::to_value(DagApproveRequest {
        node_id: "n2".to_owned(),
        approved: true,
        reviewer: Some("work-op".to_owned()),
        note: None,
    })?;
    assert_forbidden(
        &router,
        Method::POST,
        &format!("/v1/dags/runs/{}/approve", dag.run_id),
        Some(&approve),
        Some(&work_op.token),
        "work_op approve mixed DAG",
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn item3c_cross_enclave_swarm_isolation_and_flat_enclaves_field() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;

    let cross_swarm = json!({
        "concurrency": 2,
        "default_enclave": "work",
        "tasks": [
            { "id": "t1", "url": "https://work.example", "enclave": "work" },
            { "id": "t2", "url": "https://personal.example", "enclave": "personal" }
        ]
    });
    assert_forbidden(
        &router,
        Method::POST,
        "/v1/swarms",
        Some(&cross_swarm),
        Some(&work_op.token),
        "work_op cross-enclave Swarm",
    )
    .await?;

    let personal_swarm = json!({
        "concurrency": 1,
        "default_enclave": "personal",
        "tasks": [{ "id": "pt1", "url": "https://personal.example/a" }]
    });
    let (status, env, raw): (StatusCode, ApiEnvelope<SwarmRunStatusResponse>, String) = send_json(
        &router,
        Method::POST,
        "/v1/swarms",
        &personal_swarm,
        Some(&owner.token),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "owner personal swarm: {raw}");
    let swarm = require_ok(env, "owner personal swarm")?;
    assert_eq!(swarm.enclaves, vec!["personal".to_owned()]);
    let raw_json: Value = serde_json::from_str(&raw)?;
    assert_eq!(raw_json["data"]["enclaves"], json!(["personal"]));

    for path in [
        format!("/v1/swarms/{}", swarm.status.swarm_id),
        format!("/v1/swarm/runs/{}", swarm.status.swarm_id),
    ] {
        assert_forbidden(
            &router,
            Method::GET,
            &path,
            None,
            Some(&work_op.token),
            &path,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn item4_reserved_hand_names_and_path_unsafe_names_rejected() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;

    for bad_name in [
        "api",
        "API",
        "script",
        "mcp",
        "desktop",
        "foo/bar",
        "foo\\bar",
        ".",
        "..",
        "a..b",
        "bad\x00name",
        "bad?query",
        "bad#frag",
    ] {
        let req = json!({ "name": bad_name, "enclave": "work" });
        assert_bad_request(
            &router,
            Method::POST,
            "/v1/hands",
            Some(&req),
            Some(&owner.token),
            bad_name,
        )
        .await?;
    }

    let bad_script = json!({
        "kind": "protocol_pipeline",
        "enclave": "../../evil",
        "pipeline": {
            "name": "p",
            "steps": [{ "name": "s1", "method": "GET", "url": "https://example.com" }]
        }
    });
    assert_bad_request(
        &router,
        Method::POST,
        "/v1/hands/script/run",
        Some(&bad_script),
        Some(&owner.token),
        "traversal enclave in script/run",
    )
    .await?;

    let bad_sched = json!({
        "name": "bad-enclave-sched",
        "enclave": "../evil",
        "url": "https://example.com",
        "trigger": { "kind": "poll", "interval_ms": 60000 }
    });
    assert_bad_request(
        &router,
        Method::POST,
        "/v1/schedules",
        Some(&bad_sched),
        Some(&owner.token),
        "traversal enclave in schedules",
    )
    .await?;

    let foreign_api_invoke = json!({
        "enclave": "personal",
        "method": "GET",
        "url": "https://personal.example/secret"
    });
    assert_forbidden(
        &router,
        Method::POST,
        "/v1/hands/api/invoke",
        Some(&foreign_api_invoke),
        Some(&work_op.token),
        "static /v1/hands/api/invoke enforces body enclave RBAC",
    )
    .await?;
    Ok(())
}

async fn assert_external_policy_enforced(
    router: &Router,
    human_hand_id: &str,
    bank_hand_id: &str,
    token: Option<&str>,
    hdrs: &[(&str, &str)],
    label: &str,
) -> TestResult {
    let (st, env, _): (StatusCode, ApiEnvelope<Vec<EnclaveConfig>>, String) =
        send_router_with_headers(router, Method::GET, "/v1/enclaves", None, token, hdrs).await?;
    assert_eq!(st, StatusCode::OK, "{label} GET /v1/enclaves");
    assert!(
        !require_ok(env, "enclaves")?
            .iter()
            .any(|e| e.enclave.name == "vault_human")
    );

    let (st, env, _): (StatusCode, ApiEnvelope<Vec<HandSummary>>, String) =
        send_router_with_headers(router, Method::GET, "/v1/hands", None, token, hdrs).await?;
    assert_eq!(st, StatusCode::OK, "{label} GET /v1/hands");
    assert!(
        !require_ok(env, "hands")?
            .iter()
            .any(|h| h.hand_id.as_str() == human_hand_id)
    );

    assert_forbidden_headers(
        router,
        Method::POST,
        "/v1/hands",
        Some(&json!({ "name": "blocked-h", "enclave": "vault_human" })),
        token,
        hdrs,
        label,
    )
    .await?;
    assert_forbidden_headers(
        router,
        Method::POST,
        &format!("/v1/hands/{bank_hand_id}/navigate"),
        Some(&json!({ "url": "https://shop.example/checkout/pay" })),
        token,
        hdrs,
        label,
    )
    .await?;
    assert_forbidden_headers(
        router,
        Method::POST,
        &format!("/v1/hands/{bank_hand_id}/act"),
        Some(&json!({ "actions": [{ "kind": "click", "handle": "@h2:e1" }] })),
        token,
        hdrs,
        label,
    )
    .await?;

    let (st, env, _): (StatusCode, ApiEnvelope<Value>, String) = send_router_with_headers(
        router,
        Method::POST,
        &format!("/v1/hands/{bank_hand_id}/navigate"),
        Some(serde_json::to_vec(
            &json!({ "url": "https://shop.example/catalog" }),
        )?),
        token,
        hdrs,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{label} non-paused URL");
    let _ = require_ok(env, "non-paused URL")?;

    let (st, env, _): (StatusCode, ApiEnvelope<Value>, String) = send_router_with_headers(
        router,
        Method::POST,
        &format!("/v1/hands/{bank_hand_id}/act"),
        Some(serde_json::to_vec(
            &json!({ "actions": [{ "kind": "wait_ms", "ms": 1 }] }),
        )?),
        token,
        hdrs,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{label} non-paused action");
    let _ = require_ok(env, "non-paused action")?;
    Ok(())
}

#[tokio::test]
async fn item5_human_only_and_supervised_policies_enforced_by_caller_source() -> TestResult {
    let backend = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/issue41-policy.sock",
    ));
    backend
        .register_enclave(enclave_cfg("vault_human", EnclavePolicyMode::HumanOnly))
        .await?;
    let mut supervised = enclave_cfg("bank_sup", EnclavePolicyMode::Supervised);
    supervised.policy.pause_on_urls = vec!["*checkout*".to_owned()];
    supervised.policy.pause_on_actions = vec!["click".to_owned()];
    backend.register_enclave(supervised).await?;
    let ext_token = backend
        .mint_rbac_token(MintTokenRequest {
            principal: "agent-ext@test".to_owned(),
            role: RbacRole::Owner,
            allowed_enclaves: Vec::new(),
            ttl_secs: Some(3600),
        })
        .await?;
    let router = build_router(AppState::new(
        Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>
    ));

    let human_hand = create_hand(&router, "human-secret", "vault_human", None, None).await?;
    let bank_hand = create_hand(&router, "bank-hand", "bank_sup", None, None).await?;

    assert_external_policy_enforced(
        &router,
        human_hand.hand_id.as_str(),
        bank_hand.hand_id.as_str(),
        Some(&ext_token.token),
        &[],
        "Bearer ExternalApi",
    )
    .await?;
    assert_external_policy_enforced(
        &router,
        human_hand.hand_id.as_str(),
        bank_hand.hand_id.as_str(),
        None,
        &[("x-sahasra-caller", "mcp")],
        "MCP header",
    )
    .await?;

    let (listener, addr) =
        sahasrad::uds::bind_tcp_listener(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await?;
    let shutdown = CancellationToken::new();
    let server_task = tokio::spawn(sahasrad::uds::serve_tcp_listener(
        listener,
        router.clone(),
        shutdown.clone(),
    ));

    let (st, env): (StatusCode, ApiEnvelope<Vec<EnclaveConfig>>) =
        send_http_tcp(addr, Method::GET, "/v1/enclaves", None, None).await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !require_ok(env, "TCP enclaves")?
            .iter()
            .any(|e| e.enclave.name == "vault_human")
    );

    let (st, env): (StatusCode, ApiEnvelope<Value>) = send_http_tcp(
        addr,
        Method::POST,
        "/v1/hands",
        Some(&json!({ "name": "tcp-human-try", "enclave": "vault_human" })),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        require_err(env, "TCP human_only create")?.code,
        ErrorCode::PolicyDenied
    );

    shutdown.cancel();
    let _ = timeout(IO_TIMEOUT, server_task).await;
    Ok(())
}

struct SeededEnclaveResources {
    hand: String,
    follower: String,
    schedule: String,
    swarm: String,
    dag: String,
    group: String,
}

async fn seed_enclave_resources(
    router: &Router,
    enclave: &str,
    owner_token: &str,
) -> TestResult<SeededEnclaveResources> {
    let lead = create_hand(
        router,
        &format!("{enclave}-lead"),
        enclave,
        Some(&format!("https://{enclave}.example")),
        Some(owner_token),
    )
    .await?;
    let fol = create_hand(
        router,
        &format!("{enclave}-fol"),
        enclave,
        Some(&format!("https://{enclave}.example/fol")),
        Some(owner_token),
    )
    .await?;
    let sched: ScheduleTaskSummary = require_ok(
        send_json(
            router,
            Method::POST,
            "/v1/schedules",
            &json!({
                "name": format!("{enclave}-watch"),
                "enclave": enclave,
                "url": format!("https://{enclave}.example/w"),
                "trigger": { "kind": "poll", "interval_ms": 60000 }
            }),
            Some(owner_token),
        )
        .await?
        .1,
        "seed schedule",
    )?;
    let swarm: SwarmRunStatusResponse = require_ok(
        send_json(
            router,
            Method::POST,
            "/v1/swarms",
            &json!({
                "concurrency": 1,
                "enclave": enclave,
                "tasks": [{ "id": format!("{enclave}-t1"), "url": format!("https://{enclave}.example/s") }]
            }),
            Some(owner_token),
        )
        .await?
        .1,
        "seed swarm",
    )?;
    let dag: DagRunSummary = require_ok(
        send_json(
            router,
            Method::POST,
            "/v1/dags/runs",
            &json!({
                "name": format!("{enclave}-dag"),
                "enclave": enclave,
                "nodes": [{ "id": "n1", "kind": "browser", "url": format!("https://{enclave}.example/d") }]
            }),
            Some(owner_token),
        )
        .await?
        .1,
        "seed dag",
    )?;
    let mc: MultiCursorGroupInfo = require_ok(
        send_json(
            router,
            Method::POST,
            "/v1/multicursor/groups",
            &CreateMultiCursorGroupRequest {
                group_id: Some(format!("{enclave}-mc")),
                leader: lead.hand_id.clone(),
                followers: vec![MultiCursorFollowerSpec {
                    hand_id: fol.hand_id.clone(),
                    enclave: Some(enclave.to_owned()),
                    vars: BTreeMap::new(),
                    secrets: BTreeMap::new(),
                }],
                jitter_min_ms: 0,
                jitter_max_ms: 0,
            },
            Some(owner_token),
        )
        .await?
        .1,
        "seed mc",
    )?;

    Ok(SeededEnclaveResources {
        hand: lead.hand_id.to_string(),
        follower: fol.hand_id.to_string(),
        schedule: sched.schedule_id,
        swarm: swarm.status.swarm_id,
        dag: dag.run_id,
        group: mc.group_id,
    })
}

#[tokio::test]
async fn item6_list_and_audit_endpoints_filtered_strictly_to_caller_enclaves() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let work = seed_enclave_resources(&router, "work", &owner.token).await?;
    let _personal = seed_enclave_resources(&router, "personal", &owner.token).await?;
    let work_admin = mint_token(
        &router,
        "work-admin-list@test",
        RbacRole::Admin,
        &["work"],
        Some(&owner.token),
    )
    .await?;

    let hands: Vec<HandSummary> = require_ok(
        send_no_body(&router, Method::GET, "/v1/hands", Some(&work_op.token))
            .await?
            .1,
        "list hands",
    )?;
    assert!(hands.len() >= 2 && hands.iter().all(|h| h.enclave == "work"));
    assert!(hands.iter().any(|h| h.hand_id.as_str() == work.hand));
    assert!(hands.iter().any(|h| h.hand_id.as_str() == work.follower));

    let enclaves: Vec<EnclaveConfig> = require_ok(
        send_no_body(&router, Method::GET, "/v1/enclaves", Some(&work_op.token))
            .await?
            .1,
        "list enclaves",
    )?;
    assert_eq!(enclaves.len(), 1);
    assert_eq!(enclaves[0].enclave.name, "work");

    let audits: Vec<AuditRecord> = require_ok(
        send_no_body(&router, Method::GET, "/v1/audit", Some(&work_op.token))
            .await?
            .1,
        "list audit",
    )?;
    assert!(!audits.is_empty() && audits.iter().all(|a| a.enclave == "work"));

    let export: AuditExportResponse = require_ok(
        send_no_body(
            &router,
            Method::GET,
            "/v1/audit/export?format=jsonl",
            Some(&work_admin.token),
        )
        .await?
        .1,
        "export audit",
    )?;
    assert!(export.chain_valid && export.count > 0);
    assert!(!export.content.contains("\"enclave\":\"personal\""));

    let schedules: Vec<ScheduleTaskSummary> = require_ok(
        send_no_body(&router, Method::GET, "/v1/schedules", Some(&work_op.token))
            .await?
            .1,
        "list schedules",
    )?;
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].schedule_id, work.schedule);

    let swarms: Vec<SwarmRunStatusResponse> = require_ok(
        send_no_body(&router, Method::GET, "/v1/swarms", Some(&work_op.token))
            .await?
            .1,
        "list swarms",
    )?;
    assert_eq!(swarms.len(), 1);
    assert_eq!(swarms[0].status.swarm_id, work.swarm);

    let dags: Vec<DagRunSummary> = require_ok(
        send_no_body(&router, Method::GET, "/v1/dags/runs", Some(&work_op.token))
            .await?
            .1,
        "list dags",
    )?;
    assert_eq!(dags.len(), 1);
    assert_eq!(dags[0].run_id, work.dag);

    let groups: Vec<MultiCursorGroupInfo> = require_ok(
        send_no_body(
            &router,
            Method::GET,
            "/v1/multicursor/groups",
            Some(&work_op.token),
        )
        .await?
        .1,
        "list multicursor groups",
    )?;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].group_id, work.group);
    Ok(())
}

#[tokio::test]
async fn item7_rbac_status_matches_enforcement_mode() -> TestResult {
    let non_strict = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/issue41-status-nonstrict.sock",
    ));
    let router = build_router(AppState::new(
        Arc::clone(&non_strict) as Arc<dyn ControlPlaneBackend>
    ));

    let st0: RbacStatusResponse = require_ok(
        send_no_body(&router, Method::GET, "/v1/rbac/status", None)
            .await?
            .1,
        "status before mint",
    )?;
    assert!(!st0.enabled && st0.mode == "local_uid");

    let _tok = mint_token(&router, "opt@test", RbacRole::Operator, &[], None).await?;
    let st1: RbacStatusResponse = require_ok(
        send_no_body(&router, Method::GET, "/v1/rbac/status", None)
            .await?
            .1,
        "status after mint",
    )?;
    assert!(!st1.enabled && st1.mode == "optional_bearer" && st1.token_count == 1);

    let (_strict_backend, strict_router, owner, _work_op) = setup_strict_work_personal().await?;
    let st2: RbacStatusResponse = require_ok(
        send_no_body(
            &strict_router,
            Method::GET,
            "/v1/rbac/status",
            Some(&owner.token),
        )
        .await?
        .1,
        "status strict",
    )?;
    assert!(st2.enabled && st2.mode == "bearer_rbac");

    let (anon_status, _, _): (StatusCode, ApiEnvelope<Value>, String) =
        send_no_body(&strict_router, Method::GET, "/v1/hands", None).await?;
    assert!(anon_status == StatusCode::UNAUTHORIZED || anon_status == StatusCode::FORBIDDEN);
    Ok(())
}

fn replace_equal_len_bytes_in_file(
    path: &std::path::Path,
    needle: &[u8],
    replacement: &[u8],
) -> TestResult<usize> {
    assert_eq!(needle.len(), replacement.len());
    let mut raw = std::fs::read(path)?;
    let mut replaced = 0usize;
    let mut idx = 0usize;
    while idx + needle.len() <= raw.len() {
        if &raw[idx..idx + needle.len()] == needle {
            raw[idx..idx + needle.len()].copy_from_slice(replacement);
            replaced += 1;
            idx += needle.len();
        } else {
            idx += 1;
        }
    }
    std::fs::write(path, raw)?;
    Ok(replaced)
}

#[tokio::test]
async fn item8_audit_actor_attribution_and_persisted_sqlite_tamper_detection() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("vault.db");

    let owner_token = {
        let backend = Arc::new(
            LocalDaemonBackend::open_with_vault(
                strict_rbac_config(),
                "/tmp/issue41-audit-1.sock",
                &db_path,
            )
            .await?,
        );
        let owner = backend
            .mint_rbac_token(MintTokenRequest {
                principal: "audit-owner@acme.test".to_owned(),
                role: RbacRole::Owner,
                allowed_enclaves: Vec::new(),
                ttl_secs: Some(3600),
            })
            .await?;
        let router = build_router(AppState::new(
            Arc::clone(&backend) as Arc<dyn ControlPlaneBackend>
        ));
        let alice = mint_token(
            &router,
            "alice-ops@acme.test",
            RbacRole::Operator,
            &["default"],
            Some(&owner.token),
        )
        .await?;
        let _h = create_hand(&router, "audit-h1", "default", None, Some(&alice.token)).await?;

        let audits: Vec<AuditRecord> = require_ok(
            send_no_body(&router, Method::GET, "/v1/audit", Some(&owner.token))
                .await?
                .1,
            "GET /v1/audit",
        )?;
        let create_rec = audits
            .iter()
            .find(|r| r.action == "hand.create")
            .ok_or_else(|| fail("missing hand.create audit record"))?;
        assert_eq!(create_rec.actor, "alice-ops@acme.test");

        let export: AuditExportResponse = require_ok(
            send_no_body(
                &router,
                Method::GET,
                "/v1/audit/export?format=jsonl",
                Some(&owner.token),
            )
            .await?
            .1,
            "export before tamper",
        )?;
        assert!(export.chain_valid && export.count >= 2);
        let _ = backend.shutdown().await;
        if let Some(vault) = backend.vault() {
            vault.store().close().await;
        }
        owner.token
    };

    let replaced = replace_equal_len_bytes_in_file(&db_path, b"hand.create", b"hand.forged")?;
    assert!(
        replaced >= 1,
        "expected persisted `hand.create` record in SQLite file"
    );

    let reopened = Arc::new(
        LocalDaemonBackend::open_with_vault(
            strict_rbac_config(),
            "/tmp/issue41-audit-2.sock",
            &db_path,
        )
        .await?,
    );
    let router2 = build_router(AppState::new(
        Arc::clone(&reopened) as Arc<dyn ControlPlaneBackend>
    ));
    let audits2: Vec<AuditRecord> = require_ok(
        send_no_body(&router2, Method::GET, "/v1/audit", Some(&owner_token))
            .await?
            .1,
        "GET /v1/audit after tamper",
    )?;
    assert!(audits2.iter().any(|r| r.action == "hand.forged"));

    let export2: AuditExportResponse = require_ok(
        send_no_body(
            &router2,
            Method::GET,
            "/v1/audit/export?format=jsonl",
            Some(&owner_token),
        )
        .await?
        .1,
        "export after tamper",
    )?;
    assert!(!export2.chain_valid);
    let _ = reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn item9_name_based_lifecycle_canonicalizes_hand_id() -> TestResult {
    let (_backend, router, _owner, work_op) = setup_strict_work_personal().await?;
    let alpha = create_hand(&router, "alpha", "work", None, Some(&work_op.token)).await?;
    let canonical = alpha.hand_id.clone();

    let tk: TakeoverResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            "/v1/hands/alpha/takeover",
            &json!({ "reason": "check" }),
            Some(&work_op.token),
        )
        .await?
        .1,
        "takeover by name",
    )?;
    assert_eq!(tk.hand_id, canonical);

    let rs1: ResumeResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            "/v1/hands/alpha/resume",
            &ResumeRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "resume from takeover by name",
    )?;
    assert_eq!(rs1.hand_id, canonical);

    let hib: HibernateResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            "/v1/hands/alpha/hibernate",
            &HibernateRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "hibernate by name",
    )?;
    assert_eq!(hib.hand_id, canonical);

    let rs2: ResumeResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            "/v1/hands/alpha/resume",
            &ResumeRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "resume from hibernation by name",
    )?;
    assert_eq!(rs2.hand_id, canonical);
    assert!(rs2.restored_from_checkpoint);

    let closed: HandSummary = require_ok(
        send_no_body(
            &router,
            Method::DELETE,
            "/v1/hands/alpha",
            Some(&work_op.token),
        )
        .await?
        .1,
        "delete by name",
    )?;
    assert_eq!(closed.hand_id, canonical);
    assert_eq!(closed.state, HandState::Closed);
    Ok(())
}

#[tokio::test]
async fn item10_viewer_blocked_from_clearing_console_and_network_logs() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let viewer = mint_token(
        &router,
        "work-viewer@test",
        RbacRole::Viewer,
        &["work"],
        Some(&owner.token),
    )
    .await?;
    let hand = create_hand(&router, "logs-hand", "work", None, Some(&work_op.token)).await?;
    let canonical = hand.hand_id;

    let (st, _, _): (StatusCode, ApiEnvelope<Value>, String) = send_no_body(
        &router,
        Method::GET,
        &format!("/v1/hands/{canonical}/console"),
        Some(&viewer.token),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    for bad_uri in [
        format!("/v1/hands/{canonical}/console?clear=true"),
        format!("/v1/hands/{canonical}/console?clear=1"),
        format!("/v1/hands/{canonical}/console?clear=false&clear=true"),
        format!("/v1/hands/{canonical}/network?clear=true"),
    ] {
        assert_forbidden(
            &router,
            Method::GET,
            &bad_uri,
            None,
            Some(&viewer.token),
            &bad_uri,
        )
        .await?;
    }

    let (st, _, _): (StatusCode, ApiEnvelope<Value>, String) = send_no_body(
        &router,
        Method::GET,
        &format!("/v1/hands/{canonical}/console?clear=true"),
        Some(&work_op.token),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn item11_dup_name_hides_foreign_id_and_item12_wait_cap() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let hand = create_hand(&router, "cap-hand", "work", None, Some(&work_op.token)).await?;
    let canonical = hand.hand_id;

    let foreign = create_hand(&router, "shared-dup", "personal", None, Some(&owner.token)).await?;
    let dup_err = assert_bad_request(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&json!({ "name": "shared-dup", "enclave": "work" })),
        Some(&work_op.token),
        "duplicate hand name across enclaves",
    )
    .await?;
    assert!(!dup_err.message.contains(foreign.hand_id.as_str()));

    assert_bad_request(
        &router,
        Method::POST,
        &format!("/v1/hands/{canonical}/act"),
        Some(&serde_json::to_value(ActRequest {
            actions: vec![ActKind::WaitMs { ms: 30_001 }],
        })?),
        Some(&work_op.token),
        "WaitMs > 30_000 rejected",
    )
    .await?;

    let t0 = Instant::now();
    let (st, env, _): (StatusCode, ApiEnvelope<Value>, String) = send_json(
        &router,
        Method::POST,
        &format!("/v1/hands/{canonical}/act"),
        &ActRequest {
            actions: vec![ActKind::WaitMs { ms: 2_100 }],
        },
        Some(&work_op.token),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let _ = require_ok(env, "WaitMs 2100")?;
    assert!(t0.elapsed() >= Duration::from_millis(2_050));
    Ok(())
}

#[tokio::test]
async fn item15_webp_screenshot_and_item17_recorder_captures_act_navigate() -> TestResult {
    let (_backend, router, _owner, work_op) = setup_strict_work_personal().await?;
    let hand = create_hand(&router, "rec-hand", "work", None, Some(&work_op.token)).await?;
    let canonical = hand.hand_id;

    let shot: ScreenshotResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{canonical}/screenshot"),
            &ScreenshotRequest {
                format: "webp".to_owned(),
                ..ScreenshotRequest::default()
            },
            Some(&work_op.token),
        )
        .await?
        .1,
        "webp screenshot",
    )?;
    assert_eq!(shot.format, "webp");
    assert_eq!(shot.mime_type, "image/webp");
    let raw_webp = base64::engine::general_purpose::STANDARD.decode(&shot.data_b64)?;
    assert!(raw_webp.len() >= 12 && &raw_webp[0..4] == b"RIFF" && &raw_webp[8..12] == b"WEBP");

    let _: Value = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{canonical}/record/start"),
            &StartScriptRecordingRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "record/start",
    )?;
    let _: Value = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{canonical}/act"),
            &ActRequest {
                actions: vec![ActKind::Navigate {
                    url: "https://api.example.test/v2/items".to_owned(),
                }],
            },
            Some(&work_op.token),
        )
        .await?
        .1,
        "act Navigate",
    )?;
    let stopped: StopScriptRecordingResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{canonical}/record/stop"),
            &StopScriptRecordingRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "record/stop",
    )?;
    assert!(stopped.captured_count >= 1);
    assert!(
        stopped
            .pipeline
            .steps
            .iter()
            .any(|step| step.url.contains("https://api.example.test/v2/items"))
    );
    Ok(())
}

#[tokio::test]
async fn item14_scheduler_atomic_save_concurrent_create_and_cancel_race_free() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let state_path = tmp.path().join("schedules_state.json");
    let backend: Arc<dyn ControlPlaneBackend> = Arc::new(LocalDaemonBackend::new(
        GlobalConfig::default(),
        "/tmp/issue41-sched-race.sock",
    ));
    let manager = Arc::new(ScheduleManager::with_state_path(
        backend,
        state_path.clone(),
    ));

    let mut handles = Vec::new();
    for idx in 0..20_u32 {
        let mgr = Arc::clone(&manager);
        handles.push(tokio::spawn(async move {
            let summary = mgr
                .create_schedule(CreateScheduleRequest {
                    name: format!("race-sched-{idx}"),
                    enclave: Some("default".to_owned()),
                    url: format!("https://example.com/item/{idx}"),
                    existing_hand_id: None,
                    trigger: WatchTrigger::Poll {
                        interval_ms: 60_000,
                        max_attempts: None,
                        watch_mode: EngineMode::Eco,
                        condition: sahasrad::WatchCondition::default(),
                    },
                    pre_payment_actions: Vec::new(),
                    handoff_mode: sahasrad::HumanHandoffMode::default(),
                    notify_desktop: false,
                    captcha_guard_keywords: Vec::new(),
                    execution_profile: sahasrad::ExecutionProfile::default(),
                    calibrate_server_clock: false,
                    protocol_probe: None,
                    protocol_action: None,
                    script_name: None,
                    script_pipeline: None,
                    script_vars: BTreeMap::new(),
                })
                .await?;
            let _ = mgr.cancel_schedule(&summary.schedule_id).await?;
            Ok::<(), sahasra_core::SahasraError>(())
        }));
    }

    for h in handles {
        h.await??;
    }

    let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&state_path)?)?;
    assert!(parsed.is_object() || parsed.is_array());
    let leftover_tmps: Vec<String> = std::fs::read_dir(tmp.path())?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(leftover_tmps.is_empty(), "leftover tmps: {leftover_tmps:?}");
    Ok(())
}

#[tokio::test]
async fn item16a_query_filters_include_hibernated_and_audit_fields() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let alice = mint_token(
        &router,
        "alice-filter@test",
        RbacRole::Operator,
        &["work"],
        Some(&owner.token),
    )
    .await?;

    let w_run = create_hand(&router, "w-run", "work", None, Some(&alice.token)).await?;
    let w_hib = create_hand(&router, "w-hib", "work", None, Some(&work_op.token)).await?;
    let _: HibernateResponse = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{}/hibernate", w_hib.hand_id),
            &HibernateRequest::default(),
            Some(&work_op.token),
        )
        .await?
        .1,
        "hibernate w_hib",
    )?;

    let all_work: Vec<HandSummary> = require_ok(
        send_no_body(&router, Method::GET, "/v1/hands", Some(&work_op.token))
            .await?
            .1,
        "list all work hands",
    )?;
    assert_eq!(all_work.len(), 2);

    let active_only: Vec<HandSummary> = require_ok(
        send_no_body(
            &router,
            Method::GET,
            "/v1/hands?include_hibernated=false",
            Some(&work_op.token),
        )
        .await?
        .1,
        "list active work hands",
    )?;
    assert_eq!(active_only.len(), 1);
    assert_eq!(active_only[0].hand_id, w_run.hand_id);

    let cutoff = Utc::now();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _: Value = require_ok(
        send_json(
            &router,
            Method::POST,
            &format!("/v1/hands/{}/navigate", w_run.hand_id),
            &NavigateRequest {
                url: Some("https://work.example/after-cutoff".to_owned()),
                action: sahasrad::NavigateAction::Goto,
            },
            Some(&alice.token),
        )
        .await?
        .1,
        "navigate after cutoff",
    )?;

    let since_param = cutoff.to_rfc3339().replace('+', "%2B");
    let filtered: Vec<AuditRecord> = require_ok(
        send_no_body(
            &router,
            Method::GET,
            &format!(
                "/v1/audit?actor=alice-filter@test&action=hand.navigate&outcome=ok&since={since_param}"
            ),
            Some(&owner.token),
        )
        .await?
        .1,
        "filtered audit query",
    )?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].actor, "alice-filter@test");
    assert_eq!(filtered[0].action, "hand.navigate");
    assert!(filtered[0].timestamp >= cutoff);

    assert_bad_request(
        &router,
        Method::GET,
        "/v1/audit?since=not-a-timestamp",
        None,
        Some(&owner.token),
        "invalid audit since timestamp",
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn item16b_websocket_subscribe_filtering_and_enclave_isolation() -> TestResult {
    let (_backend, router, owner, work_op) = setup_strict_work_personal().await?;
    let w_hand = create_hand(&router, "w-ws", "work", None, Some(&work_op.token)).await?;
    let p_hand = create_hand(&router, "p-ws", "personal", None, Some(&owner.token)).await?;

    let (listener, addr) =
        sahasrad::uds::bind_tcp_listener(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await?;
    let shutdown = CancellationToken::new();
    let server_task = tokio::spawn(sahasrad::uds::serve_tcp_listener(
        listener,
        router.clone(),
        shutdown.clone(),
    ));

    let mut ws_filtered =
        RawWsClient::connect(addr, &format!("/v1/events?token={}", owner.token)).await?;
    let mut ws_scoped =
        RawWsClient::connect(addr, &format!("/v1/events?token={}", work_op.token)).await?;

    let sub = json!({
        "type": "subscribe",
        "hand_ids": [w_hand.hand_id.to_string()],
        "topics": ["hand"]
    });
    ws_filtered.send_text(&sub.to_string()).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let _: (StatusCode, ApiEnvelope<Value>) = send_http_tcp(
        addr,
        Method::POST,
        &format!("/v1/hands/{}/takeover", p_hand.hand_id),
        Some(&json!({ "reason": "personal-check" })),
        Some(&owner.token),
    )
    .await?;
    let _: (StatusCode, ApiEnvelope<Value>) = send_http_tcp(
        addr,
        Method::POST,
        &format!("/v1/hands/{}/takeover", w_hand.hand_id),
        Some(&json!({ "reason": "work-check" })),
        Some(&work_op.token),
    )
    .await?;

    let filtered_evt: DaemonEvent =
        serde_json::from_str(&ws_filtered.next_text_frame(Duration::from_secs(3)).await?)?;
    match filtered_evt {
        DaemonEvent::HandStateChanged { hand_id, .. } => assert_eq!(hand_id, w_hand.hand_id),
        other => return Err(fail(format!("unexpected filtered event: {other:?}"))),
    }
    assert!(
        ws_filtered
            .next_text_frame(Duration::from_millis(250))
            .await
            .is_err()
    );

    let mut saw_work = false;
    while let Ok(frame) = ws_scoped.next_text_frame(Duration::from_millis(300)).await {
        match serde_json::from_str::<DaemonEvent>(&frame)? {
            DaemonEvent::AuditLogged { record } => {
                assert_eq!(record.enclave, "work");
                saw_work = true;
            }
            DaemonEvent::HandStateChanged { hand_id, .. } => {
                assert_ne!(hand_id, p_hand.hand_id);
                if hand_id == w_hand.hand_id {
                    saw_work = true;
                }
            }
            _ => {}
        }
    }
    assert!(saw_work);

    ws_filtered.close().await;
    ws_scoped.close().await;
    shutdown.cancel();
    let _ = timeout(IO_TIMEOUT, server_task).await;
    Ok(())
}
