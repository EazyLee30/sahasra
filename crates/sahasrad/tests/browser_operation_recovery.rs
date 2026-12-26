//! Exercise transport loss and process restart against the real daemon.
//! The loopback server's write count is independent of the operation journal.
#![cfg(unix)]

#[path = "browser_operation_recovery/boundaries.rs"]
mod boundaries;
#[path = "browser_operation_recovery/crash.rs"]
mod crash;
#[path = "browser_operation_recovery/sequences.rs"]
mod sequences;

use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::http::{Method, Request, StatusCode};
use axum::response::Html;
use axum::routing::{get, post};
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ExecutionEvidence, ExecutionOutcome, ExecutionProgress, HandSummary, SnapshotResponse,
};
use sahasra_runtime::discover_chromium;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, UnixStream};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const LIMIT: Duration = Duration::from_secs(20);

/// Keep the page waiting after the server has committed the side effect.
/// The receipt string occurs only in the response, never in the initial page.
struct Fixture {
    url: String,
    key: String,
    marker: String,
    writes: Arc<AtomicUsize>,
    written: CancellationToken,
    release: CancellationToken,
    displayed: CancellationToken,
    reading_diff: CancellationToken,
    release_diff: CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let marker = Uuid::new_v4().to_string();
        let writes = Arc::new(AtomicUsize::new(0));
        let written = CancellationToken::new();
        let release = CancellationToken::new();
        let displayed = CancellationToken::new();
        let reading_diff = CancellationToken::new();
        let release_diff = CancellationToken::new();
        let html = format!(
            r#"<!doctype html><title>Recovery</title>
<button id="save">Save once</button><div id="receipt" role="status">Pending</div>
<script>
document.getElementById('save').onclick = async () => {{
  const pending = fetch('/write', {{method: 'POST', body: '{marker}'}});
  if (location.search === '?pause-diff') {{
    // Only the first post-click metadata read blocks. An explicit gate
    // makes the disconnect deterministic, independent of renderer speed.
    const title = document.title;
    Object.defineProperty(document, 'title', {{configurable: true, get() {{
      delete document.title;
      const gate = new XMLHttpRequest();
      gate.open('GET', '/diff-gate', false);
      gate.send();
      return title;
    }}}});
  }}
  const reply = await pending;
  document.getElementById('receipt').textContent = await reply.text();
  await fetch('/displayed', {{method: 'POST'}});
}};
</script>"#
        );
        let page = get(move || async move { Html(html) });
        let write = post({
            let writes = Arc::clone(&writes);
            let written = written.clone();
            let release = release.clone();
            let expected = marker.clone();
            move |body: String| {
                let release = release.clone();
                let valid = body == expected;
                if valid {
                    writes.fetch_add(1, Ordering::SeqCst);
                    written.cancel();
                }
                async move {
                    if !valid {
                        return (StatusCode::BAD_REQUEST, String::new());
                    }
                    release.cancelled().await;
                    (StatusCode::OK, format!("saved-{body}"))
                }
            }
        });
        let seen = displayed.clone();
        let gate = get({
            let entered = reading_diff.clone();
            let resume = release_diff.clone();
            move || async move {
                entered.cancel();
                resume.cancelled().await;
                StatusCode::OK
            }
        });
        let router = Router::new()
            .route("/", page)
            .route("/write", write)
            .route("/diff-gate", gate)
            .route(
                "/displayed",
                post(move || async move {
                    seen.cancel();
                    StatusCode::OK
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            url,
            key: Uuid::new_v4().to_string(),
            marker,
            writes,
            written,
            release,
            displayed,
            reading_diff,
            release_diff,
            server,
        })
    }

