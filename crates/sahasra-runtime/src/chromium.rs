//! Chromium/Chrome binary discovery, supervised process lifecycle management,
//! and pluggable [`DriverFactory`] implementations for real CDP and deterministic mock testing.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::{EnclaveConfig, HandId, SahasraError, SahasraResult};
use sahasra_net::chromium_network_args;
use sahasra_proto::{
    BrowserDriver, ChromiumCdpDriver, DriverCapabilities, MockBrowserDriver, MockPage,
    discover_ws_debugger_url,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

/// Environment variable overriding automatic Chromium/Chrome discovery.
pub const SAHASRA_CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";

/// Default timeout waiting for Chromium to emit its DevTools WebSocket debugger URL.
pub const DEFAULT_CHROMIUM_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

/// Conservative default RAM estimate (in MiB) for a newly launched Chromium Hand
/// before OS RSS sampling is available.
pub const DEFAULT_ESTIMATED_HAND_RSS_MB: u64 = 160;

const DEVTOOLS_LISTENING_PREFIX: &str = "DevTools listening on ";
const PAGE_DISCOVERY_ATTEMPTS: usize = 15;
const PAGE_DISCOVERY_BACKOFF: Duration = Duration::from_millis(100);
const PROCESS_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

const PATH_BINARY_CANDIDATES: &[&str] = &[
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "chrome",
];

/// Discovers a local Chromium or Google Chrome executable.
///
/// Precedence order:
/// 1. Explicit `configured` path or binary name (e.g. from `config.toml`'s `chromium_bin`).
/// 2. `SAHASRA_CHROMIUM_BIN` environment variable.
/// 3. Standard platform installation paths (macOS `/Applications/...`, Linux `/usr/bin/...`).
/// 4. `PATH` lookup across standard Chromium/Chrome binary names.
///
/// Returns [`SahasraError::BrowserNotFound`] if an explicit override does not exist or no
/// candidate executable is available on the host.
pub fn discover_chromium_binary(configured: Option<&str>) -> SahasraResult<PathBuf> {
    let env_override = std::env::var(SAHASRA_CHROMIUM_BIN_ENV).ok();
    let standard_paths = default_standard_chromium_paths();
    let path_env = std::env::var_os("PATH");

    discover_chromium_binary_from(
        configured,
        env_override.as_deref(),
        &standard_paths,
        path_env.as_deref(),
    )
}

fn discover_chromium_binary_from(
    configured: Option<&str>,
    env_override: Option<&str>,
    standard_paths: &[PathBuf],
    path_env: Option<&OsStr>,
) -> SahasraResult<PathBuf> {
    if let Some(raw) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_explicit_binary(raw, path_env, "configured `chromium_bin`");
    }

    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_explicit_binary(raw, path_env, SAHASRA_CHROMIUM_BIN_ENV);
    }

    for candidate in standard_paths {
        if is_executable_file(candidate) {
            return Ok(candidate.clone());
        }
    }

    if let Some(path_var) = path_env {
        for name in PATH_BINARY_CANDIDATES {
            if let Some(found) = lookup_in_path(name, path_var) {
                return Ok(found);
            }
        }
    }

    Err(SahasraError::BrowserNotFound(
        "no Chromium or Google Chrome binary found in standard install paths or PATH".to_owned(),
    ))
}

fn resolve_explicit_binary(
    raw: &str,
    path_env: Option<&OsStr>,
    source_label: &str,
) -> SahasraResult<PathBuf> {
    let candidate = PathBuf::from(raw);
    if is_executable_file(&candidate) {
        return Ok(candidate);
    }

    // Allow a bare command name (e.g. `google-chrome`) to resolve through PATH.
    if candidate.components().count() == 1
        && let Some(path_var) = path_env
        && let Some(found) = lookup_in_path(raw, path_var)
    {
        return Ok(found);
    }

    Err(SahasraError::BrowserNotFound(format!(
        "{source_label} `{raw}` does not exist or is not executable"
    )))
}

