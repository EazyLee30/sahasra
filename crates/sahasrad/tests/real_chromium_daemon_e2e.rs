//! End-to-end integration test driving a real `sahasrad --driver chromium` binary
//! over a Unix Domain Socket (`0600`) against a real local Chrome/Chromium process.
//!
//! - When no Chrome/Chromium binary is found and `SAHASRA_E2E_CHROME_REQUIRED != "1"`,
//!   the test prints `SKIP real_chromium_daemon_e2e: ...` and returns cleanly so CI
//!   runners without Chrome stay green.
//! - When `SAHASRA_E2E_CHROME_REQUIRED=1`, a missing Chrome binary fails the test.

#[cfg(unix)]
mod unix_e2e {
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{Method, Request, StatusCode, header};
    use axum::response::{Html, IntoResponse as _, Redirect};
    use axum::routing::get;
    use http_body_util::{BodyExt as _, Full};
    use hyper_util::rt::TokioIo;
    use sahasra_core::{
        ActKind, ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, AuditRecord,
        CreateHandRequest, EngineMode, ErrorCode, HandState, HandSummary, HealthResponse,
        InteractionMode, SnapshotMode, SnapshotRequest, SnapshotResponse, TakeoverRequest,
    };
    use sahasra_runtime::discover_chromium;
    use sahasrad::{
        HibernateRequest, HibernateResponse, NavigateAction, NavigateRequest, NavigateResponse,
        ResumeRequest, ResumeResponse, TakeoverResponse,
    };
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::json;
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};
    use tokio_util::sync::CancellationToken;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
    const IO_TIMEOUT: Duration = Duration::from_secs(30);
    const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
    const PROCESS_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

    const FIXTURE_TITLE: &str = "Sahasra Live Daemon E2E Fixture";
    const FIXTURE_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Live Daemon E2E Fixture</title>
</head>
<body>
  <main>
    <h1>Sahasra Live Daemon Control Surface</h1>
    <label for="agent-input">Agent Note</label>
    <input id="agent-input" type="text" aria-label="Agent Note" value="" />
    <button id="apply-btn" type="button" aria-label="Apply Note">Apply Note</button>
    <a id="secondary-link" href="/next">Secondary Route</a>
    <div id="status-banner" role="status" aria-live="polite">Idle</div>
  </main>
  <script>
    (() => {
      const input = document.getElementById('agent-input');
      const btn = document.getElementById('apply-btn');
      const status = document.getElementById('status-banner');
      btn.addEventListener('click', () => {
        const val = input.value || 'empty';
        status.textContent = 'Submitted: ' + val;
        document.title = 'Submitted: ' + val;
      });
    })();
  </script>
</body>
</html>"#;

    const NEXT_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Secondary Fixture</title>
</head>
<body>
  <h1>Secondary Fixture Page</h1>
  <a href="/">Back Home</a>
