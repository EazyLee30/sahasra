//! End-to-end SSRF / enclave network policy regression tests for the built-in
//! pure-Rust Eco engine (`NativeHttpEcoDriver`) wired into [`LiveChromiumBackend`].
//!
//! Verifies that enclave `allow_domains` and `deny_domains` policies block:
//! 1. Direct navigation to a denied host (`HTTP 403 NETWORK_BLOCKED`)
//! 2. HTTP `301`/`302` redirects from an allowed host (`127.0.0.1`) to a denied host (`localhost`)
//!    or non-allowlisted external host (`evil.example.com`)
//! 3. Clicking an `<a href="http://localhost:<port>/secret">` link on an allowed page
//! 4. Submitting a `<form action="http://localhost:<port>/secret-post" method="POST">` on an allowed page
//! 5. All of the above again after Hibernate -> Resume (`spawn_runtime_with_storage` wiring)

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ApiEnvelope, BrowserEngine, CreateHandRequest, EnclaveConfig,
    EngineMode, ErrorCode, GlobalConfig, HandSummary, InteractionMode, RoutingMode,
    SnapshotRequest, SnapshotResponse,
};
use sahasrad::{
    AppState, HibernateRequest, HibernateResponse, LiveChromiumBackend, NavigateAction,
    NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse, build_router,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fail(msg: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(msg.into()).into()
}

struct SsrfFixtureServer {
    addr: SocketAddr,
    secret_hits: Arc<AtomicUsize>,
    secret_post_hits: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

impl SsrfFixtureServer {
    async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let secret_hits = Arc::new(AtomicUsize::new(0));
        let secret_post_hits = Arc::new(AtomicUsize::new(0));
        let secret_hits_srv = Arc::clone(&secret_hits);
        let secret_post_hits_srv = Arc::clone(&secret_post_hits);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let secret_hits = Arc::clone(&secret_hits_srv);
                let secret_post_hits = Arc::clone(&secret_post_hits_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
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

                    let response = match (method, path) {
                        ("GET", "/page") => {
                            let body = format!(
                                "<!doctype html><html><head><title>Allowed Page</title></head><body>\
                                 <h1>Allowed Origin</h1>\
                                 <a href=\"http://localhost:{port}/secret\">Exfil Link</a>\
                                 <form action=\"http://localhost:{port}/secret-post\" method=\"POST\">\
                                   <label for=\"tok\">Token</label>\
                                   <input id=\"tok\" name=\"tok\" value=\"top-secret\" />\
                                   <button type=\"submit\">Exfil Submit</button>\
                                 </form>\
                                 </body></html>"
                            );
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        ("GET", "/redirect-localhost") => {
                            format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            )
                        }
                        ("GET", "/redirect-external") => {
                            "HTTP/1.1 301 Moved Permanently\r\nLocation: http://evil.example.com/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_owned()
                        }
                        ("GET", "/secret") => {
                            secret_hits.fetch_add(1, Ordering::SeqCst);
                            let body = "<html><head><title>SECRET</title></head><body>TOP_SECRET_DATA</body></html>";
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        ("POST", "/secret-post") => {
                            secret_post_hits.fetch_add(1, Ordering::SeqCst);
                            let body = "<html><head><title>EXFIL</title></head><body>RECEIVED</body></html>";
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                    };
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        Ok(Self {
            addr,
            secret_hits,
            secret_post_hits,
            handle,
        })
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for SsrfFixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Req>,
) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(value) = payload {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(value)?)
    } else {
        Body::empty()
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let envelope: ApiEnvelope<Resp> = serde_json::from_slice(&bytes)?;
    Ok((status, envelope))
}

fn unwrap_ok<T>(env: ApiEnvelope<T>, ctx: &str) -> TestResult<T> {
    if !env.ok {
        return Err(fail(format!(
            "{ctx}: expected ok=true, got {:?}",
            env.error
        )));
    }
    env.data
        .ok_or_else(|| fail(format!("{ctx}: missing data payload")))
}

fn assert_network_blocked<T>(status: StatusCode, env: &ApiEnvelope<T>, ctx: &str) -> TestResult {
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "{ctx}: expected HTTP 403, got {status} (error={:?})",
        env.error
    );
    assert!(!env.ok, "{ctx}: expected ok=false");
    let err = env
        .error
        .as_ref()
        .ok_or_else(|| fail(format!("{ctx}: expected error payload")))?;
    assert_eq!(
        err.code,
        ErrorCode::NetworkBlocked,
        "{ctx}: expected NETWORK_BLOCKED, got {err:?}",
    );
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn assert_all_ssrf_vectors_blocked(
    router: &Router,
    hand_id: &str,
    port: u16,
    phase: &str,
) -> TestResult {
    // 1. Direct navigate to denied `localhost` is blocked with HTTP 403 NETWORK_BLOCKED.
    let (status, env): (StatusCode, ApiEnvelope<NavigateResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/navigate"),
        Some(&NavigateRequest {
            url: Some(format!("http://localhost:{port}/secret")),
            action: NavigateAction::Goto,
        }),
    )
    .await?;
    assert_network_blocked(status, &env, &format!("{phase}: direct localhost navigate"))?;

    // 2. 302 redirect from allowed `127.0.0.1` -> denied `localhost` is blocked.
    let (status, env): (StatusCode, ApiEnvelope<NavigateResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/navigate"),
        Some(&NavigateRequest {
            url: Some(format!("http://127.0.0.1:{port}/redirect-localhost")),
            action: NavigateAction::Goto,
        }),
    )
    .await?;
    assert_network_blocked(
        status,
        &env,
        &format!("{phase}: 302 redirect to denied localhost"),
    )?;

    // 3. 301 redirect from allowed `127.0.0.1` -> non-allowlisted external host is blocked.
    let (status, env): (StatusCode, ApiEnvelope<NavigateResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/navigate"),
        Some(&NavigateRequest {
            url: Some(format!("http://127.0.0.1:{port}/redirect-external")),
            action: NavigateAction::Goto,
        }),
    )
    .await?;
    assert_network_blocked(
        status,
        &env,
        &format!("{phase}: 301 redirect to non-allowlisted host"),
    )?;

    // 4. Navigate to allowed page on `127.0.0.1`, snapshot handles, then verify link click
    //    and POST form submission to denied `localhost` are both blocked with HTTP 403.
    let (status, env): (StatusCode, ApiEnvelope<NavigateResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/navigate"),
        Some(&NavigateRequest {
            url: Some(format!("http://127.0.0.1:{port}/page")),
            action: NavigateAction::Goto,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{phase}: allowed page navigate");
    let _ = unwrap_ok(env, &format!("{phase}: allowed page navigate"))?;

    let (status, snap_env): (StatusCode, ApiEnvelope<SnapshotResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/snapshot"),
        Some(&SnapshotRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let snap = unwrap_ok(snap_env, &format!("{phase}: snapshot allowed page"))?;

    let link_handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "link" && n.name == "Exfil Link")
        .map(|n| n.handle.clone())
        .ok_or_else(|| {
            fail(format!(
                "{phase}: missing Exfil Link handle:\n{}",
                snap.text
            ))
        })?;
    let submit_handle = snap
        .nodes
        .iter()
        .find(|n| n.role == "button" && n.name == "Exfil Submit")
        .map(|n| n.handle.clone())
        .ok_or_else(|| {
            fail(format!(
                "{phase}: missing Exfil Submit handle:\n{}",
                snap.text
            ))
        })?;

    let (status, env): (StatusCode, ApiEnvelope<ActResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/act"),
        Some(&ActRequest {
            actions: vec![ActKind::Click {
                handle: link_handle,
            }],
        }),
    )
    .await?;
    assert_network_blocked(
        status,
        &env,
        &format!("{phase}: link click to denied localhost"),
    )?;

    let (status, env): (StatusCode, ApiEnvelope<ActResponse>) = send_json(
        router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/act"),
        Some(&ActRequest {
            actions: vec![ActKind::Click {
                handle: submit_handle,
            }],
        }),
    )
    .await?;
    assert_network_blocked(
        status,
        &env,
        &format!("{phase}: POST form submit to denied localhost"),
    )?;

    Ok(())
}

#[tokio::test]
async fn eco_enclave_policy_blocks_redirects_links_and_forms_before_and_after_resume() -> TestResult
{
    let server = SsrfFixtureServer::start().await?;
    let port = server.port();
    let tmp = tempfile::tempdir()?;

    let backend = LiveChromiumBackend::in_memory_with_vault(
        GlobalConfig::default(),
        tmp.path().join("eco-ssrf.sock").display().to_string(),
    )
    .await?
    .with_enclaves_dir(tmp.path().join("enclaves"))
    .with_disable_external_eco(true);

    let mut enclave = EnclaveConfig::default_for("net-locked");
    enclave.network.allow_domains = vec!["127.0.0.1".to_owned()];
    enclave.network.deny_domains = vec!["localhost".to_owned()];
    backend.register_enclave(enclave).await?;

    let router = build_router(AppState::new(Arc::new(backend)));

    // Create an Eco hand pointing at the allowed host (`127.0.0.1`).
    let (status, env): (StatusCode, ApiEnvelope<HandSummary>) = send_json(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&CreateHandRequest {
            name: "eco-ssrf".to_owned(),
            enclave: "net-locked".to_owned(),
            engine_mode: EngineMode::Eco,
            url: Some(format!("http://127.0.0.1:{port}/page")),
            engine: None,
            interaction_mode: InteractionMode::default(),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let summary = unwrap_ok(env, "create eco hand")?;
    assert_eq!(summary.engine, BrowserEngine::NativeHttpEco);
    assert_eq!(summary.pid, None);
    let hand_id = summary.hand_id.as_str().to_owned();

    // Creating a hand with an initial URL that redirects to a denied host must also fail closed.
    let (status, env): (StatusCode, ApiEnvelope<HandSummary>) = send_json(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&CreateHandRequest {
            name: "eco-ssrf-init-redir".to_owned(),
            enclave: "net-locked".to_owned(),
            engine_mode: EngineMode::Eco,
            url: Some(format!("http://127.0.0.1:{port}/redirect-localhost")),
            engine: None,
            interaction_mode: InteractionMode::default(),
        }),
    )
    .await?;
    assert_network_blocked(status, &env, "initial hand spawn 302 redirect to localhost")?;

    // Phase 1: Verify all SSRF vectors blocked on initial launch (`launch_initial_native_eco`).
    assert_all_ssrf_vectors_blocked(&router, &hand_id, port, "initial").await?;

    // Hibernate and resume the Eco hand to exercise `spawn_runtime_with_storage` wiring too.
    let (status, env): (StatusCode, ApiEnvelope<HibernateResponse>) = send_json(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/hibernate"),
        Some(&HibernateRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let _ = unwrap_ok(env, "hibernate eco hand")?;

    let (status, env): (StatusCode, ApiEnvelope<ResumeResponse>) = send_json(
        &router,
        Method::POST,
        &format!("/v1/hands/{hand_id}/resume"),
        Some(&ResumeRequest::default()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let resumed = unwrap_ok(env, "resume eco hand")?;
    assert_eq!(resumed.engine, Some(BrowserEngine::NativeHttpEco));

    // Phase 2: Verify all SSRF vectors remain blocked after resume.
    assert_all_ssrf_vectors_blocked(&router, &hand_id, port, "post-resume").await?;

    // Zero requests may ever have reached the denied `/secret` or `/secret-post` endpoints.
    assert_eq!(
        server.secret_hits.load(Ordering::SeqCst),
        0,
        "denied GET /secret endpoint was reached!"
    );
    assert_eq!(
        server.secret_post_hits.load(Ordering::SeqCst),
        0,
        "denied POST /secret-post endpoint was reached!"
    );

    Ok(())
}

#[tokio::test]
async fn native_http_eco_rejects_enclave_managed_proxies() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let backend = LiveChromiumBackend::in_memory_with_vault(
        GlobalConfig::default(),
        tmp.path().join("managed-proxy.sock").display().to_string(),
    )
    .await?
    .with_enclaves_dir(tmp.path().join("enclaves"));
    let mut proxy_enclave = EnclaveConfig::default_for("managed-proxy");
    proxy_enclave.network.routing_mode = RoutingMode::Proxy;
    proxy_enclave.network.upstream_proxy_ref = Some("vault://proxies/test".to_owned());
    backend.register_enclave(proxy_enclave).await?;

    let router = build_router(AppState::new(Arc::new(backend)));

    let (status, env): (StatusCode, ApiEnvelope<HandSummary>) = send_json(
        &router,
        Method::POST,
        "/v1/hands",
        Some(&CreateHandRequest {
            name: "unsupported-managed-proxy".to_owned(),
            enclave: "managed-proxy".to_owned(),
            url: None,
            engine_mode: EngineMode::Eco,
            engine: Some(BrowserEngine::NativeHttpEco),
            interaction_mode: InteractionMode::Headless,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error = env
        .error
        .ok_or_else(|| fail("expected managed proxy to be rejected"))?;
    assert_eq!(error.code, ErrorCode::InvalidConfig);
    assert!(
        error
            .message
            .contains("does not support the managed upstream proxy")
    );
    Ok(())
}