fn lookup_in_path(binary_name: &str, path_env: &OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(binary_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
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

fn default_standard_chromium_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut paths = vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from(
                "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
            ),
            PathBuf::from("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            let user_apps = PathBuf::from(home).join("Applications");
            paths.push(user_apps.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
            paths.push(user_apps.join("Chromium.app/Contents/MacOS/Chromium"));
        }
        paths
    }

    #[cfg(target_os = "linux")]
    {
        vec![
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/usr/bin/chromium-browser"),
            PathBuf::from("/usr/bin/google-chrome"),
            PathBuf::from("/usr/bin/google-chrome-stable"),
            PathBuf::from("/usr/local/bin/chromium"),
            PathBuf::from("/usr/local/bin/google-chrome"),
            PathBuf::from("/snap/bin/chromium"),
        ]
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Launch specification for spawning an isolated Chromium/Chrome browser process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumLaunchSpec {
    pub profile_dir: PathBuf,
    pub headless: bool,
    pub network_args: Vec<String>,
    pub extra_args: Vec<String>,
    pub initial_url: Option<String>,
}

impl ChromiumLaunchSpec {
    /// Creates a default headless [`ChromiumLaunchSpec`] targeting `profile_dir`.
    pub const fn new(profile_dir: PathBuf) -> Self {
        Self {
            profile_dir,
            headless: true,
            network_args: Vec::new(),
            extra_args: Vec::new(),
            initial_url: None,
        }
    }
}

/// Builds deterministic Chromium CLI flags from [`ChromiumLaunchSpec`].
///
/// Always binds CDP exclusively to loopback on an ephemeral port (`--remote-debugging-port=0`),
/// isolates the Enclave profile via `--user-data-dir`, disables first-run prompts, and appends
/// `--headless=new` when `spec.headless` is `true`.
pub fn build_chromium_args(spec: &ChromiumLaunchSpec) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-port=0".to_owned(),
        "--remote-debugging-address=127.0.0.1".to_owned(),
        format!("--user-data-dir={}", spec.profile_dir.display()),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-background-networking".to_owned(),
        "--disable-sync".to_owned(),
        "--disable-default-apps".to_owned(),
        "--metrics-recording-only".to_owned(),
    ];

    if spec.headless {
        args.push("--headless=new".to_owned());
    }

    args.extend(spec.network_args.iter().cloned());
    args.extend(spec.extra_args.iter().cloned());

    if let Some(url) = spec
        .initial_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(url.to_owned());
    }

    args
}

/// Supervised Chromium child process with `kill_on_drop(true)` and zero-orphan cleanup.
pub struct ManagedChromiumProcess {
    pid: Option<u32>,
    ws_debugger_url: String,
    profile_dir: PathBuf,
    child: Mutex<Option<Child>>,
    stderr_drain: Mutex<Option<JoinHandle<()>>>,
    terminated: AtomicBool,
}

impl fmt::Debug for ManagedChromiumProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedChromiumProcess")
            .field("pid", &self.pid)
            .field("ws_debugger_url", &self.ws_debugger_url)
            .field("profile_dir", &self.profile_dir)
            .field("terminated", &self.terminated.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl Drop for ManagedChromiumProcess {
    fn drop(&mut self) {
        self.terminated.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.stderr_drain.try_lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
        if let Ok(mut guard) = self.child.try_lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.start_kill();
        }
    }
}

impl ManagedChromiumProcess {
    /// Spawns Chromium using `binary` and `spec`, waiting up to `startup_timeout` for its
    /// DevTools WebSocket debugger URL to appear on stderr.
    pub async fn spawn(
        binary: &Path,
        spec: &ChromiumLaunchSpec,
        startup_timeout: Duration,
    ) -> SahasraResult<Self> {
        let mut cmd = Command::new(binary);
        cmd.args(build_chromium_args(spec))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        Self::spawn_command(cmd, spec.profile_dir.clone(), startup_timeout).await
    }