</body>
</html>"#;

    fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
        std::io::Error::other(message.into()).into()
    }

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

    fn send_signal(pid: u32, signal: &str) {
        let _ = Command::new("kill")
            .args([signal, &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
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

    struct DaemonProcessGuard {
        child: Option<Child>,
        tracked_chrome_pid: Option<u32>,
    }

    impl DaemonProcessGuard {
        const fn new(child: Child) -> Self {
            Self {
                child: Some(child),
                tracked_chrome_pid: None,
            }
        }

        fn daemon_pid(&self) -> Option<u32> {
            self.child.as_ref().map(Child::id)
        }

        const fn track_chrome_pid(&mut self, pid: u32) {
            self.tracked_chrome_pid = Some(pid);
        }

        const fn clear_chrome_pid(&mut self) {
            self.tracked_chrome_pid = None;
        }

        fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
            match self.child.as_mut() {
                Some(child) => child.try_wait(),
                None => Ok(None),
            }
        }

        async fn shutdown_gracefully(&mut self) -> TestResult<std::process::ExitStatus> {
            let Some(mut child) = self.child.take() else {
                return Err(fail("daemon process already shut down"));
            };
            let pid = child.id();
            send_signal(pid, "-TERM");

            let deadline = Instant::now() + PROCESS_EXIT_TIMEOUT;
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(fail(format!(
                        "sahasrad (pid={pid}) did not exit within {}ms after SIGTERM",
                        PROCESS_EXIT_TIMEOUT.as_millis()
                    )));
                }
                sleep(Duration::from_millis(25)).await;
            }
        }
    }

    impl Drop for DaemonProcessGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let pid = child.id();
                send_signal(pid, "-TERM");
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            if let Some(chrome_pid) = self.tracked_chrome_pid.take()
                && process_is_alive(chrome_pid)
            {
                send_signal(chrome_pid, "-KILL");
            }
        }
    }

    struct FixtureServer {
        base_url: String,
        redirect_session: Arc<AtomicBool>,
        shutdown: CancellationToken,
        task: Option<JoinHandle<()>>,
    }

    impl FixtureServer {
        async fn start() -> TestResult<Self> {
            let redirect_session = Arc::new(AtomicBool::new(false));
            let redirect = Arc::clone(&redirect_session);
            let router = Router::new()
                .route("/", get(|| async { Html(FIXTURE_HTML) }))
                .route("/next", get(|| async { Html(NEXT_HTML) }))
                .route(
                    "/session-seed",
                    get(|| async {
                        ([(header::SET_COOKIE, "auth=ok; HttpOnly; Path=/")], Html(NEXT_HTML))
                    }),
                )
                .route(
                    "/session",
                    get(move |headers: axum::http::HeaderMap| {
                        let should_redirect = redirect.load(Ordering::Relaxed);
                        async move {
                            if should_redirect {
                                return Redirect::temporary("/next").into_response();
                            }
                            let authenticated = headers
                                .get(header::COOKIE)
                                .and_then(|value| value.to_str().ok())
                                .is_some_and(|value| value.split("; ").any(|cookie| cookie == "auth=ok"));
                            let login = if authenticated { "authenticated" } else { "anonymous" };
                            Html(format!(
                                "<title>{login}</title><script>document.title += '|' + localStorage.getItem('note') + '|' + localStorage.getItem('__proto__')</script>"
                            )).into_response()
                        }
                    }),
                );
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
                redirect_session,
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

    async fn send_uds_raw<Resp: DeserializeOwned>(
        socket_path: &Path,
        method: Method,
        uri: &str,
        json_body: Option<&str>,
    ) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
        let stream = timeout(IO_TIMEOUT, tokio::net::UnixStream::connect(socket_path)).await??;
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
            .header(header::HOST, "localhost");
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

    async fn send_uds_json<Req: Serialize, Resp: DeserializeOwned>(
        socket_path: &Path,
        method: Method,
        uri: &str,
        payload: &Req,
    ) -> TestResult<(StatusCode, ApiEnvelope<Resp>)> {
        let body = serde_json::to_string(payload)?;
        send_uds_raw(socket_path, method, uri, Some(&body)).await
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

    fn require_err<T>(envelope: ApiEnvelope<T>, context: &str) -> TestResult<ApiErrorBody> {
        if envelope.ok {
            return Err(fail(format!("{context}: expected ok=false")));
        }
        if envelope.data.is_some() {
            return Err(fail(format!("{context}: expected data=None when ok=false")));
        }
        envelope
            .error
            .ok_or_else(|| fail(format!("{context}: expected error=Some(_)")))
    }

    async fn wait_for_daemon_health(
        socket_path: &Path,
        guard: &mut DaemonProcessGuard,
        stderr_log: &Path,
    ) -> TestResult<HealthResponse> {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if let Some(status) = guard.try_wait()? {
                let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
                return Err(fail(format!(
                    "sahasrad --driver chromium exited prematurely with {status}; stderr:\n{stderr_text}"
                )));
            }
            if let Ok((StatusCode::OK, env)) =
                send_uds_raw::<HealthResponse>(socket_path, Method::GET, "/v1/health", None).await
                && let Ok(health) = require_ok(env, "wait_for_daemon_health")
            {
                return Ok(health);
            }
            if Instant::now() >= deadline {
                let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
                return Err(fail(format!(
                    "timed out waiting for sahasrad --driver chromium on `{}`; stderr:\n{stderr_text}",
                    socket_path.display()
                )));
            }
            sleep(Duration::from_millis(25)).await;
        }
    }

    fn spawn_daemon(home: &Path, socket: &Path, chrome: &Path) -> TestResult<DaemonProcessGuard> {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(home.join("sahasrad.stderr.log"))?;
        let child = Command::new(env!("CARGO_BIN_EXE_sahasrad"))
            .env("SAHASRA_HOME", home)
            .env("SAHASRA_CHROMIUM_BIN", chrome)
            .env("SAHASRA_ECO_DISABLE_EXTERNAL", "1")
            .env_remove("SAHASRA_CONFIG")
            .env_remove("SAHASRA_LISTEN_TCP")
            .args(["--driver", "chromium", "--socket"])
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()?;
        Ok(DaemonProcessGuard::new(child))
    }

    async fn post_ok<Req: Serialize, Resp: DeserializeOwned>(
        socket: &Path,
        path: &str,
        req: &Req,
    ) -> TestResult<Resp> {
        let (status, env) = send_uds_json(socket, Method::POST, path, req).await?;
        let data = require_ok(env, path)?;
        assert_eq!(status, StatusCode::OK, "{path}");
        Ok(data)
    }

    async fn read_hand(socket: &Path, path: &str) -> TestResult<HandSummary> {
        let (_, env) = send_uds_raw(socket, Method::GET, path, None).await?;
        require_ok(env, path)
    }

    async fn close_hand(socket: &Path, path: &str) -> TestResult {
        let (_, env) = send_uds_raw::<HandSummary>(socket, Method::DELETE, path, None).await?;
        let closed = require_ok(env, path)?;
        assert_eq!(closed.state, HandState::Closed);
        assert_eq!(closed.pid, None);
        Ok(())
    }

    fn assert_no_profiles(home: &Path) -> TestResult {
        for enclave in fs::read_dir(home.join("enclaves"))? {
            let profiles = enclave?.path().join("profiles");
            if profiles.is_dir() {
                assert!(
                    fs::read_dir(&profiles)?.next().is_none(),
                    "profile directory is not empty: {}",
                    profiles.display()
                );
            }
        }
        Ok(())
    }

    async fn exercise_navigate_and_full_snapshot(
        socket_path: &Path,
        hand_id: &str,
        fixture_url: &str,
    ) -> TestResult<(u64, String, String)> {
        // 1. Navigate to local HTTP fixture page
        let nav_uri = format!("/v1/hands/{hand_id}/navigate");
        let nav_req = NavigateRequest {
            url: Some(fixture_url.to_owned()),
            action: NavigateAction::Goto,
        };
        let (status, nav_env): (StatusCode, ApiEnvelope<NavigateResponse>) =
            send_uds_json(socket_path, Method::POST, &nav_uri, &nav_req).await?;
        assert_eq!(status, StatusCode::OK);
        let nav_resp = require_ok(nav_env, "POST /v1/hands/{id}/navigate")?;
        assert!(
            nav_resp.url.starts_with(fixture_url),
            "expected navigated url to start with `{fixture_url}`, got `{}`",
            nav_resp.url
        );
        assert_eq!(nav_resp.title, FIXTURE_TITLE);

        // 2. Full compact AXTree snapshot from real Chrome
        let snap_uri = format!("/v1/hands/{hand_id}/snapshot");
        let full_req = SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        };
        let (status, full_env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
            send_uds_json(socket_path, Method::POST, &snap_uri, &full_req).await?;
        assert_eq!(status, StatusCode::OK);
        let full_snap = require_ok(full_env, "POST /v1/hands/{id}/snapshot (full)")?;
        assert_eq!(full_snap.mode, SnapshotMode::Full);
        assert_eq!(full_snap.title, FIXTURE_TITLE);
        let handle_prefix = format!("@{hand_id}:e");
        assert!(
            !full_snap.nodes.is_empty()
                && full_snap
                    .nodes
                    .iter()
                    .all(|node| node.handle.starts_with(&handle_prefix)),
            "expected non-empty `{handle_prefix}*` handles, got: {:?}",
            full_snap.nodes
        );

        let input_handle = full_snap
            .nodes
            .iter()
            .find(|node| {
                let role = node.role.to_ascii_lowercase();
                (role == "textbox" || role == "searchbox") && node.name == "Agent Note"
            })
            .map(|node| node.handle.clone())
            .ok_or_else(|| {
                fail(format!(
                    "real Chrome snapshot missing `Agent Note` textbox; text:\n{}",
                    full_snap.text
                ))
            })?;
        let button_handle = full_snap
            .nodes
            .iter()
            .find(|node| node.role.eq_ignore_ascii_case("button") && node.name == "Apply Note")
            .map(|node| node.handle.clone())
            .ok_or_else(|| {
                fail(format!(
                    "real Chrome snapshot missing `Apply Note` button; text:\n{}",
                    full_snap.text
                ))
            })?;

        Ok((full_snap.rev, input_handle, button_handle))
    }

    async fn exercise_act_and_diff_snapshot(
        socket_path: &Path,
        hand_id: &str,
        base_rev: u64,
        input_handle: String,
        button_handle: String,
    ) -> TestResult {
        // 3. Immediate diff snapshot with no mutation reports changed == false
        let snap_uri = format!("/v1/hands/{hand_id}/snapshot");
        let diff_req = SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(base_rev),
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        };
        let (status, unchanged_env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
            send_uds_json(socket_path, Method::POST, &snap_uri, &diff_req).await?;
        assert_eq!(status, StatusCode::OK);
        let unchanged = require_ok(unchanged_env, "unchanged diff snapshot")?;
        assert_eq!(unchanged.mode, SnapshotMode::Diff);
        assert!(!unchanged.changed);

        // 4. Act: Type + Click + Eval against real Chrome
        let act_uri = format!("/v1/hands/{hand_id}/act");
        let act_req = ActRequest {
            actions: vec![
                ActKind::Type {
                    handle: input_handle,
                    text: "sahasra-live-ok".to_owned(),
                    submit: false,
                },
                ActKind::Click {
                    handle: button_handle,
                },
                ActKind::Eval {
                    expression: "document.title = document.title + ' [eval]'".to_owned(),
                },
            ],
        };
        let (status, act_env): (StatusCode, ApiEnvelope<ActResponse>) =
            send_uds_json(socket_path, Method::POST, &act_uri, &act_req).await?;
        assert_eq!(status, StatusCode::OK);
        let act_resp = require_ok(act_env, "POST /v1/hands/{id}/act")?;
        assert_eq!(act_resp.applied, 3);

        // 5. Diff snapshot after Type + Click + Eval captures real DOM delta
        let (status, changed_env): (StatusCode, ApiEnvelope<SnapshotResponse>) =
            send_uds_json(socket_path, Method::POST, &snap_uri, &diff_req).await?;
        assert_eq!(status, StatusCode::OK);
        let changed = require_ok(changed_env, "post-act diff snapshot")?;
        assert_eq!(changed.mode, SnapshotMode::Diff);
        assert!(changed.changed, "expected changed=true after real DOM act");
        assert_eq!(changed.title, "Submitted: sahasra-live-ok [eval]");
        assert!(
            changed.text.contains("sahasra-live-ok"),
            "expected diff text to reflect typed/submitted value, got:\n{}",
            changed.text
        );

        Ok(())
    }

    async fn exercise_takeover_guards_and_resume(
        socket_path: &Path,
        hand_id: &str,
        fixture_url: &str,
    ) -> TestResult {
        let takeover_uri = format!("/v1/hands/{hand_id}/takeover");
        let takeover_req = TakeoverRequest {
            reason: Some("e2e human takeover check".to_owned()),
        };
        let (status, takeover_env): (StatusCode, ApiEnvelope<TakeoverResponse>) =
            send_uds_json(socket_path, Method::POST, &takeover_uri, &takeover_req).await?;
        assert_eq!(status, StatusCode::OK);
        let takeover = require_ok(takeover_env, "POST /v1/hands/{id}/takeover")?;
        assert_eq!(takeover.state, HandState::Paused);
        assert_eq!(takeover.interaction_mode, InteractionMode::Takeover);
        assert!(takeover.agent_queue_frozen);
        assert!(takeover.zero_restart);

        // Paused Hand MUST reject duplicate takeover, act, navigate, and snapshot with 409
        let (status, dup_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_uds_json(socket_path, Method::POST, &takeover_uri, &takeover_req).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            require_err(dup_env, "duplicate takeover while paused")?.code,
            ErrorCode::InvalidStateTransition
        );

        let act_uri = format!("/v1/hands/{hand_id}/act");
        let paused_act = ActRequest {
            actions: vec![ActKind::Key {
                key: "Enter".to_owned(),
            }],
        };
        let (status, act_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_uds_json(socket_path, Method::POST, &act_uri, &paused_act).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            require_err(act_env, "act while paused")?.code,
            ErrorCode::InvalidStateTransition
        );

        let nav_uri = format!("/v1/hands/{hand_id}/navigate");
        let paused_nav = NavigateRequest {
            url: Some(format!("{fixture_url}/next")),
            action: NavigateAction::Goto,
        };
        let (status, nav_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_uds_json(socket_path, Method::POST, &nav_uri, &paused_nav).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            require_err(nav_env, "navigate while paused")?.code,
            ErrorCode::InvalidStateTransition
        );

        let snap_uri = format!("/v1/hands/{hand_id}/snapshot");
        let paused_snap = SnapshotRequest::default();
        let (status, snap_env): (StatusCode, ApiEnvelope<serde_json::Value>) =
            send_uds_json(socket_path, Method::POST, &snap_uri, &paused_snap).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            require_err(snap_env, "snapshot while paused")?.code,
            ErrorCode::InvalidStateTransition
        );

        // Resume restores Running state and unfreezes agent queue
        let resume_uri = format!("/v1/hands/{hand_id}/resume");
        let resume_req = ResumeRequest {
            human_note: Some("e2e human resumed hand".to_owned()),
            snapshot: true,
        };
        let (status, resume_env): (StatusCode, ApiEnvelope<ResumeResponse>) =
            send_uds_json(socket_path, Method::POST, &resume_uri, &resume_req).await?;
        assert_eq!(status, StatusCode::OK);
        let resumed = require_ok(resume_env, "POST /v1/hands/{id}/resume")?;
        assert_eq!(resumed.previous_state, HandState::Paused);
        assert_eq!(resumed.state, HandState::Running);
        assert!(!resumed.agent_queue_frozen);
        assert_eq!(
            resumed.human_note.as_deref(),
            Some("e2e human resumed hand")
        );

        Ok(())
    }

    async fn verify_health_audit_and_delete(
        socket_path: &Path,
        hand_id: &str,
        daemon_pid: u32,
        chrome_pid: u32,
        daemon_guard: &mut DaemonProcessGuard,
    ) -> TestResult {
        // Verify live GET /v1/health reports real non-zero RSS and active_hands == 1
        let (status, health_env): (StatusCode, ApiEnvelope<HealthResponse>) =
            send_uds_raw(socket_path, Method::GET, "/v1/health", None).await?;
        assert_eq!(status, StatusCode::OK);
        let health = require_ok(health_env, "GET /v1/health with active Chrome Hand")?;
        assert_eq!(health.status, "ok");
        assert_eq!(health.active_hands, 1);
        assert!(
            health.total_rss_mb > 0,
            "expected positive total_rss_mb for active Chrome Hand, got {}",
            health.total_rss_mb
        );

        // Verify GET /v1/hands/{id} reports real Chrome PID (!= daemon_pid) and rss_mb > 0
        let hand_uri = format!("/v1/hands/{hand_id}");
        let (status, get_env): (StatusCode, ApiEnvelope<HandSummary>) =
            send_uds_raw(socket_path, Method::GET, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let live_hand = require_ok(get_env, "GET /v1/hands/{id}")?;
        assert_eq!(live_hand.pid, Some(chrome_pid));
        assert_ne!(chrome_pid, daemon_pid);
        assert!(
            live_hand.rss_mb > 0,
            "expected positive Hand rss_mb for real Chrome process, got {}",
            live_hand.rss_mb
        );
        assert!(
            process_is_alive(chrome_pid),
            "expected real Chrome process pid={chrome_pid} to be alive before delete"
        );

        // Verify SQLite WAL audit log recorded control-plane lifecycle actions
        let (status, audit_env): (StatusCode, ApiEnvelope<Vec<AuditRecord>>) =
            send_uds_raw(socket_path, Method::GET, "/v1/audit?limit=50", None).await?;
        assert_eq!(status, StatusCode::OK);
        let audits = require_ok(audit_env, "GET /v1/audit")?;
        for action in [
            "hand.create",
            "hand.navigate",
            "hand.act",
            "hand.takeover",
            "hand.resume",
        ] {
            assert!(
                audits.iter().any(|rec| rec.action == action),
                "expected `{action}` in /v1/audit records"
            );
        }

        // Delete Hand and verify real Chrome process exits cleanly
        let (status, del_env): (StatusCode, ApiEnvelope<HandSummary>) =
            send_uds_raw(socket_path, Method::DELETE, &hand_uri, None).await?;
        assert_eq!(status, StatusCode::OK);
        let closed = require_ok(del_env, "DELETE /v1/hands/{id}")?;
        assert_eq!(closed.state, HandState::Closed);
        assert_eq!(closed.rss_mb, 0);
        assert_eq!(closed.pid, None);

        let chrome_exited = wait_for_pid_exit(chrome_pid, PROCESS_EXIT_TIMEOUT).await;
        assert!(
            chrome_exited,
            "expected real Chrome process pid={chrome_pid} to exit after DELETE /v1/hands/{hand_id}"
        );
        daemon_guard.clear_chrome_pid();

        println!(
            "real_chromium_daemon_e2e: hand={hand_id} daemon_pid={daemon_pid} chrome_pid={chrome_pid} hand_rss_mb={} total_rss_mb={} audits={}",
            live_hand.rss_mb,
            health.total_rss_mb,
            audits.len()
        );
        Ok(())
    }

    async fn create_live_hand_with_stderr(
        socket_path: &Path,
        stderr_log: &Path,
    ) -> TestResult<HandSummary> {
        let create_req = CreateHandRequest {
            name: "real-chrome-e2e".to_owned(),
            enclave: "default".to_owned(),
            url: None,
            engine_mode: EngineMode::Full,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        };
        let (status, create_env): (StatusCode, ApiEnvelope<HandSummary>) = match send_uds_json(
            socket_path,
            Method::POST,
            "/v1/hands",
            &create_req,
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
                return Err(fail(format!(
                    "POST /v1/hands (chromium) failed: {err}; sahasrad.stderr.log:\n{stderr_text}"
                )));
            }
        };
        if status != StatusCode::CREATED {
            let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
            return Err(fail(format!(
                "POST /v1/hands (chromium) returned HTTP {status} (error={:?}); sahasrad.stderr.log:\n{stderr_text}",
                create_env.error
            )));
        }
        require_ok(create_env, "POST /v1/hands (chromium)").map_err(|err| {
            let stderr_text = fs::read_to_string(stderr_log).unwrap_or_default();
            fail(format!("{err}; sahasrad.stderr.log:\n{stderr_text}"))
        })
    }

    #[tokio::test]
    async fn real_chromium_daemon_e2e_full_lifecycle() -> TestResult {
        let browser = match discover_chromium(None) {
            Ok(found) => found,
            Err(err) => {
                if chrome_required() {
                    return Err(fail(format!(
                        "{CHROME_REQUIRED_ENV}=1 but no Chrome/Chromium binary found: {err}"
                    )));
                }
                eprintln!("SKIP real_chromium_daemon_e2e: no Chrome/Chromium binary found ({err})");
                return Ok(());
            }
        };

        let fixture = FixtureServer::start().await?;
        let tmp_home = tempfile::tempdir()?;
        let socket_path = tmp_home.path().join("sahasrad-live-e2e.sock");
        let stderr_log = tmp_home.path().join("sahasrad.stderr.log");
        let mut daemon_guard = spawn_daemon(tmp_home.path(), &socket_path, &browser.path)?;

        let initial_health =
            wait_for_daemon_health(&socket_path, &mut daemon_guard, &stderr_log).await?;
        let daemon_pid = daemon_guard
            .daemon_pid()
            .ok_or_else(|| fail("missing spawned sahasrad PID"))?;
        assert_eq!(initial_health.status, "ok");
        assert_eq!(initial_health.pid, daemon_pid);
        assert_eq!(initial_health.active_hands, 0);
        assert_eq!(initial_health.driver.as_deref(), Some("chromium"));

        // Verify strict 0o600 UDS socket permissions
        let mode = fs::metadata(&socket_path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // Create live Chromium Hand
        let created = create_live_hand_with_stderr(&socket_path, &stderr_log).await?;
        assert_eq!(created.state, HandState::Running);
        let chrome_pid = created
            .pid
            .ok_or_else(|| fail("expected real Chrome PID on created HandSummary"))?;
        assert_ne!(
            chrome_pid, daemon_pid,
            "Hand PID must be real Chrome child PID, not sahasrad PID"
        );
        daemon_guard.track_chrome_pid(chrome_pid);

        // Exercise navigate, snapshot (full + diff), act (Type + Click + Eval), takeover + guards, resume
        let hand_id = created.hand_id.as_str();
        let (base_rev, input_handle, button_handle) =
            exercise_navigate_and_full_snapshot(&socket_path, hand_id, &fixture.base_url).await?;
        exercise_act_and_diff_snapshot(
            &socket_path,
            hand_id,
            base_rev,
            input_handle,
            button_handle,
        )
        .await?;
        exercise_takeover_guards_and_resume(&socket_path, hand_id, &fixture.base_url).await?;
        verify_health_audit_and_delete(
            &socket_path,
            hand_id,
            daemon_pid,
            chrome_pid,
            &mut daemon_guard,
        )
        .await?;

        // Graceful SIGTERM shutdown removes UDS socket and exits cleanly
        let exit_status = daemon_guard.shutdown_gracefully().await?;
        assert!(
            exit_status.success(),
            "expected sahasrad to exit cleanly on SIGTERM, got {exit_status}"
        );
        assert!(
            !socket_path.exists(),
            "expected UDS socket `{}` to be removed on shutdown",
            socket_path.display()
        );

        fixture.stop().await;
        Ok(())
    }

    async fn create_session_hand(
        socket: &Path,
        name: &str,
        mode: EngineMode,
        url: &str,
    ) -> TestResult<HandSummary> {
        // POST /hands returns 201.
        let (status, env) = send_uds_json(
            socket,
            Method::POST,
            "/v1/hands",
            &CreateHandRequest {
                name: name.to_owned(),
                engine_mode: mode,
                engine: None,
                interaction_mode: InteractionMode::Headless,
                enclave: "default".to_owned(),
                url: Some(url.to_owned()),
            },
        )
        .await?;
        let hand = require_ok(env, name)?;
        assert_eq!(status, StatusCode::CREATED);
        Ok(hand)
    }

    async fn goto_session(socket: &Path, hand_path: &str, url: &str) -> TestResult {
        let result: NavigateResponse = post_ok(
            socket,
            &format!("{hand_path}/navigate"),
            &NavigateRequest {
                url: Some(url.to_owned()),
                action: NavigateAction::Goto,
            },
        )
        .await?;
        assert_eq!(result.url, url);
        Ok(())
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn real_daemon_wakes_chromium_and_native_eco_sessions_after_restart() -> TestResult {
        let browser = match discover_chromium(None) {
            Ok(found) => found,
            Err(err) if chrome_required() => return Err(err.into()),
            Err(err) => {
                eprintln!("SKIP real daemon session restore: {err}");
                return Ok(());
            }
        };
        let fixture = FixtureServer::start().await?;
        let home = tempfile::tempdir()?;
        let socket = home.path().join("session.sock");
        let log = home.path().join("sahasrad.stderr.log");
        let mut daemon = spawn_daemon(home.path(), &socket, &browser.path)?;
        wait_for_daemon_health(&socket, &mut daemon, &log).await?;

        let seed = format!("{}/session-seed", fixture.base_url);
        let session = format!("{}/session?tab=one#saved", fixture.base_url);
        let full = create_session_hand(&socket, "durable-full", EngineMode::Full, &seed).await?;
        let full_path = format!("/v1/hands/{}", full.hand_id);
        let original_pid = full.pid.ok_or_else(|| fail("missing Chrome PID"))?;
        daemon.track_chrome_pid(original_pid);
        let _: ActResponse = post_ok(
            &socket,
            &format!("{full_path}/act"),
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "localStorage.setItem('note', 'saved'); localStorage.setItem('__proto__', 'literal-key'); document.cookie = 'visible=ok; Path=/'; document.cookie = 'scoped=ok; Path=/next'".to_owned(),
                }],
            },
        )
        .await?;
        goto_session(&socket, &full_path, &session).await?;

        let eco = create_session_hand(&socket, "durable-eco", EngineMode::Eco, &seed).await?;
        let eco_path = format!("/v1/hands/{}", eco.hand_id);
        assert_eq!(eco.pid, None);
        let eco_url = format!("{}/session?tab=eco", fixture.base_url);
        goto_session(&socket, &eco_path, &eco_url).await?;

        for (path, url, cookie_count, key_count) in
            [(&full_path, &session, 3, 2), (&eco_path, &eco_url, 1, 0)]
        {
            let result: HibernateResponse = post_ok(
                &socket,
                &format!("{path}/hibernate"),
                &HibernateRequest::default(),
            )
            .await?;
            assert!(result.checkpoint_saved);
            assert_eq!(result.url.as_ref(), Some(url));
            assert_eq!(result.cookies_saved, cookie_count);
            assert_eq!(result.local_storage_keys, key_count);
            assert_eq!(result.rss_mb, 0);
        }
        assert!(wait_for_pid_exit(original_pid, PROCESS_EXIT_TIMEOUT).await);
        daemon.clear_chrome_pid();
        assert_no_profiles(home.path())?;
        assert!(daemon.shutdown_gracefully().await?.success());

        let ota_dir = home.path().join("ota");
        fs::create_dir_all(&ota_dir)?;
        fs::write(
            ota_dir.join("hot_upgrade_checkpoint.json"),
            serde_json::to_vec(&json!({
                "created_at": full.created_at,
                "from_version": "1.3.3",
                "to_version": "1.3.4",
                "schedules": [],
                "hands": [{
                    "hand_id": full.hand_id,
                    "name": full.name,
                    "enclave": full.enclave,
                    "url": session,
                    "engine_mode": full.engine_mode,
                    "state": HandState::Hibernated,
                    "interaction_mode": full.interaction_mode,
                }],
            }))?,
        )?;
        let mut daemon = spawn_daemon(home.path(), &socket, &browser.path)?;
        let health = wait_for_daemon_health(&socket, &mut daemon, &log).await?;
        assert_eq!(health.active_hands, 0);
        let recovery: serde_json::Value =
            serde_json::from_slice(&fs::read(ota_dir.join("last_recovery.json"))?)?;
        assert_eq!(recovery["hands_restored"], 1);
        assert_eq!(recovery["hands_failed"], 0);
        fixture.redirect_session.store(true, Ordering::Relaxed);
        let (_, failed) = send_uds_json::<_, ResumeResponse>(
            &socket,
            Method::POST,
            &format!("{full_path}/resume"),
            &ResumeRequest::default(),
        )
        .await?;
        let failure = require_err(failed, "resume after a checkpoint redirect")?;
        assert!(failure.message.contains("URL matched: false"));
        assert_eq!(
            read_hand(&socket, &full_path).await?.state,
            HandState::Hibernated
        );
        assert_no_profiles(home.path())?;
        fixture.redirect_session.store(false, Ordering::Relaxed);

        for (path, url, cookie_count, key_count) in
            [(&full_path, &session, 3, 2), (&eco_path, &eco_url, 1, 0)]
        {
            let saved = read_hand(&socket, path).await?;
            assert_eq!(saved.state, HandState::Hibernated);
            assert_eq!(saved.pid, None);
            let result: ResumeResponse = post_ok(
                &socket,
                &format!("{path}/resume"),
                &ResumeRequest {
                    human_note: None,
                    snapshot: false,
                },
            )
            .await?;
            assert!(result.restored_from_checkpoint);
            assert_eq!(result.url.as_ref(), Some(url));
            assert_eq!(result.cookies_restored, cookie_count);
            assert_eq!(result.local_storage_restored, key_count);
        }

        let awake = read_hand(&socket, &full_path).await?;
        let awake_pid = awake
            .pid
            .ok_or_else(|| fail("missing resumed Chrome PID"))?;
        daemon.track_chrome_pid(awake_pid);
        assert_eq!(
            awake.title.as_deref(),
            Some("authenticated|saved|literal-key")
        );
        assert_eq!(
            read_hand(&socket, &eco_path).await?.title.as_deref(),
            Some("authenticated")
        );

        let sibling =
            create_session_hand(&socket, "isolated-sibling", EngineMode::Full, &session).await?;
        assert_ne!(sibling.hand_id, full.hand_id);
        assert_ne!(sibling.hand_id, eco.hand_id);
        assert_eq!(sibling.title.as_deref(), Some("anonymous|null|null"));
        let sibling_path = format!("/v1/hands/{}", sibling.hand_id);
        let isolated: HibernateResponse = post_ok(
            &socket,
            &format!("{sibling_path}/hibernate"),
            &HibernateRequest::default(),
        )
        .await?;
        assert_eq!(isolated.cookies_saved, 0);
        assert_eq!(isolated.local_storage_keys, 0);
        close_hand(&socket, &sibling_path).await?;
        assert!(process_is_alive(awake_pid));
        goto_session(&socket, &full_path, &format!("{}/next", fixture.base_url)).await?;
        let cookies: ActResponse = post_ok(
            &socket,
            &format!("{full_path}/act"),
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "document.cookie".to_owned(),
                }],
            },
        )
        .await?;
        assert!(
            cookies.eval_results[0]
                .as_str()
                .is_some_and(|cookies| cookies.contains("scoped=ok"))
        );
        close_hand(&socket, &full_path).await?;
        assert!(wait_for_pid_exit(awake_pid, PROCESS_EXIT_TIMEOUT).await);
        daemon.clear_chrome_pid();
        assert_no_profiles(home.path())?;

        let _: HibernateResponse =
            post_ok(&socket, &format!("{eco_path}/hibernate"), &json!({})).await?;
        close_hand(&socket, &eco_path).await?;
        let active =
            create_session_hand(&socket, "shutdown-cleanup", EngineMode::Full, &session).await?;
        let active_pid = active
            .pid
            .ok_or_else(|| fail("missing pre-shutdown Chrome PID"))?;
        daemon.track_chrome_pid(active_pid);
        assert!(daemon.shutdown_gracefully().await?.success());
        assert!(wait_for_pid_exit(active_pid, PROCESS_EXIT_TIMEOUT).await);
        daemon.clear_chrome_pid();
        assert_no_profiles(home.path())?;
        let vault = sahasra_vault::VaultStore::open(&home.path().join("state.db")).await?;
        assert!(vault.load_checkpoint(&eco.hand_id).await?.is_none());
        assert_eq!(
            vault.get_hand(&eco.hand_id).await?.map(|h| h.state),
            Some(HandState::Closed)
        );
        fixture.stop().await;
        Ok(())
    }
}