    fn request(&self, handle: &str) -> Value {
        json!({
            "operation_id": self.key,
            "actions": [
                {"kind":"click", "handle":handle},
                {"kind":"wait_for_text", "text":format!("saved-{}", self.marker), "timeout_ms":30000}
            ]
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.release.cancel();
        self.release_diff.cancel();
        self.server.abort();
    }
}

async fn request(
    socket: &Path,
    path: &str,
    body: Option<&Value>,
) -> TestResult<(StatusCode, Value)> {
    timeout(LIMIT, async {
        let stream = UnixStream::connect(socket).await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        let req = Request::builder()
            .method(if body.is_some() {
                Method::POST
            } else {
                Method::GET
            })
            .uri(path)
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("connection", "close")
            .body(Full::new(Bytes::from(
                body.map(ToString::to_string).unwrap_or_default(),
            )))?;
        let exchange = async move {
            let response = sender.send_request(req).await?;
            let status = response.status();
            let data = response.into_body().collect().await?.to_bytes();
            Ok::<_, hyper::Error>((status, data))
        };
        let ((status, bytes), ()) = tokio::try_join!(exchange, connection)?;
        Ok::<_, Box<dyn std::error::Error>>((status, serde_json::from_slice(&bytes)?))
    })
    .await?
}

async fn data(socket: &Path, path: &str, body: Option<&Value>) -> TestResult<Value> {
    let (status, mut response) = request(socket, path, body).await?;
    if !status.is_success() || response["ok"] != true {
        return Err(format!("{path} failed ({status}) {response}").into());
    }
    Ok(response["data"].take())
}

struct Daemon {
    socket: PathBuf,
    child: Child,
}

impl Daemon {
    async fn start(home: &Path, chrome: &Path) -> TestResult<Self> {
        let socket = home.join("d.sock");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sahasrad"));
        // No inherited socket, config, TCP listener or database overrides.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("SAHASRA_") && key != "SAHASRA_CHROMIUM_NO_SANDBOX"
            {
                cmd.env_remove(key);
            }
        }
        let mut child = cmd
            .env("SAHASRA_HOME", home)
            .env("SAHASRA_CHROMIUM_BIN", chrome)
            .process_group(0)
            .args(["--driver", "chromium", "--socket"])
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        timeout(LIMIT, async {
            loop {
                if let Some(status) = child.try_wait()? {
                    return Err(format!("test daemon exited during startup ({status})").into());
                }
                if let Ok(health) = data(&socket, "/v1/health", None).await
                    && health["pid"].as_u64() == child.id().map(u64::from)
                    && health["driver"] == "chromium"
                {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await??;
        if std::fs::metadata(&socket)?.permissions().mode() & 0o777 != 0o600 {
            return Err("test daemon socket was not private".into());
        }
        Ok(Self { socket, child })
    }

    async fn stop(mut self) -> TestResult {
        let response = data(&self.socket, "/v1/shutdown", Some(&json!({}))).await?;
        if response["shutting_down"] != true || !timeout(LIMIT, self.child.wait()).await??.success()
        {
            return Err("test daemon failed graceful shutdown".into());
        }
        if self.socket.exists() {
            return Err("test daemon did not remove its socket".into());
        }
        let home = self.socket.parent().ok_or("missing test home")?;
        for entry in std::fs::read_dir(home.join("enclaves"))? {
            let profiles = entry?.path().join("profiles");
            if profiles.is_dir() && std::fs::read_dir(profiles)?.next().is_some() {
                return Err("test daemon left a browser profile behind".into());
            }
        }
        Ok(())
    }

    async fn open_page(&self, page: &Fixture) -> TestResult<(String, String, u32)> {
        let body = json!({"name":"recovery", "engine_mode":"full", "url":page.url});
        let hand: HandSummary =
            serde_json::from_value(data(&self.socket, "/v1/hands", Some(&body)).await?)?;
        let browser_pid = hand
            .pid
            .filter(|&pid| pid != 0 && Some(pid) != self.child.id())
            .ok_or("expected an isolated Chromium child process")?;
        let base = format!("/v1/hands/{}", hand.hand_id);
        let snapshot: SnapshotResponse = serde_json::from_value(
            data(&self.socket, &format!("{base}/snapshot"), Some(&json!({}))).await?,
        )?;
        let button = snapshot
            .nodes
            .into_iter()
            .find(|node| node.role == "button" && node.name == "Save once")
            .ok_or("fixture button not found")?;
        Ok((base, button.handle, browser_pid))
    }

    async fn progress(&self, base: &str, page: &Fixture) -> TestResult<ExecutionProgress> {
        let path = format!("{base}/operations/{}", page.key);
        let raw = data(&self.socket, &path, None).await?;
        if raw.get("actions").is_some()
            || raw.get("url").is_some()
            || raw.to_string().contains(&page.marker)
        {
            return Err("operation journal exposed request contents".into());
        }
        let progress: ExecutionProgress = serde_json::from_value(raw)?;
        if progress.operation_id.as_deref() != Some(&page.key) {
            return Err("journal returned the wrong operation".into());
        }
        Ok(progress)
    }

    async fn dispatch(&self, base: &str, request: &Value) -> TestResult<UnixStream> {
        // Own this transport directly, with no connection task left running
        // after drop and no implicit retry by a higher-level HTTP client.
        let mut stream = UnixStream::connect(&self.socket).await?;
        let body = request.to_string();
        let wire = format!(
            "POST {base}/execute HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(wire.as_bytes()).await?;
        Ok(stream)
    }

    async fn begin(&self, page: &Fixture) -> TestResult<(String, String, UnixStream, u32)> {
        let (base, button, browser_pid) = self.open_page(page).await?;
        let stream = self.dispatch(&base, &page.request(&button)).await?;
        timeout(LIMIT, page.written.cancelled()).await?;
        // A committed prefix is stronger evidence than merely seeing the POST.
        timeout(LIMIT, async {
            loop {
                let p = self.progress(&base, page).await?;
                if p.outcome != ExecutionOutcome::Unknown || p.completed_steps > 1 {
                    return Err(format!("unexpected progress before receipt {p:?}").into());
                }
                if p.completed_steps == 1 {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        Ok((base, button, stream, browser_pid))
    }

    async fn reject_replay(&self, base: &str, button: &str, page: &Fixture) -> TestResult {
        self.reject_duplicate(base, &page.request(button)).await
    }

    async fn reject_duplicate(&self, base: &str, body: &Value) -> TestResult {
        let (status, response) =
            request(&self.socket, &format!("{base}/execute"), Some(body)).await?;
        if status != StatusCode::CONFLICT || response["error"]["code"] != "OPERATION_CONFLICT" {
            return Err(format!("expected operation conflict, got {status} {response}").into());
        }
        Ok(())
    }
}

fn chrome() -> TestResult<Option<PathBuf>> {
    match discover_chromium(None) {
        Ok(browser) => Ok(Some(browser.path)),
        Err(err) if std::env::var("SAHASRA_E2E_CHROME_REQUIRED").as_deref() != Ok("1") => {
            eprintln!("SKIP browser_operation_recovery ({err})");
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

fn private_home() -> TestResult<tempfile::TempDir> {
    // Keep paths short for macOS's Unix socket path length.
    let home = tempfile::Builder::new()
        .prefix("sah-op-")
        .tempdir_in("/tmp")?;
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700))?;
    Ok(home)
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn disconnect_after_click_does_not_replay_the_write() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let (base, button, client, _) = daemon.begin(&page).await?;
        drop(client);
        let pending = daemon.progress(&base, &page).await?;
        daemon.reject_replay(&base, &button, &page).await?;
        page.release.cancel();
        timeout(LIMIT, page.displayed.cancelled()).await?;
        // A read-only snapshot takes the Hand lock. Its response rules out
        // mistaking a still-pending confirmation for an abandoned operation.
        let _ = data(
            &daemon.socket,
            &format!("{base}/snapshot"),
            Some(&json!({})),
        )
        .await?;
        let result = daemon.progress(&base, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((pending, result))
    }
    .await;
    daemon.stop().await?;
    let (pending, result) = probe?;
    assert_eq!(pending.completed_steps, 1);
    assert_eq!(pending.outcome, ExecutionOutcome::Unknown);
    match result.outcome {
        ExecutionOutcome::Unknown => assert_eq!(result.completed_steps, 1),
        ExecutionOutcome::Confirmed => {
            assert_eq!(result.completed_steps, 2);
            assert_eq!(result.evidence, Some(ExecutionEvidence::Text));
        }
        _ => return Err(format!("unexpected post-disconnect progress {result:?}").into()),
    }
    assert_eq!(page.writes.load(Ordering::SeqCst), 1);
    eprintln!(
        "disconnect outcome={:?} steps={} writes=1 duplicate_status=409",
        result.outcome, result.completed_steps
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn restart_with_pending_receipt_preserves_prefix_and_blocks_replay() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let pending = daemon.begin(&page).await;
    // Keep the client connected. The daemon itself cancels the outstanding
    // wait during orderly shutdown and reaps its own Chromium process.
    daemon.stop().await?;
    let (original, _, client, _) = pending?;
    drop(client);
    page.release.cancel();
    let restarted = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        // Read before creating a new Hand to verify the persisted identity.
        let saved = restarted.progress(&original, &page).await?;
        let (base, button, _) = restarted.open_page(&page).await?;
        restarted.reject_replay(&base, &button, &page).await?;
        let after = restarted.progress(&original, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((saved, after))
    }
    .await;
    restarted.stop().await?;
    let (saved, after) = probe?;
    assert_eq!(saved.completed_steps, 1);
    assert_eq!(saved.outcome, ExecutionOutcome::Partial);
    assert_eq!(saved.failed_step, Some(2));
    assert_eq!(saved, after);
    assert_eq!(page.writes.load(Ordering::SeqCst), 1);
    eprintln!("restart outcome=Partial steps=1 failed_step=2 writes=1 duplicate_status=409");
    Ok(())
}