    /// Spawns a preconfigured [`Command`] (with `kill_on_drop(true)` enforced) and waits for
    /// a `DevTools listening on ws://...` line on stderr.
    pub async fn spawn_command(
        mut cmd: Command,
        profile_dir: PathBuf,
        startup_timeout: Duration,
    ) -> SahasraResult<Self> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            SahasraError::ProtocolError(format!("failed to spawn browser process: {err}"))
        })?;
        let pid = child.id();

        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill().await;
            return Err(SahasraError::ProtocolError(
                "spawned browser process did not expose stderr pipe".to_owned(),
            ));
        };

        let mut reader = BufReader::new(stderr);
        let ws_result =
            tokio::time::timeout(startup_timeout, read_devtools_ws_url(&mut reader)).await;

        let ws_debugger_url = match ws_result {
            Ok(Ok(ws_url)) => ws_url,
            Ok(Err(err)) => {
                let _ = child.kill().await;
                return Err(err);
            }
            Err(_) => {
                let _ = child.kill().await;
                return Err(SahasraError::ProtocolError(format!(
                    "timed out waiting {}ms for Chromium DevTools endpoint",
                    startup_timeout.as_millis()
                )));
            }
        };

        // Continue draining stderr in the background so the child process never blocks on a full pipe.
        let stderr_drain = tokio::spawn(async move {
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        debug!(
            pid = ?pid,
            ws_url = %ws_debugger_url,
            profile_dir = %profile_dir.display(),
            "spawned supervised Chromium process"
        );

        Ok(Self {
            pid,
            ws_debugger_url,
            profile_dir,
            child: Mutex::new(Some(child)),
            stderr_drain: Mutex::new(Some(stderr_drain)),
            terminated: AtomicBool::new(false),
        })
    }

    /// Returns the OS process identifier of the spawned browser process, if known.
    pub const fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Returns the DevTools WebSocket debugger URL advertised by the spawned process.
    pub fn ws_debugger_url(&self) -> &str {
        &self.ws_debugger_url
    }

    /// Returns the `--user-data-dir` profile directory bound to this process.
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// Derives the local HTTP debugging endpoint (`http://host:port`) from `ws_debugger_url`.
    pub fn http_debug_endpoint(&self) -> Option<String> {
        ws_url_to_http_base(&self.ws_debugger_url)
    }

    /// Returns `true` if [`Self::terminate`] has already completed.
    pub fn is_terminated(&self) -> bool {
        self.terminated.load(Ordering::SeqCst)
    }

    /// Terminates the supervised child process and reaps its exit status to prevent zombies/orphans.
    pub async fn terminate(&self) -> SahasraResult<()> {
        self.terminated.store(true, Ordering::SeqCst);

        if let Some(drain) = self.stderr_drain.lock().await.take() {
            drain.abort();
        }

        let Some(mut child) = self.child.lock().await.take() else {
            return Ok(());
        };

        if let Ok(Some(_status)) = child.try_wait() {
            return Ok(());
        }

        match tokio::time::timeout(PROCESS_WAIT_TIMEOUT, child.kill()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::InvalidInput => Ok(()),
            Ok(Err(err)) => Err(SahasraError::Internal(format!(
                "failed to terminate browser process (pid {:?}): {err}",
                self.pid
            ))),
            Err(_) => {
                let _ = child.start_kill();
                Err(SahasraError::Internal(format!(
                    "timed out waiting for browser process (pid {:?}) to exit",
                    self.pid
                )))
            }
        }
    }
}

async fn read_devtools_ws_url<R>(reader: &mut BufReader<R>) -> SahasraResult<String>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut line = String::new();
    let mut recent_lines = Vec::new();

    loop {
        line.clear();
        let bytes = reader.read_line(&mut line).await.map_err(|err| {
            SahasraError::ProtocolError(format!("error reading Chromium stderr: {err}"))
        })?;
        if bytes == 0 {
            let tail = if recent_lines.is_empty() {
                "no stderr output".to_owned()
            } else {
                recent_lines.join(" | ")
            };
            return Err(SahasraError::ProtocolError(format!(
                "browser process exited before emitting DevTools WebSocket URL ({tail})"
            )));
        }

        let trimmed = line.trim();
        if let Some(ws_url) = parse_devtools_listening_line(trimmed) {
            return Ok(ws_url);
        }

        if !trimmed.is_empty() {
            if recent_lines.len() >= 8 {
                recent_lines.remove(0);
            }
            recent_lines.push(trimmed.to_owned());
        }
    }
}

fn parse_devtools_listening_line(line: &str) -> Option<String> {
    let idx = line.find(DEVTOOLS_LISTENING_PREFIX)?;
    let rest = line[idx + DEVTOOLS_LISTENING_PREFIX.len()..].trim();
    let ws = rest.split_whitespace().next()?;
    if ws.starts_with("ws://") || ws.starts_with("wss://") {
        Some(ws.to_owned())
    } else {
        None
    }
}

fn ws_url_to_http_base(ws_url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(r) = ws_url.strip_prefix("ws://") {
        ("http://", r)
    } else if let Some(r) = ws_url.strip_prefix("wss://") {
        ("https://", r)
    } else {
        return None;
    };

    let authority = rest.split('/').next().filter(|a| !a.is_empty())?;
    Some(format!("{scheme}{authority}"))
}

