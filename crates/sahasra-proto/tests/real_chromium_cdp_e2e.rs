//! Real Chromium Chrome DevTools Protocol (CDP) end-to-end integration test.
//!
//! Spawns a genuine headless Chromium/Chrome binary with an isolated temporary
//! `--user-data-dir`, connects [`ChromiumCdpDriver`] to a non-`devtools://`
//! `"page"` target discovered via `/json/list`, and exercises the full
//! [`BrowserDriver`] contract against an ephemeral local HTTP fixture server.
//!
//! Behavior when no Chrome/Chromium binary is installed:
//! - If `SAHASRA_E2E_CHROME_REQUIRED=1`, the test fails loudly.
//! - Otherwise, it prints `SKIP real_chromium_cdp_e2e: no Chrome/Chromium binary found`
//!   and exits cleanly so browser-less CI runners remain green.

use std::ffi::OsStr;
use std::fs;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::{ActKind, ActRequest, HandId, SnapshotMode, SnapshotRequest, SnapshotResponse};
use sahasra_proto::{
    BrowserDriver, ChromiumCdpDriver, KeyInputEvent, MouseButton, PointerInputEvent,
    ScreencastConfig, ScreencastFrameData,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

#[path = "real_chromium_cdp_e2e/drag.rs"]
mod drag;

#[path = "real_chromium_cdp_e2e/frame_pointer_geometry.rs"]
mod frame_pointer_geometry;
#[path = "real_chromium_cdp_e2e/select.rs"]
mod select;

#[path = "real_chromium_cdp_e2e/hidden_upload.rs"]
mod hidden_upload;
#[path = "real_chromium_cdp_e2e/hover_actionability.rs"]
mod hover_actionability;
#[path = "real_chromium_cdp_e2e/input_confirmation.rs"]
mod input_confirmation;
#[path = "real_chromium_cdp_e2e/type_identity.rs"]
mod type_identity;
#[path = "real_chromium_cdp_e2e/type_targets.rs"]
mod type_targets;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

const CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";
const CHROME_REQUIRED_ENV: &str = "SAHASRA_E2E_CHROME_REQUIRED";
const CHROMIUM_NO_SANDBOX_ENV: &str = "SAHASRA_CHROMIUM_NO_SANDBOX";
const INITIAL_TITLE: &str = "Sahasra Real Chromium E2E Fixture";
const TARGET_POLL_INTERVAL: Duration = Duration::from_millis(20);
const TARGET_POLL_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_POLL_REQUEST_TIMEOUT: Duration = Duration::from_millis(2_000);
const PAGE_READY_POLL_INTERVAL: Duration = Duration::from_millis(20);
const PAGE_READY_TIMEOUT: Duration = Duration::from_secs(10);
const SCREENCAST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const SCREENCAST_REPAINT_INTERVAL: Duration = Duration::from_millis(100);
const STDERR_TAIL_BYTES: usize = 2_048;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

const FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Real Chromium E2E Fixture</title>
  <style>
    body { font-family: sans-serif; margin: 24px; background: #ffffff; color: #111827; }
    .row { margin: 12px 0; }
    input { width: 240px; height: 32px; font-size: 14px; padding: 4px 8px; }
    button { width: 140px; height: 36px; font-size: 14px; cursor: pointer; }
  </style>
</head>
<body>
  <h1 id="main-heading">Sahasra CDP Control Fixture</h1>
  <div class="row">
    <label for="promo-input">Promo Code</label>
    <input id="promo-input" type="text" aria-label="Promo Code" placeholder="Enter code" />
  </div>
  <div class="row">
    <button id="apply-btn" type="button">Apply Code</button>
    <a id="secondary-link" href="/secondary">Secondary Page</a>
  </div>
  <div id="status" role="status" aria-label="Status: idle">Status: idle</div>
  <h2 id="eval-heading">Eval Pending</h2>
  <script>
    (function () {
      window.__clickCount = 0;
      window.__pointerEvents = [];
      window.__keyEvents = [];

      const input = document.getElementById("promo-input");
      const button = document.getElementById("apply-btn");
      const statusEl = document.getElementById("status");

      input.addEventListener("input", function () {
        const current = input.value;
        window.localStorage.setItem("sahasra_e2e_draft", current);
        document.cookie = "sahasra_draft=" + encodeURIComponent(current) + "; path=/; SameSite=Lax";
      });

      button.addEventListener("click", function () {
        window.__clickCount += 1;
        const code = input.value || "EMPTY";
        const msg = "Applied: " + code;
        statusEl.textContent = msg;
        statusEl.setAttribute("aria-label", msg);
        document.title = msg;
        window.localStorage.setItem("sahasra_e2e_code", code);
        window.localStorage.setItem("sahasra_e2e_clicks", String(window.__clickCount));
        document.cookie = "sahasra_e2e_cookie=" + encodeURIComponent(code) + "; path=/; SameSite=Lax";
      });

      document.addEventListener("mousedown", function (ev) {
        window.__pointerEvents.push("down:" + ev.button);
      });
      document.addEventListener("mouseup", function (ev) {
        window.__pointerEvents.push("up:" + ev.button);
      });
      document.addEventListener("wheel", function () {
        window.__pointerEvents.push("wheel");
      });
      document.addEventListener("keydown", function (ev) {
        window.__keyEvents.push("down:" + ev.key);
      });
    })();
  </script>
</body>
</html>
"#;

const SECONDARY_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Sahasra Secondary Fixture</title>
</head>
<body>
  <h1>Secondary Fixture Page</h1>
  <a href="/">Back Home</a>
</body>
</html>
"#;

const FORM_ACTIONS_HTML: &str = r##"<!doctype html>
<meta charset="utf-8">
<title>Form Actions Fixture</title>
<style>label, button { display: block; margin: 8px; }</style>
<label>Existing<input id="existing" value="old"></label>
<label>Controlled<input id="controlled" value="initial"></label>
<label>Notes<textarea id="notes">old line</textarea></label>
<label>Email<input id="mail" type="email" value="old@example.test"></label>
<label>Quantity<input id="quantity" type="number" value="123"></label>
<div id="editable" contenteditable role="textbox" aria-label="Rich text">old <b>rich</b> text</div>
<label>Read only<input id="readonly" value="unchanged" readonly></label>
<label>Disabled<input id="disabled" value="unchanged" disabled></label>
<label>Opt in<input id="opt-in" type="checkbox"></label>
<label>Canceled<input id="canceled" type="checkbox"></label>
<label>Radio<input id="radio" type="radio"></label>
<button id="apply-btn"><span>Double target</span></button>
<h1>Not focusable</h1>
<iframe id="form-frame" title="Form frame" srcdoc="<label>Frame opt in<input type=checkbox></label>"></iframe>
<script>
    window.events = [];
    for (const type of ["beforeinput", "input", "change", "focus", "click", "dblclick"]) {
        document.addEventListener(type, e => {
            if (e.target.closest("#apply-btn") && ["click", "dblclick"].includes(type)) {
                events.push(["button", type, e.detail, e.isTrusted]);
            } else if (e.target.id) {
                events.push([e.target.id, type, e.isTrusted]);
            }
        }, true);
    }
    // Model a controlled input with a value tracker, as used by React. A
    // direct assignment updates the tracker and does not update app state.
    const controlled = document.querySelector("#controlled");
    const value = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
    let tracked = controlled.value;
    window.model = tracked;
    Object.defineProperty(controlled, "value", {
        get() { return value.get.call(this); },
        set(next) { tracked = String(next); value.set.call(this, next); },
    });
    controlled.addEventListener("input", () => {
        if (controlled.value !== tracked) {
            window.model = controlled.value;
            controlled.value = window.model;
        }
    });
    document.querySelector("#canceled").addEventListener("click", e => e.preventDefault());
</script>
"##;

#[derive(Debug, PartialEq, Eq)]
enum ChromeResolution {
    Found(PathBuf),
    Skip,
}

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

const fn path_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "chrome.exe",
            "google-chrome.exe",
            "chromium.exe",
            "chromium-browser.exe",
        ]
    }
    #[cfg(not(windows))]
    {
        &[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
    }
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

fn discover_chrome_with(
    env_override: Option<&OsStr>,
    standard_candidates: &[PathBuf],
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(raw_env) = env_override
        && !raw_env.to_string_lossy().trim().is_empty()
    {
        let candidate = PathBuf::from(raw_env);
        return is_executable_file(&candidate).then_some(candidate);
    }

    for candidate in standard_candidates {
        if is_executable_file(candidate) {
            return Some(candidate.clone());
        }
    }

    if let Some(path_var) = path_env {
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in path_binary_names() {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

fn resolve_chrome_or_skip_with(
    env_override: Option<&OsStr>,
    standard_candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    required: bool,
) -> TestResult<ChromeResolution> {
    if let Some(bin) = discover_chrome_with(env_override, standard_candidates, path_env) {
        return Ok(ChromeResolution::Found(bin));
    }

    if required {
        return Err(format!(
            "{CHROME_REQUIRED_ENV}=1 is set, but no executable Chrome/Chromium binary was found \
             (checked {CHROMIUM_BIN_ENV}, standard macOS/Linux paths, and PATH)"
        )
        .into());
    }

    Ok(ChromeResolution::Skip)
}

fn resolve_chrome_for_test() -> TestResult<ChromeResolution> {
    let env_override = std::env::var_os(CHROMIUM_BIN_ENV);
    let standard = standard_chrome_candidates();
    let path_env = std::env::var_os("PATH");
    let required = std::env::var(CHROME_REQUIRED_ENV).ok().as_deref() == Some("1");
    resolve_chrome_or_skip_with(
        env_override.as_deref(),
        &standard,
        path_env.as_deref(),
        required,
    )
}

fn allocate_ephemeral_port() -> TestResult<u16> {
    let listener = StdTcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

fn create_isolated_user_data_dir() -> TestResult<PathBuf> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("sahasra-proto-cdp-e2e-{pid}-{nanos}-{seq}"));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

enum FixtureFocus {
    Shared,
    Exclusive,
}

#[derive(Debug)]
enum FixtureFocusGuard {
    Shared {
        _guard: tokio::sync::RwLockReadGuard<'static, ()>,
    },
    Exclusive {
        _guard: tokio::sync::RwLockWriteGuard<'static, ()>,
    },
}

#[derive(Debug)]
struct FixtureServerGuard {
    base_url: String,
    task: JoinHandle<()>,
    _focus: Option<FixtureFocusGuard>,
}

impl FixtureServerGuard {
    async fn start() -> TestResult<Self> {
        Self::start_with_focus(FixtureFocus::Shared).await
    }

    async fn start_with_focus(focus: FixtureFocus) -> TestResult<Self> {
        // On macOS even headless Chrome instances can steal keyboard focus.
        // The server outlives Chrome, so the writer excludes other fixtures
        // from before launch through browser shutdown.
        let guard = if cfg!(target_os = "macos") {
            static FIXTURES: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());
            Some(match focus {
                FixtureFocus::Shared => FixtureFocusGuard::Shared {
                    _guard: FIXTURES.read().await,
                },
                FixtureFocus::Exclusive => FixtureFocusGuard::Exclusive {
                    _guard: FIXTURES.write().await,
                },
            })
        } else {
            None
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr: SocketAddr = listener.local_addr()?;
        let base_url = format!("http://{addr}/");

        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0_u8; 4096];
                    let read_res =
                        tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await;
                    let Ok(Ok(n)) = read_res else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");

                    let response = match path {
                        "/" | "/index.html" => http_response("200 OK", "text/html; charset=utf-8", FIXTURE_HTML),
                        "/secondary" => http_response("200 OK", "text/html; charset=utf-8", SECONDARY_HTML),
                        "/form-actions" => http_response("200 OK", "text/html; charset=utf-8", FORM_ACTIONS_HTML),
                        "/drag" => http_response("200 OK", "text/html; charset=utf-8", drag::HTML),
                        "/frame-pointer-geometry" => http_response("200 OK", "text/html; charset=utf-8", frame_pointer_geometry::HTML),
                        "/hover-actionability" => http_response("200 OK", "text/html; charset=utf-8", hover_actionability::HTML),
                        "/type-targets" => http_response("200 OK", "text/html; charset=utf-8", type_targets::HTML),
                        "/type-target-frame" => http_response("200 OK", "text/html; charset=utf-8", type_targets::FRAME_HTML),
                        "/type-identity" => http_response("200 OK", "text/html; charset=utf-8", type_identity::HTML),
                        "/favicon.ico" => {
                            "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_owned()
                        }
                        _ => http_response("404 Not Found", "text/plain; charset=utf-8", "not found"),
                    };

                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        Ok(Self {
            base_url,
            task,
            _focus: guard,
        })
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl Drop for FixtureServerGuard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn http_response(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn should_disable_linux_sandbox() -> bool {
    std::env::var_os("CI").is_some()
        || std::env::var(CHROMIUM_NO_SANDBOX_ENV).ok().as_deref() == Some("1")
}

fn build_chrome_args(
    debug_port: u16,
    user_data_dir: &Path,
    is_linux: bool,
    disable_sandbox: bool,
) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-background-networking".to_owned(),
        // Match managed Full headless Chromium. The parallel test processes
        // overlap on macOS, which can otherwise suspend page focus and timers.
        "--disable-backgrounding-occluded-windows".to_owned(),
        "--disable-component-extensions-with-background-pages".to_owned(),
        "--disable-default-apps".to_owned(),
        "--disable-sync".to_owned(),
        "--metrics-recording-only".to_owned(),
        "--password-store=basic".to_owned(),
        "--use-mock-keychain".to_owned(),
    ];
    if is_linux {
        args.push("--disable-dev-shm-usage".to_owned());
        args.push("--disable-gpu".to_owned());
        if disable_sandbox {
            args.push("--no-sandbox".to_owned());
            args.push("--disable-setuid-sandbox".to_owned());
        }
    }
    args.push(format!("--remote-debugging-port={debug_port}"));
    args.push(format!("--user-data-dir={}", user_data_dir.display()));
    args.push("about:blank".to_owned());
    args
}

#[derive(Debug)]
struct ChromeProcessGuard {
    child: Option<Child>,
    pid: u32,
    debug_port: u16,
    user_data_dir: PathBuf,
    stderr_log_path: PathBuf,
}

impl ChromeProcessGuard {
    fn spawn(chrome_bin: &Path) -> TestResult<Self> {
        let debug_port = allocate_ephemeral_port()?;
        let user_data_dir = create_isolated_user_data_dir()?;
        let stderr_log_path = user_data_dir.join("chrome.stderr.log");
        let stderr_file = match fs::File::create(&stderr_log_path) {
            Ok(file) => file,
            Err(err) => {
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(format!(
                    "failed to create Chrome stderr log `{}`: {err}",
                    stderr_log_path.display()
                )
                .into());
            }
        };

        let args = build_chrome_args(
            debug_port,
            &user_data_dir,
            cfg!(target_os = "linux"),
            should_disable_linux_sandbox(),
        );
        let spawn_result = Command::new(chrome_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .spawn();

        match spawn_result {
            Ok(child) => {
                let pid = child.id();
                Ok(Self {
                    child: Some(child),
                    pid,
                    debug_port,
                    user_data_dir,
                    stderr_log_path,
                })
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&user_data_dir);
                Err(format!(
                    "failed to spawn Chrome at `{}`: {err}",
                    chrome_bin.display()
                )
                .into())
            }
        }
    }

    const fn debug_port(&self) -> u16 {
        self.debug_port
    }

    const fn pid(&self) -> u32 {
        self.pid
    }

    fn user_data_dir(&self) -> &Path {
        &self.user_data_dir
    }

    fn stderr_tail(&self, max_bytes: usize) -> String {
        let Ok(bytes) = fs::read(&self.stderr_log_path) else {
            return "<unreadable>".to_owned();
        };
        if bytes.is_empty() {
            return "<empty>".to_owned();
        }
        let start = bytes.len().saturating_sub(max_bytes);
        let text = String::from_utf8_lossy(&bytes[start..]);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            "<empty>".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    fn try_check_exit(&mut self) -> TestResult<Option<std::process::ExitStatus>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        Ok(child.try_wait()?)
    }

    fn terminate_and_cleanup(&mut self) {
        if let Some(mut child) = self.child.take() {
            let already_exited = matches!(child.try_wait(), Ok(Some(_)));
            if !already_exited {
                request_graceful_term(self.pid);
                let deadline = Instant::now() + Duration::from_millis(1500);
                let mut exited = false;
                while Instant::now() < deadline {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if !exited {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        reap_straggling_helpers(&self.user_data_dir);
        let remove_deadline = Instant::now() + Duration::from_millis(500);
        while self.user_data_dir.exists() {
            if fs::remove_dir_all(&self.user_data_dir).is_ok() || Instant::now() >= remove_deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn shutdown(&mut self) {
        self.terminate_and_cleanup();
    }
}

impl Drop for ChromeProcessGuard {
    fn drop(&mut self) {
        self.terminate_and_cleanup();
    }
}

fn request_graceful_term(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

fn reap_straggling_helpers(user_data_dir: &Path) {
    #[cfg(unix)]
    {
        let flag = format!("--user-data-dir={}", user_data_dir.display());
        let grace_deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < grace_deadline {
            if find_residual_chrome_processes(&flag).is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let stragglers = find_residual_chrome_processes(&flag);
        let pids: Vec<String> = stragglers
            .iter()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|pid_str| {
                pid_str
                    .parse::<u32>()
                    .is_ok_and(|p| p != std::process::id())
            })
            .map(ToOwned::to_owned)
            .collect();
        if pids.is_empty() {
            return;
        }

        let _ = Command::new("kill")
            .arg("-KILL")
            .args(&pids)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let kill_deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < kill_deadline {
            if find_residual_chrome_processes(&flag).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = user_data_dir;
    }
}

fn extract_page_ws_url_from_targets(targets: &[Value]) -> Option<String> {
    targets.iter().find_map(|target| {
        let is_page = target.get("type").and_then(Value::as_str) == Some("page");
        let is_devtools = target
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|u| u.starts_with("devtools://"));
        if !is_page || is_devtools {
            return None;
        }
        target
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .filter(|ws| !ws.is_empty())
            .map(ToOwned::to_owned)
    })
}

async fn fetch_json_list(url: &str) -> TestResult<Vec<Value>> {
    let uri: hyper::Uri = url.parse()?;
    let client = Client::builder(TokioExecutor::new()).build_http::<Empty<Bytes>>();
    let response = tokio::time::timeout(HTTP_POLL_REQUEST_TIMEOUT, client.get(uri)).await??;
    if !response.status().is_success() {
        return Err(format!("GET `{url}` returned HTTP {}", response.status()).into());
    }
    let body = tokio::time::timeout(HTTP_POLL_REQUEST_TIMEOUT, response.into_body().collect())
        .await??
        .to_bytes();
    let parsed: Value = serde_json::from_slice(&body)?;
    match parsed {
        Value::Array(targets) => Ok(targets),
        _ => Err(format!("expected JSON array from `{url}`").into()),
    }
}

async fn poll_page_ws_debugger_url(chrome: &mut ChromeProcessGuard) -> TestResult<String> {
    let list_url = format!("http://127.0.0.1:{}/json/list", chrome.debug_port());
    let deadline = Instant::now() + TARGET_POLL_TIMEOUT;

    loop {
        if let Some(status) = chrome.try_check_exit()? {
            let stderr_tail = chrome.stderr_tail(STDERR_TAIL_BYTES);
            return Err(format!(
                "Chrome (pid={}) exited early with status `{status}` before `{list_url}` exposed a page target\nchrome stderr tail:\n{stderr_tail}",
                chrome.pid()
            )
            .into());
        }

        let last_err = match fetch_json_list(&list_url).await {
            Ok(targets) => {
                if let Some(ws_url) = extract_page_ws_url_from_targets(&targets) {
                    return Ok(ws_url);
                }
                format!(
                    "received {} target(s) from `{list_url}`, none was a non-devtools `page` target with `webSocketDebuggerUrl`",
                    targets.len()
                )
            }
            Err(err) => err.to_string(),
        };

        if Instant::now() >= deadline {
            let stderr_tail = chrome.stderr_tail(STDERR_TAIL_BYTES);
            return Err(format!(
                "timed out after {}ms waiting for a non-devtools `page` target at `{list_url}` (last error: {last_err})\nchrome stderr tail:\n{stderr_tail}",
                TARGET_POLL_TIMEOUT.as_millis()
            )
            .into());
        }

        tokio::time::sleep(TARGET_POLL_INTERVAL).await;
    }
}

async fn eval_js_value(driver: &ChromiumCdpDriver, expression: &str) -> TestResult<Value> {
    let res = driver
        .client()
        .call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )
        .await?;

    if let Some(exc) = res.get("exceptionDetails").filter(|v| !v.is_null()) {
        return Err(format!("Runtime.evaluate threw an exception: {exc}").into());
    }

    Ok(res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

async fn wait_for_page_load_complete(
    driver: &ChromiumCdpDriver,
    expected_url: &str,
) -> TestResult<()> {
    let deadline = Instant::now() + PAGE_READY_TIMEOUT;
    loop {
        let probe = eval_js_value(
            driver,
            "JSON.stringify({ ready: document.readyState, href: window.location.href, hasBtn: Boolean(document.getElementById('apply-btn')) })",
        )
        .await;

        if let Ok(Value::String(raw)) = probe
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
        {
            let ready = parsed.get("ready").and_then(Value::as_str);
            let href = parsed.get("href").and_then(Value::as_str);
            let has_btn = parsed
                .get("hasBtn")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if ready == Some("complete") && href == Some(expected_url) && has_btn {
                return Ok(());
            }
        }

        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for `document.readyState === \"complete\"` at `{expected_url}`"
            )
            .into());
        }

        tokio::time::sleep(PAGE_READY_POLL_INTERVAL).await;
    }
}

fn find_handle_by_role_and_name(
    snap: &SnapshotResponse,
    role: &str,
    name_substr: &str,
) -> TestResult<String> {
    snap.nodes
        .iter()
        .find(|node| node.role == role && node.name.contains(name_substr))
        .map(|node| node.handle.clone())
        .ok_or_else(|| {
            format!(
                "expected node with role=`{role}` and name containing `{name_substr}` in snapshot:\n{}",
                snap.text
            )
            .into()
        })
}

async fn verify_storage_roundtrip(driver: &ChromiumCdpDriver, fixture_url: &str) -> TestResult<()> {
    let exported = driver.export_storage().await?;
    assert_eq!(exported.url, fixture_url);
    assert!(
        exported
            .cookies
            .iter()
            .any(|c| c.name == "sahasra_e2e_cookie" && c.value == "SAHASRA42"),
        "expected `sahasra_e2e_cookie=SAHASRA42` in exported cookies: {:?}",
        exported.cookies
    );
    assert_eq!(
        exported
            .local_storage
            .get("sahasra_e2e_code")
            .map(String::as_str),
        Some("SAHASRA42")
    );
    assert_eq!(
        exported
            .local_storage
            .get("sahasra_e2e_clicks")
            .map(String::as_str),
        Some("1")
    );

    driver
        .client()
        .call("Network.clearBrowserCookies", json!({}))
        .await?;
    let _ = eval_js_value(driver, "window.localStorage.clear(); true").await?;

    let cleared = driver.export_storage().await?;
    assert!(
        !cleared
            .cookies
            .iter()
            .any(|c| c.name == "sahasra_e2e_cookie"),
        "cookie should be cleared before import_storage"
    );
    assert!(
        !cleared.local_storage.contains_key("sahasra_e2e_code"),
        "localStorage should be cleared before import_storage"
    );

    driver.import_storage(&exported).await?;

    let restored = driver.export_storage().await?;
    assert!(
        restored
            .cookies
            .iter()
            .any(|c| c.name == "sahasra_e2e_cookie" && c.value == "SAHASRA42"),
        "expected `sahasra_e2e_cookie=SAHASRA42` after import_storage: {:?}",
        restored.cookies
    );
    assert_eq!(
        restored
            .local_storage
            .get("sahasra_e2e_code")
            .map(String::as_str),
        Some("SAHASRA42")
    );
    assert_eq!(
        restored
            .local_storage
            .get("sahasra_e2e_clicks")
            .map(String::as_str),
        Some("1")
    );

    let js_cookie = eval_js_value(driver, "document.cookie").await?;
    assert!(
        js_cookie
            .as_str()
            .is_some_and(|c| c.contains("sahasra_e2e_cookie=SAHASRA42")),
        "document.cookie did not reflect imported cookie: {js_cookie:?}"
    );
    let js_ls = eval_js_value(driver, "window.localStorage.getItem('sahasra_e2e_code')").await?;
    assert_eq!(js_ls.as_str(), Some("SAHASRA42"));
    Ok(())
}

async fn receive_screencast_frame(
    driver: &ChromiumCdpDriver,
    frame_rx: &mut broadcast::Receiver<ScreencastFrameData>,
) -> TestResult<ScreencastFrameData> {
    let deadline = Instant::now() + SCREENCAST_WAIT_TIMEOUT;
    let mut repaint_tick: u32 = 0;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out waiting for real Chromium Page.screencastFrame".into());
        }
        let step = remaining.min(SCREENCAST_REPAINT_INTERVAL);

        match tokio::time::timeout(step, frame_rx.recv()).await {
            Ok(Ok(frame)) => return Ok(frame),
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err("screencast frame channel closed unexpectedly".into());
            }
            Err(_) => {
                // `ScreencastConfig::grid_preset()` sets `every_nth_frame = 3`, so headless
                // Chromium needs multiple compositor frames before emitting the first frame.
                repaint_tick = repaint_tick.saturating_add(1);
                let color = if repaint_tick.is_multiple_of(2) {
                    "#f8fafc"
                } else {
                    "#eef2ff"
                };
                let expr = format!(
                    "(() => {{ document.body.style.backgroundColor = '{color}'; document.getElementById('status').dataset.frameTick = '{repaint_tick}'; return true; }})()"
                );
                let _ = eval_js_value(driver, &expr).await;
            }
        }
    }
}

async fn check_disconnect_with_pending_dialog(
    driver: &ChromiumCdpDriver,
    focus: broadcast::Receiver<ScreencastFrameData>,
) -> TestResult {
    use sahasra_core::browser_dialogs::{BrowserDialogAction, ResolveBrowserDialog};

    eval_js_value(driver, "setTimeout(() => alert('viewer left'), 100); true").await?;
    let pending = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(dialog) = driver.pending_dialog()? {
                return Ok::<_, TestError>(dialog);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert_eq!(pending.message, "viewer left");
    driver.release_screencast(focus).await?;
    assert_eq!(driver.pending_dialog()?.as_ref(), Some(&pending));
    driver
        .resolve_dialog(&ResolveBrowserDialog {
            dialog_id: pending.id,
            action: BrowserDialogAction::Accept,
            text: None,
        })
        .await?;
    let mut next = driver
        .start_screencast(ScreencastConfig::grid_preset())
        .await?;
    assert!(
        !receive_screencast_frame(driver, &mut next)
            .await?
            .data_b64
            .is_empty()
    );
    driver.release_screencast(next).await?;
    Ok(())
}

async fn verify_screencast_and_inputs(driver: &ChromiumCdpDriver) -> TestResult<(u32, u32, usize)> {
    let viewport = eval_js_value(
        driver,
        "[Math.round(visualViewport.width), Math.round(visualViewport.height)]",
    )
    .await?;
    let mut frame_rx = driver
        .start_screencast(ScreencastConfig::grid_preset())
        .await?;
    let frame = receive_screencast_frame(driver, &mut frame_rx).await?;
    assert!(
        !frame.data_b64.is_empty(),
        "screencast frame data_b64 must be non-empty"
    );
    assert!(frame.width > 0, "screencast frame width must be > 0");
    assert!(frame.height > 0, "screencast frame height must be > 0");
    assert_eq!(
        json!([frame.width, frame.height]),
        viewport,
        "downscaled grid frames must preserve takeover coordinates"
    );
    assert!(frame.frame_id >= 1, "screencast frame_id must be >= 1");
    assert_eq!(frame.format, "jpeg");
    let frame_stats = (frame.width, frame.height, frame.data_b64.len());
    let mut second = driver
        .start_screencast(ScreencastConfig::grid_preset())
        .await?;
    assert!(
        frame_rx.same_channel(&second),
        "joining a live grid must keep its original producer"
    );
    let next = receive_screencast_frame(driver, &mut second).await?;
    assert!(next.frame_id > frame.frame_id);
    driver.release_screencast(frame_rx).await?;
    let after_leave = receive_screencast_frame(driver, &mut second).await?;
    assert!(after_leave.frame_id > next.frame_id);
    let mut focus = driver
        .start_screencast(ScreencastConfig::focus_preset())
        .await?;
    driver.release_screencast(second).await?;
    let live = receive_screencast_frame(driver, &mut focus).await?;
    assert!(!live.data_b64.is_empty());
    assert_eq!(json!([live.width, live.height]), viewport);
    check_disconnect_with_pending_dialog(driver, focus).await?;

    driver
        .dispatch_pointer_input(PointerInputEvent::move_to(16.0, 16.0))
        .await?;
    driver
        .dispatch_pointer_input(PointerInputEvent::down(16.0, 16.0, MouseButton::Left))
        .await?;
    driver
        .dispatch_pointer_input(PointerInputEvent::up(16.0, 16.0, MouseButton::Left))
        .await?;
    driver
        .dispatch_pointer_input(PointerInputEvent::wheel(16.0, 16.0, 0.0, 60.0))
        .await?;
    driver
        .dispatch_key_input(KeyInputEvent::key_down("Escape"))
        .await?;
    driver
        .dispatch_key_input(KeyInputEvent::key_up("Escape"))
        .await?;

    let recorded_pointer = eval_js_value(driver, "JSON.stringify(window.__pointerEvents)").await?;
    let pointer_str = recorded_pointer.as_str().unwrap_or_default();
    assert!(
        pointer_str.contains("down:0")
            && pointer_str.contains("up:0")
            && pointer_str.contains("wheel"),
        "expected real DOM pointer events to be recorded, got: {pointer_str}"
    );

    let recorded_keys = eval_js_value(driver, "JSON.stringify(window.__keyEvents)").await?;
    let keys_str = recorded_keys.as_str().unwrap_or_default();
    assert!(
        keys_str.contains("down:Escape"),
        "expected real DOM Escape keydown to be recorded, got: {keys_str}"
    );
    Ok(frame_stats)
}

fn find_residual_chrome_processes(marker: &str) -> Vec<String> {
    #[cfg(unix)]
    {
        let Ok(output) = Command::new("ps").args(["-axo", "pid=,command="]).output() else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        stdout
            .lines()
            .filter(|line| line.contains(marker))
            .map(str::trim)
            .map(ToOwned::to_owned)
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = marker;
        Vec::new()
    }
}

async fn assert_zero_residual_chrome_processes(marker: &str) -> TestResult<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let residual = find_residual_chrome_processes(marker);
        if residual.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "found residual Chrome process(es) still matching `{marker}`: {residual:?}"
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn verify_snapshot_act_and_diff(
    driver: &ChromiumCdpDriver,
    hand_id: &HandId,
    fixture_url: &str,
) -> TestResult<(usize, usize)> {
    let full_snap = driver
        .snapshot(hand_id, &SnapshotRequest::default())
        .await?;
    assert_eq!(full_snap.rev, 1);
    assert_eq!(full_snap.mode, SnapshotMode::Full);
    assert!(full_snap.changed);
    assert_eq!(full_snap.url, fixture_url);
    assert_eq!(full_snap.title, INITIAL_TITLE);
    assert!(
        !full_snap.nodes.is_empty()
            && full_snap
                .nodes
                .iter()
                .all(|node| node.handle.starts_with("@h1:e")),
        "expected `@h1:e*` handles in real Chromium AXTree snapshot:\n{}",
        full_snap.text
    );

    let input_handle = find_handle_by_role_and_name(&full_snap, "textbox", "Promo Code")?;
    let button_handle = find_handle_by_role_and_name(&full_snap, "button", "Apply Code")?;
    let _link_handle = find_handle_by_role_and_name(&full_snap, "link", "Secondary Page")?;
    let _heading_handle =
        find_handle_by_role_and_name(&full_snap, "heading", "Sahasra CDP Control Fixture")?;

    let act_res = driver
        .act(
            hand_id,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: input_handle,
                        text: "SAHASRA42".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: button_handle,
                    },
                    ActKind::Eval {
                        expression: "(() => { const h = document.getElementById('eval-heading'); h.textContent = 'Eval Confirmed'; document.title = document.title + ' [eval]'; return document.title; })()".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(act_res.applied, 3);
    assert_eq!(driver.title().await?, "Applied: SAHASRA42 [eval]");

    let status_text =
        eval_js_value(driver, "document.getElementById('status').textContent").await?;
    assert_eq!(status_text.as_str(), Some("Applied: SAHASRA42"));

    let diff_snap = driver
        .snapshot(
            hand_id,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(full_snap.rev),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(
        diff_snap.changed,
        "expected SnapshotMode::Diff to detect DOM mutations"
    );
    assert!(diff_snap.rev > full_snap.rev);
    assert_eq!(diff_snap.mode, SnapshotMode::Diff);
    let delta_lines = diff_snap
        .text
        .lines()
        .filter(|line| line.starts_with("~ ") || line.starts_with("+ ") || line.starts_with("- "))
        .count();
    assert!(
        delta_lines > 0,
        "expected delta lines in diff snapshot text:\n{}",
        diff_snap.text
    );
    assert!(
        diff_snap.text.contains("SAHASRA42") && diff_snap.text.contains("Eval Confirmed"),
        "expected diff snapshot to reflect both Type/Click (`SAHASRA42`) and Eval (`Eval Confirmed`) DOM updates:\n{}",
        diff_snap.text
    );
    Ok((full_snap.nodes.len(), delta_lines))
}

#[tokio::test]
async fn real_chromium_cdp_e2e_full_lifecycle() -> TestResult {
    let chrome_bin = match resolve_chrome_for_test()? {
        ChromeResolution::Found(path) => path,
        ChromeResolution::Skip => {
            eprintln!("SKIP real_chromium_cdp_e2e: no Chrome/Chromium binary found");
            return Ok(());
        }
    };

    let server = FixtureServerGuard::start().await?;
    let fixture_url = server.base_url().to_owned();
    let spawn_start = Instant::now();
    let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
    let user_data_marker = chrome.user_data_dir().to_string_lossy().into_owned();

    let page_ws_url = poll_page_ws_debugger_url(&mut chrome).await?;
    let cdp_ready_ms = spawn_start.elapsed().as_millis();
    assert!(
        page_ws_url.contains("/devtools/page/"),
        "expected a page target WebSocket URL, got `{page_ws_url}`"
    );

    let driver = ChromiumCdpDriver::connect(&page_ws_url).await?;
    let hand_id = HandId::new("h1");

    let _nav = driver.navigate(&fixture_url).await?;
    wait_for_page_load_complete(&driver, &fixture_url).await?;

    assert_eq!(driver.current_url().await?, fixture_url);
    assert_eq!(driver.title().await?, INITIAL_TITLE);

    let (full_nodes, delta_lines) =
        verify_snapshot_act_and_diff(&driver, &hand_id, &fixture_url).await?;
    verify_storage_roundtrip(&driver, &fixture_url).await?;
    let (frame_w, frame_h, frame_b64_len) = verify_screencast_and_inputs(&driver).await?;

    driver.close().await?;
    assert!(
        driver.current_url().await.is_err(),
        "closed driver must reject subsequent CDP calls"
    );

    chrome.shutdown();
    drop(chrome);
    drop(server);

    assert!(
        !Path::new(&user_data_marker).exists(),
        "isolated temporary user-data-dir should be removed on cleanup"
    );
    assert_zero_residual_chrome_processes(&user_data_marker).await?;

    eprintln!(
        "PASS real_chromium_cdp_e2e: bin={} cdp_ready_ms={} full_nodes={} diff_delta_lines={} screencast={}x{}({} b64 bytes)",
        chrome_bin.display(),
        cdp_ready_ms,
        full_nodes,
        delta_lines,
        frame_w,
        frame_h,
        frame_b64_len
    );
    Ok(())
}

async fn form_act(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    actions: Vec<ActKind>,
) -> sahasra_core::SahasraResult<()> {
    let count = actions.len();
    let result = driver.act(hand, &ActRequest { actions }).await?;
    assert_eq!(result.applied, count);
    Ok(())
}

async fn verify_form_text_actions(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    snapshot: &SnapshotResponse,
) -> TestResult<()> {
    let existing = find_handle_by_role_and_name(snapshot, "textbox", "Existing")?;
    let controlled = find_handle_by_role_and_name(snapshot, "textbox", "Controlled")?;
    let notes = find_handle_by_role_and_name(snapshot, "textbox", "Notes")?;
    let editable = find_handle_by_role_and_name(snapshot, "textbox", "Rich text")?;
    let button = find_handle_by_role_and_name(snapshot, "button", "Double target")?;

    let actions = vec![
        ActKind::Fill {
            handle: existing.clone(),
            text: "new café".to_owned(),
        },
        ActKind::Focus { handle: button },
    ];
    form_act(driver, hand, actions).await?;
    assert_eq!(
        eval_js_value(driver, "[existing.value, document.activeElement.id]").await?,
        json!(["new café", "apply-btn"]),
    );
    assert_eq!(
        eval_js_value(driver, "events.splice(0)").await?,
        json!([
            ["existing", "focus", true],
            ["existing", "beforeinput", true],
            ["existing", "input", true],
            ["existing", "change", true],
            ["apply-btn", "focus", true],
        ]),
    );
    let actions = vec![
        ActKind::Fill {
            handle: controlled.clone(),
            text: "model updated".to_owned(),
        },
        ActKind::Fill {
            handle: notes,
            text: "one\r\ntwo".to_owned(),
        },
        ActKind::Fill {
            handle: editable.clone(),
            text: "new rich\ntext".to_owned(),
        },
    ];
    form_act(driver, hand, actions).await?;
    assert_eq!(
        eval_js_value(
            driver,
            "[controlled.value, model, notes.value, editable.innerText]"
        )
        .await?,
        json!([
            "model updated",
            "model updated",
            "one\ntwo",
            "new rich\ntext"
        ]),
    );
    let actions = vec![
        ActKind::Clear {
            handle: controlled.clone(),
        },
        ActKind::Clear { handle: controlled },
        ActKind::Clear { handle: editable },
        ActKind::Fill {
            handle: existing.clone(),
            text: String::new(),
        },
        ActKind::Fill {
            handle: existing.clone(),
            text: "base".to_owned(),
        },
        ActKind::Type {
            handle: existing,
            text: "+suffix".to_owned(),
            submit: false,
        },
    ];
    form_act(driver, hand, actions).await?;
    assert_eq!(
        eval_js_value(
            driver,
            "[controlled.value, model, editable.textContent, existing.value]"
        )
        .await?,
        json!(["", "", "", "base+suffix"]),
    );
    assert_eq!(
        eval_js_value(
            driver,
            "events.filter(e => e[0] === 'controlled' && e[1] === 'input')"
        )
        .await?,
        json!([["controlled", "input", true], ["controlled", "input", true]]),
    );
    Ok(())
}

async fn verify_native_click_targeting(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    snapshot: &SnapshotResponse,
) -> TestResult<()> {
    let target = find_handle_by_role_and_name(snapshot, "button", "Double target")?;
    let click = ActKind::Click { handle: target };
    eval_js_value(
        driver,
        r"
      window.hits = [];
      window.button = document.getElementById('apply-btn');
      window.showCover = () => {
        const overlay = document.createElement('div');
        overlay.id = 'test-cover';
        overlay.style.cssText = 'position:fixed;inset:0;z-index:9000';
        overlay.onclick = () => hits.push('overlay');
        document.body.append(overlay);
      };
      button.onclick = () => hits.push('target');
      showCover()
    ",
    )
    .await?;
    assert!(
        form_act(driver, hand, vec![click.clone()])
            .await
            .is_err_and(|err| matches!(err, sahasra_core::SahasraError::TargetNotActionable(_))),
        "covered target must fail before dispatch"
    );
    assert_eq!(eval_js_value(driver, "hits").await?, json!([]));
    eval_js_value(
        driver,
        "document.getElementById('test-cover').remove(); button.disabled = true",
    )
    .await?;
    assert!(form_act(driver, hand, vec![click.clone()]).await.is_err());
    eval_js_value(
        driver,
        "button.disabled = false; button.style.visibility = 'hidden'",
    )
    .await?;
    assert!(form_act(driver, hand, vec![click.clone()]).await.is_err());
    eval_js_value(driver, "button.style.visibility = ''; button.addEventListener('mousemove', showCover, {once:true})").await?;
    assert!(form_act(driver, hand, vec![click.clone()]).await.is_err());
    assert_eq!(eval_js_value(driver, "hits").await?, json!([]));
    // The center hits the button's child span. It should bubble to the button.
    eval_js_value(driver, "document.getElementById('test-cover').remove()").await?;
    form_act(driver, hand, vec![click]).await?;
    assert_eq!(eval_js_value(driver, "hits").await?, json!(["target"]));
    Ok(())
}

async fn verify_form_pointer_actions(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    snapshot: &SnapshotResponse,
) -> TestResult<()> {
    let checkbox = find_handle_by_role_and_name(snapshot, "checkbox", "Opt in")?;
    let radio = find_handle_by_role_and_name(snapshot, "radio", "Radio")?;
    let button = find_handle_by_role_and_name(snapshot, "button", "Double target")?;
    eval_js_value(driver, "events.length = 0").await?;
    form_act(
        driver,
        hand,
        vec![
            ActKind::Uncheck {
                handle: checkbox.clone(),
            },
            ActKind::Check {
                handle: checkbox.clone(),
            },
            ActKind::Check {
                handle: checkbox.clone(),
            },
            ActKind::Uncheck {
                handle: checkbox.clone(),
            },
            ActKind::Uncheck { handle: checkbox },
            ActKind::Check { handle: radio },
            ActKind::DoubleClick { handle: button },
        ],
    )
    .await?;
    assert_eq!(
        eval_js_value(
            driver,
            "[document.getElementById('opt-in').checked, radio.checked]"
        )
        .await?,
        json!([false, true]),
    );
    assert_eq!(
        eval_js_value(
            driver,
            "events.filter(e => e[0] === 'opt-in' && e[1] !== 'focus')"
        )
        .await?,
        json!([
            ["opt-in", "click", true],
            ["opt-in", "input", true],
            ["opt-in", "change", true],
            ["opt-in", "click", true],
            ["opt-in", "input", true],
            ["opt-in", "change", true],
        ]),
    );
    assert_eq!(
        eval_js_value(driver, "events.filter(e => e[0] === 'button')").await?,
        json!([
            ["button", "click", 1, true],
            ["button", "click", 2, true],
            ["button", "dblclick", 2, true]
        ]),
    );
    Ok(())
}

async fn verify_form_input_types_and_frame(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
) -> TestResult<()> {
    let snapshot = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                include_iframes: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    let mail = find_handle_by_role_and_name(&snapshot, "textbox", "Email")?;
    let quantity = find_handle_by_role_and_name(&snapshot, "spinbutton", "Quantity")?;
    let frame_checkbox = find_handle_by_role_and_name(&snapshot, "checkbox", "Frame opt in")?;
    form_act(
        driver,
        hand,
        vec![
            ActKind::Fill {
                handle: mail,
                text: "new@example.test".to_owned(),
            },
            ActKind::Fill {
                handle: quantity.clone(),
                text: "45.5".to_owned(),
            },
            ActKind::Check {
                handle: frame_checkbox.clone(),
            },
        ],
    )
    .await?;
    assert_eq!(
        eval_js_value(driver, "[mail.value, quantity.value, document.getElementById('form-frame').contentDocument.querySelector('input').checked]").await?,
        json!(["new@example.test", "45.5", true]),
    );
    form_act(driver, hand, vec![ActKind::Clear { handle: quantity }]).await?;
    assert_eq!(eval_js_value(driver, "quantity.value").await?, json!(""));

    eval_js_value(
        driver,
        r#"document.body.insertAdjacentHTML("beforeend",
        '<div style="position:fixed;inset:0;z-index:10"></div>')"#,
    )
    .await?;
    assert!(
        form_act(
            driver,
            hand,
            vec![ActKind::Uncheck {
                handle: frame_checkbox
            }]
        )
        .await
        .is_err_and(|err| err
            .to_string()
            .contains("target frame does not receive pointer events"))
    );
    Ok(())
}

async fn verify_invalid_form_targets(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    snapshot: &SnapshotResponse,
) -> TestResult<()> {
    let readonly = find_handle_by_role_and_name(snapshot, "textbox", "Read only")?;
    let disabled = find_handle_by_role_and_name(snapshot, "textbox", "Disabled")?;
    let heading = find_handle_by_role_and_name(snapshot, "heading", "Not focusable")?;
    let existing = find_handle_by_role_and_name(snapshot, "textbox", "Existing")?;
    let radio = find_handle_by_role_and_name(snapshot, "radio", "Radio")?;
    let canceled = find_handle_by_role_and_name(snapshot, "checkbox", "Canceled")?;
    for (action, reason) in [
        (ActKind::Clear { handle: readonly }, "read-only"),
        (ActKind::Focus { handle: disabled }, "disabled"),
        (ActKind::Focus { handle: heading }, "did not receive focus"),
        (
            ActKind::Check {
                handle: existing.clone(),
            },
            "expected a native checkbox",
        ),
        (
            ActKind::Uncheck { handle: radio },
            "expected a native checkbox",
        ),
        (
            ActKind::Fill {
                handle: existing.clone(),
                text: "two\nlines".to_owned(),
            },
            "single-line",
        ),
    ] {
        let Err(err) = form_act(driver, hand, vec![action.clone()]).await else {
            return Err(format!("unexpected success for {action:?}").into());
        };
        assert!(err.to_string().contains(reason), "{action:?}: {err}");
    }
    assert!(
        form_act(driver, hand, vec![ActKind::Check { handle: canceled }])
            .await
            .is_err()
    );
    assert_eq!(
        eval_js_value(driver, "canceled.checked").await?,
        json!(false)
    );
    assert_eq!(
        eval_js_value(driver, "[existing.value, readonly.value, disabled.value]").await?,
        json!(["base+suffix", "unchanged", "unchanged"])
    );

    eval_js_value(driver, "window.detachedInput = existing; existing.remove()").await?;
    assert!(
        form_act(driver, hand, vec![ActKind::Clear { handle: existing }])
            .await
            .is_err_and(|err| err.to_string().contains("STALE_ELEMENT_REF"))
    );
    Ok(())
}

async fn verify_blocked_form_pointer_targets(
    driver: &ChromiumCdpDriver,
    hand: &HandId,
    snapshot: &SnapshotResponse,
) -> TestResult<()> {
    let button = find_handle_by_role_and_name(snapshot, "button", "Double target")?;
    let checkbox = find_handle_by_role_and_name(snapshot, "checkbox", "Opt in")?;
    eval_js_value(
        driver,
        r#"events.length = 0;
        document.body.insertAdjacentHTML("beforeend",
        '<div id="overlay" style="position:fixed;inset:0;z-index:10"></div>');"#,
    )
    .await?;
    for action in [
        ActKind::DoubleClick {
            handle: button.clone(),
        },
        ActKind::Check { handle: checkbox },
    ] {
        assert!(
            form_act(driver, hand, vec![action])
                .await
                .is_err_and(|err| err.to_string().contains("does not receive pointer events"))
        );
    }
    eval_js_value(
        driver,
        "overlay.remove(); document.getElementById('apply-btn').disabled = true",
    )
    .await?;
    assert!(
        form_act(
            driver,
            hand,
            vec![ActKind::DoubleClick {
                handle: button.clone()
            }]
        )
        .await
        .is_err_and(|err| err.to_string().contains("disabled"))
    );
    assert_eq!(
        eval_js_value(
            driver,
            "events.filter(e => e[1] === 'click' || e[1] === 'dblclick')"
        )
        .await?,
        json!([]),
    );
    eval_js_value(
        driver,
        "document.getElementById('apply-btn').disabled = false",
    )
    .await?;
    form_act(driver, hand, vec![ActKind::DoubleClick { handle: button }]).await?;
    assert_eq!(
        eval_js_value(
            driver,
            "events.filter(e => e[0] === 'button' && e[1] === 'dblclick')"
        )
        .await?,
        json!([["button", "dblclick", 2, true]]),
    );
    Ok(())
}

#[tokio::test]
async fn real_chromium_native_form_actions() -> TestResult {
    let ChromeResolution::Found(chrome_bin) = resolve_chrome_for_test()? else {
        eprintln!("SKIP real_chromium_native_form_actions: no Chrome/Chromium binary found");
        return Ok(());
    };
    let server = FixtureServerGuard::start().await?;
    let mut chrome = ChromeProcessGuard::spawn(&chrome_bin)?;
    let driver = ChromiumCdpDriver::connect(poll_page_ws_debugger_url(&mut chrome).await?).await?;
    let fixture_url = format!("{}form-actions", server.base_url());
    driver.navigate(&fixture_url).await?;
    wait_for_page_load_complete(&driver, &fixture_url).await?;
    let hand = HandId::new("h1");
    let snapshot = driver.snapshot(&hand, &SnapshotRequest::default()).await?;

    verify_form_text_actions(&driver, &hand, &snapshot).await?;
    verify_native_click_targeting(&driver, &hand, &snapshot).await?;
    verify_form_pointer_actions(&driver, &hand, &snapshot).await?;
    verify_blocked_form_pointer_targets(&driver, &hand, &snapshot).await?;
    verify_invalid_form_targets(&driver, &hand, &snapshot).await?;
    verify_form_input_types_and_frame(&driver, &hand).await?;
    select::verify_option_targeting(&driver, &hand).await?;
    driver.close().await?;
    Ok(())
}

#[test]
fn target_filter_selects_only_non_devtools_page_targets() {
    let targets = vec![
        json!({
            "type": "service_worker",
            "url": "http://127.0.0.1:8080/sw.js",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/target/sw-1"
        }),
        json!({
            "type": "page",
            "url": "devtools://devtools/bundled/inspector.html",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/devtools-1"
        }),
        json!({
            "type": "page",
            "url": "about:blank",
            "webSocketDebuggerUrl": ""
        }),
        json!({
            "type": "page",
            "url": "about:blank",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/REAL-1"
        }),
    ];

    assert_eq!(
        extract_page_ws_url_from_targets(&targets).as_deref(),
        Some("ws://127.0.0.1:9222/devtools/page/REAL-1")
    );

    let without_page = vec![json!({
        "type": "browser",
        "url": "",
        "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/browser/B1"
    })];
    assert_eq!(extract_page_ws_url_from_targets(&without_page), None);
}

#[test]
fn chrome_resolution_skips_when_optional_and_fails_when_required() -> TestResult {
    let nonexistent = PathBuf::from("/nonexistent/sahasra/chrome-binary-missing");
    let optional = resolve_chrome_or_skip_with(
        None,
        std::slice::from_ref(&nonexistent),
        Some(OsStr::new("")),
        false,
    )?;
    assert_eq!(optional, ChromeResolution::Skip);

    let required = resolve_chrome_or_skip_with(
        None,
        std::slice::from_ref(&nonexistent),
        Some(OsStr::new("")),
        true,
    );
    assert!(
        required.is_err(),
        "missing Chrome must return Err when required=true"
    );
    Ok(())
}

#[test]
fn chrome_launch_args_include_hygiene_and_linux_ci_sandbox_flags() {
    let dir = Path::new("/tmp/sahasra-test-profile");
    let mac_args = build_chrome_args(9222, dir, false, true);
    assert!(mac_args.iter().any(|a| a == "--headless=new"));
    assert!(
        mac_args
            .iter()
            .any(|a| a == "--disable-backgrounding-occluded-windows")
    );
    assert!(
        mac_args
            .iter()
            .any(|a| a == "--disable-component-extensions-with-background-pages")
    );
    assert!(mac_args.iter().any(|a| a == "--use-mock-keychain"));
    assert!(!mac_args.iter().any(|a| a == "--disable-dev-shm-usage"));
    assert!(!mac_args.iter().any(|a| a == "--no-sandbox"));

    let linux_local = build_chrome_args(9222, dir, true, false);
    assert!(linux_local.iter().any(|a| a == "--disable-dev-shm-usage"));
    assert!(linux_local.iter().any(|a| a == "--disable-gpu"));
    assert!(!linux_local.iter().any(|a| a == "--no-sandbox"));

    let linux_ci = build_chrome_args(9222, dir, true, true);
    assert!(linux_ci.iter().any(|a| a == "--disable-dev-shm-usage"));
    assert!(linux_ci.iter().any(|a| a == "--disable-gpu"));
    assert!(linux_ci.iter().any(|a| a == "--no-sandbox"));
    assert!(linux_ci.iter().any(|a| a == "--disable-setuid-sandbox"));
    assert_eq!(linux_ci.last().map(String::as_str), Some("about:blank"));
}