/// Result returned by [`DriverFactory::launch`] pairing the active [`BrowserDriver`]
/// with its optional supervised OS process.
#[derive(Debug)]
pub struct LaunchedDriver {
    pub driver: Arc<dyn BrowserDriver>,
    pub pid: Option<u32>,
    pub process: Option<ManagedChromiumProcess>,
}

/// Pluggable async factory responsible for spawning and connecting a [`BrowserDriver`]
/// for a managed Hand.
#[async_trait]
pub trait DriverFactory: Send + Sync + fmt::Debug {
    /// Launches a fresh browser driver bound to `enclave`, `profile_dir`, and optional `proxy_addr`.
    async fn launch(
        &self,
        hand_id: &HandId,
        enclave: &EnclaveConfig,
        profile_dir: &Path,
        proxy_addr: Option<SocketAddr>,
    ) -> SahasraResult<LaunchedDriver>;

    /// Estimated RAM footprint (in MiB) used by RAM admission control and fallback RSS accounting
    /// when OS PID sampling is unavailable (e.g. for mock drivers).
    fn estimated_hand_rss_mb(&self) -> u64 {
        DEFAULT_ESTIMATED_HAND_RSS_MB
    }
}

/// Production [`DriverFactory`] launching real Chromium/Chrome processes via native CDP.
#[derive(Debug, Clone)]
pub struct ChromiumDriverFactory {
    configured_bin: Option<String>,
    headless: bool,
    extra_args: Vec<String>,
    startup_timeout: Duration,
    estimated_rss_mb: u64,
}

impl Default for ChromiumDriverFactory {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ChromiumDriverFactory {
    /// Creates a new [`ChromiumDriverFactory`] with an optional explicit binary override.
    pub const fn new(configured_bin: Option<String>) -> Self {
        Self {
            configured_bin,
            headless: true,
            extra_args: Vec::new(),
            startup_timeout: DEFAULT_CHROMIUM_STARTUP_TIMEOUT,
            estimated_rss_mb: DEFAULT_ESTIMATED_HAND_RSS_MB,
        }
    }

    /// Configures whether Chromium launches in `--headless=new` mode (default: `true`).
    pub const fn with_headless(mut self, headless: bool) -> Self {
        self.headless = headless;
        self
    }

    /// Appends additional Chromium CLI flags passed on every launch.
    pub fn with_extra_args(mut self, extra_args: Vec<String>) -> Self {
        self.extra_args = extra_args;
        self
    }

    /// Overrides the startup timeout waiting for Chromium's DevTools endpoint.
    pub const fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Overrides the estimated RAM footprint (in MiB) reported for admission control.
    pub const fn with_estimated_rss_mb(mut self, estimated_rss_mb: u64) -> Self {
        self.estimated_rss_mb = estimated_rss_mb;
        self
    }
}

#[async_trait]
impl DriverFactory for ChromiumDriverFactory {
    async fn launch(
        &self,
        hand_id: &HandId,
        enclave: &EnclaveConfig,
        profile_dir: &Path,
        proxy_addr: Option<SocketAddr>,
    ) -> SahasraResult<LaunchedDriver> {
        let binary = discover_chromium_binary(self.configured_bin.as_deref())?;
        let network_args = chromium_network_args(&enclave.network, proxy_addr);
        let spec = ChromiumLaunchSpec {
            profile_dir: profile_dir.to_path_buf(),
            headless: self.headless,
            network_args,
            extra_args: self.extra_args.clone(),
            initial_url: None,
        };

        let process = ManagedChromiumProcess::spawn(&binary, &spec, self.startup_timeout).await?;

        let target_ws_url = if let Some(http_base) = process.http_debug_endpoint() {
            discover_page_ws_with_retry(&http_base)
                .await
                .unwrap_or_else(|err| {
                    warn!(
                        hand_id = %hand_id,
                        error = %err,
                        "page target discovery fell back to browser debugger URL"
                    );
                    process.ws_debugger_url().to_owned()
                })
        } else {
            process.ws_debugger_url().to_owned()
        };

        let driver = match ChromiumCdpDriver::connect(&target_ws_url).await {
            Ok(driver) => driver,
            Err(err) => {
                let _ = process.terminate().await;
                return Err(err);
            }
        };

        let pid = process.pid();
        Ok(LaunchedDriver {
            driver: Arc::new(driver),
            pid,
            process: Some(process),
        })
    }

    fn estimated_hand_rss_mb(&self) -> u64 {
        self.estimated_rss_mb
    }
}

async fn discover_page_ws_with_retry(http_base: &str) -> SahasraResult<String> {
    let mut last_err = None;
    for attempt in 0..PAGE_DISCOVERY_ATTEMPTS {
        match discover_ws_debugger_url(http_base).await {
            Ok(url) => return Ok(url),
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < PAGE_DISCOVERY_ATTEMPTS {
                    tokio::time::sleep(PAGE_DISCOVERY_BACKOFF).await;
                }
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        SahasraError::ProtocolError("failed to discover CDP page WebSocket target".to_owned())
    }))
}

/// Deterministic in-memory [`DriverFactory`] backed by [`MockBrowserDriver`] for fast
/// headless unit and integration tests without requiring a local Chromium installation.
#[derive(Debug)]
pub struct MockDriverFactory {
    initial_rss_mb: u64,
    capabilities: DriverCapabilities,
    pages: Vec<MockPage>,
    launch_count: AtomicUsize,
    launched_drivers: RwLock<HashMap<HandId, Arc<MockBrowserDriver>>>,
}

impl Default for MockDriverFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl MockDriverFactory {
    /// Creates a new [`MockDriverFactory`] advertising Chromium capabilities and default RSS.
    pub fn new() -> Self {
        Self {
            initial_rss_mb: DEFAULT_ESTIMATED_HAND_RSS_MB,
            capabilities: DriverCapabilities::chromium(),
            pages: Vec::new(),
            launch_count: AtomicUsize::new(0),
            launched_drivers: RwLock::new(HashMap::new()),
        }
    }

    /// Configures the simulated initial RSS (in MiB) assigned to launched mock Hands.
    pub const fn with_initial_rss_mb(mut self, rss_mb: u64) -> Self {
        self.initial_rss_mb = rss_mb;
        self
    }

    /// Overrides the [`DriverCapabilities`] advertised by spawned [`MockBrowserDriver`]s.
    pub fn with_capabilities(mut self, capabilities: DriverCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Registers a [`MockPage`] fixture automatically seeded onto every launched driver.
    pub fn with_page(mut self, page: MockPage) -> Self {
        self.pages.push(page);
        self
    }

    /// Registers multiple [`MockPage`] fixtures automatically seeded onto every launched driver.
    pub fn with_pages(mut self, pages: impl IntoIterator<Item = MockPage>) -> Self {
        self.pages.extend(pages);
        self
    }

    /// Returns the total number of driver launches performed by this factory.
    pub fn launch_count(&self) -> usize {
        self.launch_count.load(Ordering::SeqCst)
    }

    /// Returns the most recently launched [`MockBrowserDriver`] instance for `hand_id`, if any.
    pub async fn driver_for(&self, hand_id: &HandId) -> Option<Arc<MockBrowserDriver>> {
        self.launched_drivers.read().await.get(hand_id).cloned()
    }
}

#[async_trait]
impl DriverFactory for MockDriverFactory {
    async fn launch(
        &self,
        hand_id: &HandId,
        _enclave: &EnclaveConfig,
        _profile_dir: &Path,
        _proxy_addr: Option<SocketAddr>,
    ) -> SahasraResult<LaunchedDriver> {
        let mut driver = MockBrowserDriver::with_capabilities(self.capabilities.clone());
        for page in &self.pages {
            driver = driver.with_page(page.clone());
        }

        let mock = Arc::new(driver);
        self.launch_count.fetch_add(1, Ordering::SeqCst);
        self.launched_drivers
            .write()
            .await
            .insert(hand_id.clone(), Arc::clone(&mock));

        Ok(LaunchedDriver {
            driver: mock,
            pid: None,
            process: None,
        })
    }

    fn estimated_hand_rss_mb(&self) -> u64 {
        self.initial_rss_mb
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::ffi::OsString;

    use sahasra_core::ErrorCode;
    use tempfile::TempDir;

    use super::*;

    fn create_fake_executable(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        path
    }

    #[test]
    fn build_chromium_args_includes_required_flags_network_extra_and_url() {
        let spec = ChromiumLaunchSpec {
            profile_dir: PathBuf::from("/tmp/sahasra/enclaves/qa/profile"),
            headless: true,
            network_args: vec!["--proxy-server=http://127.0.0.1:41000".to_owned()],
            extra_args: vec!["--window-size=1280,800".to_owned()],
            initial_url: Some("https://example.com".to_owned()),
        };

        let args = build_chromium_args(&spec);
        assert!(args.contains(&"--remote-debugging-port=0".to_owned()));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_owned()));
        assert!(args.contains(&"--user-data-dir=/tmp/sahasra/enclaves/qa/profile".to_owned()));
        assert!(args.contains(&"--no-first-run".to_owned()));
        assert!(args.contains(&"--no-default-browser-check".to_owned()));
        assert!(args.contains(&"--headless=new".to_owned()));
        assert!(args.contains(&"--proxy-server=http://127.0.0.1:41000".to_owned()));
        assert!(args.contains(&"--window-size=1280,800".to_owned()));
        assert_eq!(args.last().map(String::as_str), Some("https://example.com"));

        // Headed mode omits --headless=new
        let headed = ChromiumLaunchSpec {
            headless: false,
            initial_url: None,
            ..spec
        };
        let headed_args = build_chromium_args(&headed);
        assert!(!headed_args.contains(&"--headless=new".to_owned()));
    }

    #[test]
    fn discover_chromium_binary_precedence_and_missing_binary_errors() {
        let tmp = TempDir::new().unwrap();
        let configured_bin = create_fake_executable(tmp.path(), "custom-chrome");
        let env_bin = create_fake_executable(tmp.path(), "env-chrome");
        let std_bin = create_fake_executable(tmp.path(), "std-chrome");
        let path_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&path_dir).unwrap();
        let path_bin = create_fake_executable(&path_dir, "chromium");
        let path_env = OsString::from(&path_dir);

        // 1. Explicit configured overrides everything
        let found = discover_chromium_binary_from(
            Some(configured_bin.to_str().unwrap()),
            Some(env_bin.to_str().unwrap()),
            std::slice::from_ref(&std_bin),
            Some(&path_env),
        )
        .unwrap();
        assert_eq!(found, configured_bin);

        // 2. SAHASRA_CHROMIUM_BIN overrides standard paths & PATH
        let found_env = discover_chromium_binary_from(
            None,
            Some(env_bin.to_str().unwrap()),
            std::slice::from_ref(&std_bin),
            Some(&path_env),
        )
        .unwrap();
        assert_eq!(found_env, env_bin);

        // 3. Standard paths take precedence over PATH
        let found_std = discover_chromium_binary_from(
            None,
            None,
            std::slice::from_ref(&std_bin),
            Some(&path_env),
        )
        .unwrap();
        assert_eq!(found_std, std_bin);

        // 4. Falls back to PATH
        let found_path = discover_chromium_binary_from(None, None, &[], Some(&path_env)).unwrap();
        assert_eq!(found_path, path_bin);

        // 5. Explicit nonexistent configured binary returns BrowserNotFound
        let missing_cfg =
            discover_chromium_binary(Some("/nonexistent/sahasra-missing-chromium-binary"))
                .unwrap_err();
        assert_eq!(missing_cfg.code(), ErrorCode::BrowserNotFound);

        // 6. Missing everywhere returns BrowserNotFound
        let missing_all = discover_chromium_binary_from(None, None, &[], None).unwrap_err();
        assert_eq!(missing_all.code(), ErrorCode::BrowserNotFound);
    }

    #[test]
    fn parses_devtools_listening_line_and_http_endpoint() {
        let ws = parse_devtools_listening_line(
            "[1201/180000.123:INFO] DevTools listening on ws://127.0.0.1:51234/devtools/browser/abc-123",
        )
        .unwrap();
        assert_eq!(ws, "ws://127.0.0.1:51234/devtools/browser/abc-123");
        assert_eq!(
            ws_url_to_http_base(&ws).as_deref(),
            Some("http://127.0.0.1:51234")
        );
        assert_eq!(parse_devtools_listening_line("unrelated stderr line"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_chromium_process_parses_ws_url_and_terminates_cleanly() {
        let tmp = TempDir::new().unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(
            "echo 'DevTools listening on ws://127.0.0.1:59999/devtools/browser/test-id' >&2; sleep 30",
        );

        let proc = ManagedChromiumProcess::spawn_command(
            cmd,
            tmp.path().to_path_buf(),
            Duration::from_secs(5),
        )
        .await
        .unwrap();

        assert!(proc.pid().is_some());
        assert_eq!(
            proc.ws_debugger_url(),
            "ws://127.0.0.1:59999/devtools/browser/test-id"
        );
        assert_eq!(
            proc.http_debug_endpoint().as_deref(),
            Some("http://127.0.0.1:59999")
        );
        assert!(!proc.is_terminated());

        proc.terminate().await.unwrap();
        assert!(proc.is_terminated());
        // Idempotent second terminate call
        proc.terminate().await.unwrap();
    }
}
