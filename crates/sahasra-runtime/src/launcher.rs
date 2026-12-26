//! Managed Chromium process launch specification, Tokio process launcher, and deterministic fake launcher.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::{BrowserEngine, HandId, SahasraError, SahasraResult};
use sahasra_proto::LITE_CHROMIUM_PROFILE_FLAGS;
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as TokioMutex, Notify};
use tracing::debug;
#[cfg(unix)]
use tracing::warn;

const DEFAULT_GRACE_SHUTDOWN_SECS: u64 = 3;
const FAKE_INITIAL_PID: u32 = 40_000;
const DEFAULT_FAKE_CDP_PORT: u16 = 9222;

/// Declarative process launch specification for a single browser-backed Hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLaunchSpec {
    pub hand_id: HandId,
    pub binary: PathBuf,
    pub user_data_dir: PathBuf,
    pub initial_url: Option<String>,
    pub headless: bool,
    pub remote_debugging_port: u16,
    pub extra_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub grace_shutdown_timeout: Duration,
    /// Target browser engine backing this launch specification.
    pub engine: BrowserEngine,
    /// Enables `R-11` Lite Profile Chromium resource-reduction flags when `engine == Chromium`.
    pub lite_profile: bool,
}

impl BrowserLaunchSpec {
    /// Constructs a [`BrowserLaunchSpec`] with safe headless Chromium defaults.
    pub fn new(hand_id: HandId, binary: PathBuf, user_data_dir: PathBuf) -> Self {
        Self {
            hand_id,
            binary,
            user_data_dir,
            initial_url: None,
            headless: true,
            remote_debugging_port: 0,
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            grace_shutdown_timeout: Duration::from_secs(DEFAULT_GRACE_SHUTDOWN_SECS),
            engine: BrowserEngine::Chromium,
            lite_profile: false,
        }
    }

    /// Configures the target [`BrowserEngine`] and whether `R-11` Lite Chromium flags apply.
    pub const fn with_engine(mut self, engine: BrowserEngine, lite_profile: bool) -> Self {
        self.engine = engine;
        self.lite_profile = lite_profile;
        self
    }

    /// Builds the ordered Chromium CLI argument list from this launch specification.
    /// Set `SAHASRA_CHROMIUM_ALLOW_OCCLUSION=1` to restore Chromium's default
    /// scheduling for occluded windows of managed Full headless processes.
    pub fn build_args(&self) -> Vec<String> {
        let mut args = Vec::with_capacity(self.extra_args.len() + 8);
        args.push(format!("--user-data-dir={}", self.user_data_dir.display()));
        args.push(format!(
            "--remote-debugging-port={}",
            self.remote_debugging_port
        ));
        args.push("--no-first-run".to_owned());
        args.push("--no-default-browser-check".to_owned());
        args.push("--disable-background-networking".to_owned());
        if self.headless {
            args.push("--headless=new".to_owned());
            if self.engine == BrowserEngine::Chromium && !self.lite_profile {
                const OPT_OUT: &str = "SAHASRA_CHROMIUM_ALLOW_OCCLUSION";
                const FLAG: &str = "--disable-backgrounding-occluded-windows";
                let allow_occlusion = self.env.get(OPT_OUT).map_or_else(
                    || std::env::var(OPT_OUT).as_deref() == Ok("1"),
                    |value| value == "1",
                );
                if !allow_occlusion && !self.extra_args.iter().any(|arg| arg == FLAG) {
                    args.push(FLAG.to_owned());
                }
            }
        }
        args.extend_from_slice(&self.extra_args);
        if let Some(url) = &self.initial_url {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                args.push(trimmed.to_owned());
            }
        }
        args
    }

    /// Builds engine-specific CLI arguments for [`Self::engine`] and [`Self::lite_profile`].
    ///
    /// - Full `Chromium` and `Camoufox` delegate directly to [`Self::build_args`].
    /// - Lite Profile `Chromium` appends [`LITE_CHROMIUM_PROFILE_FLAGS`] for `R-11` Eco fallback.
    /// - `Obscura`, `Moli`, and out-of-process BYOB `Lightpanda` emit their native CLI flags
    ///   (and `Lightpanda` strictly avoids Chromium-only flags such as `--user-data-dir` or
    ///   `--headless=new`).
    pub fn build_args_for_engine(&self) -> Vec<String> {
        match self.engine {
            BrowserEngine::Chromium => {
                if !self.lite_profile {
                    return self.build_args();
                }
                let mut args = Vec::with_capacity(
                    self.extra_args.len() + LITE_CHROMIUM_PROFILE_FLAGS.len() + 7,
                );
                args.push(format!("--user-data-dir={}", self.user_data_dir.display()));
                args.push(format!(
                    "--remote-debugging-port={}",
                    self.remote_debugging_port
                ));
                args.push("--no-first-run".to_owned());
                args.push("--no-default-browser-check".to_owned());
                args.push("--disable-background-networking".to_owned());
                for flag in LITE_CHROMIUM_PROFILE_FLAGS {
                    args.push((*flag).to_owned());
                }
                if self.headless {
                    args.push("--headless=new".to_owned());
                }
                args.extend_from_slice(&self.extra_args);
                if let Some(url) = &self.initial_url {
                    let trimmed = url.trim();
                    if !trimmed.is_empty() {
                        args.push(trimmed.to_owned());
                    }
                }
                args
            }
            BrowserEngine::Obscura => {
                let mut args = Vec::with_capacity(self.extra_args.len() + 7);
                args.push("serve".to_owned());
                args.push("--host".to_owned());
                args.push("127.0.0.1".to_owned());
                args.push("--port".to_owned());
                args.push(self.remote_debugging_port.to_string());
                args.push("--user-data-dir".to_owned());
                args.push(self.user_data_dir.display().to_string());
                args.extend_from_slice(&self.extra_args);
                args
            }
            BrowserEngine::Moli => {
                let mut args = Vec::with_capacity(self.extra_args.len() + 3);
                if self.headless {
                    args.push("--headless".to_owned());
                }
                args.push(format!(
                    "--remote-debugging-port={}",
                    self.remote_debugging_port
                ));
                args.push(format!("--user-data-dir={}", self.user_data_dir.display()));
                args.extend_from_slice(&self.extra_args);
                args
            }
            BrowserEngine::Lightpanda => vec![
                "serve".to_owned(),
                "--host".to_owned(),
                "127.0.0.1".to_owned(),
                "--port".to_owned(),
                self.remote_debugging_port.to_string(),
            ],
            BrowserEngine::Camoufox => self.build_args(),
            BrowserEngine::NativeHttpEco => Vec::new(),
        }
    }
}

/// Structured exit status captured when a managed browser process exits or is terminated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessExitStatus {
    pub code: Option<i32>,
    pub terminated_gracefully: bool,
    pub forced_kill: bool,
    pub summary: String,
}

/// Live handle to a spawned browser engine child process.
#[async_trait]
pub trait ManagedBrowserProcess: Send + Sync + std::fmt::Debug {
    /// Returns the OS (or deterministic fake) process ID.
    fn pid(&self) -> u32;

    /// Returns the CDP endpoint URL if known at launch time.
    fn cdp_endpoint(&self) -> Option<&str>;

    /// Performs a non-blocking poll to detect unexpected crashes or exits.
    async fn try_check_exit(&self) -> SahasraResult<Option<ProcessExitStatus>>;

    /// Awaits process termination and returns its final [`ProcessExitStatus`].
    async fn wait_for_exit(&self) -> SahasraResult<ProcessExitStatus>;

    /// Idempotently requests graceful termination, falling back to force-kill after `grace_timeout`.
    async fn terminate(&self, grace_timeout: Duration) -> SahasraResult<ProcessExitStatus>;
}

/// Abstraction for launching browser engine processes (real Tokio processes or deterministic fakes).
#[async_trait]
pub trait ProcessLauncher: Send + Sync + std::fmt::Debug {
    /// Spawns a new managed browser process described by `spec`.
    async fn launch(
        &self,
        spec: &BrowserLaunchSpec,
    ) -> SahasraResult<Box<dyn ManagedBrowserProcess>>;
}

/// Production [`ProcessLauncher`] backed by `tokio::process::Command`.
#[derive(Debug, Clone, Default)]
pub struct TokioProcessLauncher;

impl TokioProcessLauncher {
    /// Creates a new [`TokioProcessLauncher`].
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Debug)]
struct TokioProcessState {
    child: Child,
    exited: Option<ProcessExitStatus>,
}

#[derive(Debug)]
struct TokioManagedProcess {
    pid: u32,
    cdp_endpoint: Option<String>,
    state: TokioMutex<TokioProcessState>,
}

impl TokioManagedProcess {
    fn from_unexpected_exit(pid: u32, exit: ExitStatus) -> ProcessExitStatus {
        ProcessExitStatus {
            code: exit.code(),
            terminated_gracefully: exit.success(),
            forced_kill: false,
            summary: format!("process {pid} exited ({exit})"),
        }
    }

    async fn force_kill_child(pid: u32, child: &mut Child) -> SahasraResult<ProcessExitStatus> {
        if let Err(kill_err) = child.kill().await {
            if let Ok(Some(exit)) = child.try_wait() {
                return Ok(ProcessExitStatus {
                    code: exit.code(),
                    terminated_gracefully: true,
                    forced_kill: false,
                    summary: format!("process {pid} exited during shutdown ({exit})"),
                });
            }
            return Err(SahasraError::Internal(format!(
                "failed to force-kill process {pid}: {kill_err}"
            )));
        }

        let exit = child.wait().await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to wait after force-killing process {pid}: {err}"
            ))
        })?;
        Ok(ProcessExitStatus {
            code: exit.code(),
            terminated_gracefully: false,
            forced_kill: true,
            summary: format!("process {pid} force-killed ({exit})"),
        })
    }
}

#[async_trait]
impl ManagedBrowserProcess for TokioManagedProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn cdp_endpoint(&self) -> Option<&str> {
        self.cdp_endpoint.as_deref()
    }

    async fn try_check_exit(&self) -> SahasraResult<Option<ProcessExitStatus>> {
        let mut guard = self.state.lock().await;
        if let Some(status) = &guard.exited {
            return Ok(Some(status.clone()));
        }

        match guard.child.try_wait() {
            Ok(Some(exit)) => {
                let status = Self::from_unexpected_exit(self.pid, exit);
                guard.exited = Some(status.clone());
                Ok(Some(status))
            }
            Ok(None) => Ok(None),
            Err(err) => Err(SahasraError::Internal(format!(
                "failed to poll status for process {}: {err}",
                self.pid
            ))),
        }
    }

    async fn wait_for_exit(&self) -> SahasraResult<ProcessExitStatus> {
        let mut guard = self.state.lock().await;
        if let Some(status) = &guard.exited {
            return Ok(status.clone());
        }

        let exit = guard.child.wait().await.map_err(|err| {
            SahasraError::Internal(format!("failed to wait for process {}: {err}", self.pid))
        })?;
        let status = Self::from_unexpected_exit(self.pid, exit);
        guard.exited = Some(status.clone());
        Ok(status)
    }

    async fn terminate(&self, grace_timeout: Duration) -> SahasraResult<ProcessExitStatus> {
        let mut guard = self.state.lock().await;
        if let Some(status) = &guard.exited {
            return Ok(status.clone());
        }

        match guard.child.try_wait() {
            Ok(Some(exit)) => {
                let status = Self::from_unexpected_exit(self.pid, exit);
                guard.exited = Some(status.clone());
                return Ok(status);
            }
            Ok(None) => {}
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to poll process {} prior to termination: {err}",
                    self.pid
                )));
            }
        }

        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-TERM", &self.pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;

            match tokio::time::timeout(grace_timeout, guard.child.wait()).await {
                Ok(Ok(exit)) => {
                    let status = ProcessExitStatus {
                        code: exit.code(),
                        terminated_gracefully: true,
                        forced_kill: false,
                        summary: format!("process {} terminated gracefully ({exit})", self.pid),
                    };
                    guard.exited = Some(status.clone());
                    debug!(
                        pid = self.pid,
                        "terminated managed browser process gracefully"
                    );
                    return Ok(status);
                }
                Ok(Err(err)) => {
                    return Err(SahasraError::Internal(format!(
                        "failed while waiting for graceful shutdown of process {}: {err}",
                        self.pid
                    )));
                }
                Err(_elapsed) => {
                    warn!(
                        pid = self.pid,
                        grace_ms = grace_timeout.as_millis(),
                        "graceful shutdown timed out; force-killing process"
                    );
                }
            }
        }

        #[cfg(not(unix))]
        let _ = grace_timeout;

        let status = Self::force_kill_child(self.pid, &mut guard.child).await?;
        guard.exited = Some(status.clone());
        Ok(status)
    }
}

#[async_trait]
impl ProcessLauncher for TokioProcessLauncher {
    async fn launch(
        &self,
        spec: &BrowserLaunchSpec,
    ) -> SahasraResult<Box<dyn ManagedBrowserProcess>> {
        if spec.engine == BrowserEngine::NativeHttpEco {
            return Err(SahasraError::InvalidConfig(
                "native_http_eco is built in and has no executable to launch".to_owned(),
            ));
        }
        let args = spec.build_args_for_engine();
        let child = Command::new(&spec.binary)
            .args(&args)
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    SahasraError::BrowserNotFound(format!(
                        "browser binary `{}` not found while launching hand `{}`: {err}",
                        spec.binary.display(),
                        spec.hand_id
                    ))
                } else {
                    SahasraError::Internal(format!(
                        "failed to spawn `{}` for hand `{}`: {err}",
                        spec.binary.display(),
                        spec.hand_id
                    ))
                }
            })?;

        let Some(pid) = child.id() else {
            return Err(SahasraError::Internal(format!(
                "spawned process `{}` for hand `{}` exited before PID could be recorded",
                spec.binary.display(),
                spec.hand_id
            )));
        };

        let cdp_endpoint = (spec.remote_debugging_port != 0)
            .then(|| format!("http://127.0.0.1:{}", spec.remote_debugging_port));

        debug!(
            hand_id = %spec.hand_id,
            pid,
            engine = %spec.engine,
            lite_profile = spec.lite_profile,
            binary = %spec.binary.display(),
            "launched managed browser process"
        );

        Ok(Box::new(TokioManagedProcess {
            pid,
            cdp_endpoint,
            state: TokioMutex::new(TokioProcessState {
                child,
                exited: None,
            }),
        }))
    }
}

#[derive(Debug)]
struct FakeProcessRecord {
    exit_status: Option<ProcessExitStatus>,
    ignore_sigterm: bool,
    notify: Arc<Notify>,
}

#[derive(Debug, Default)]
struct FakeLauncherState {
    fail_launches: Option<String>,
    fail_next_queue: VecDeque<String>,
    launched_specs: Vec<BrowserLaunchSpec>,
    processes: BTreeMap<u32, FakeProcessRecord>,
}

#[derive(Debug)]
struct FakeLauncherInner {
    next_pid: AtomicU32,
    state: StdMutex<FakeLauncherState>,
}

/// Deterministic in-memory [`ProcessLauncher`] for unit and integration testing.
#[derive(Debug, Clone)]
pub struct FakeProcessLauncher {
    inner: Arc<FakeLauncherInner>,
}

impl Default for FakeProcessLauncher {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeProcessLauncher {
    /// Creates a new [`FakeProcessLauncher`] assigning deterministic PIDs starting at `40_000`.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(FakeLauncherInner {
                next_pid: AtomicU32::new(FAKE_INITIAL_PID),
                state: StdMutex::new(FakeLauncherState::default()),
            }),
        }
    }

    /// Configures all subsequent launches to fail with `message` until cleared with `None`.
    pub fn set_fail_launches(&self, message: Option<String>) {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_launches = message;
    }

    /// Enqueues a one-shot launch failure returned on the next `launch` call.
    pub fn fail_next_launch(&self, message: impl Into<String>) {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_next_queue.push_back(message.into());
    }

    /// Returns a snapshot of all [`BrowserLaunchSpec`]s launched so far.
    pub fn launched_specs(&self) -> Vec<BrowserLaunchSpec> {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.launched_specs.clone()
    }

    /// Returns the sorted PIDs of all fake processes that are still active (not exited).
    pub fn active_pids(&self) -> Vec<u32> {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .processes
            .iter()
            .filter_map(|(&pid, rec)| rec.exit_status.is_none().then_some(pid))
            .collect()
    }

    /// Simulates an unexpected process crash with `exit_code`.
    ///
    /// Returns `true` if `pid` was active and transitioned to crashed, or `false` otherwise.
    pub fn simulate_crash(&self, pid: u32, exit_code: i32) -> bool {
        let notify = {
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(record) = guard.processes.get_mut(&pid) else {
                return false;
            };
            if record.exit_status.is_some() {
                return false;
            }
            record.exit_status = Some(ProcessExitStatus {
                code: Some(exit_code),
                terminated_gracefully: false,
                forced_kill: false,
                summary: format!("fake process {pid} crashed with exit code {exit_code}"),
            });
            Arc::clone(&record.notify)
        };
        notify.notify_waiters();
        true
    }

    /// Configures a live fake process to ignore `SIGTERM` so `terminate` triggers forced kill.
    ///
    /// Returns `true` if `pid` exists and is still active.
    pub fn simulate_ignore_sigterm(&self, pid: u32) -> bool {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(record) = guard.processes.get_mut(&pid) else {
            return false;
        };
        if record.exit_status.is_some() {
            return false;
        }
        record.ignore_sigterm = true;
        true
    }

    /// Returns `true` if `pid` was created by this launcher and has exited or been terminated.
    pub fn is_terminated(&self, pid: u32) -> bool {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .processes
            .get(&pid)
            .is_some_and(|rec| rec.exit_status.is_some())
    }

    /// Returns `true` if `pid` was created by this launcher and ended via forced kill.
    pub fn was_force_killed(&self, pid: u32) -> bool {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.processes.get(&pid).is_some_and(|rec| {
            rec.exit_status
                .as_ref()
                .is_some_and(|status| status.forced_kill)
        })
    }
}

/// Deterministic in-memory handle returned by [`FakeProcessLauncher`].
#[derive(Debug, Clone)]
pub struct FakeManagedProcess {
    pid: u32,
    cdp_endpoint: String,
    notify: Arc<Notify>,
    inner: Arc<FakeLauncherInner>,
}

impl FakeManagedProcess {
    fn current_exit_status(&self) -> Option<ProcessExitStatus> {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .processes
            .get(&self.pid)
            .and_then(|rec| rec.exit_status.clone())
    }
}

#[async_trait]
impl ManagedBrowserProcess for FakeManagedProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn cdp_endpoint(&self) -> Option<&str> {
        Some(&self.cdp_endpoint)
    }

    async fn try_check_exit(&self) -> SahasraResult<Option<ProcessExitStatus>> {
        Ok(self.current_exit_status())
    }

    async fn wait_for_exit(&self) -> SahasraResult<ProcessExitStatus> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(status) = self.current_exit_status() {
                return Ok(status);
            }
            notified.await;
        }
    }

    async fn terminate(&self, grace_timeout: Duration) -> SahasraResult<ProcessExitStatus> {
        let (status, changed) = {
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let record = guard.processes.get_mut(&self.pid).ok_or_else(|| {
                SahasraError::Internal(format!("fake process {} no longer registered", self.pid))
            })?;

            if let Some(existing) = &record.exit_status {
                (existing.clone(), false)
            } else {
                let next_status = if record.ignore_sigterm {
                    ProcessExitStatus {
                        code: None,
                        terminated_gracefully: false,
                        forced_kill: true,
                        summary: format!(
                            "fake process {} ignored SIGTERM and was force-killed after {}ms",
                            self.pid,
                            grace_timeout.as_millis()
                        ),
                    }
                } else {
                    ProcessExitStatus {
                        code: Some(0),
                        terminated_gracefully: true,
                        forced_kill: false,
                        summary: format!("fake process {} terminated gracefully", self.pid),
                    }
                };
                record.exit_status = Some(next_status.clone());
                (next_status, true)
            }
        };

        if changed {
            self.notify.notify_waiters();
        }
        Ok(status)
    }
}

#[async_trait]
impl ProcessLauncher for FakeProcessLauncher {
    async fn launch(
        &self,
        spec: &BrowserLaunchSpec,
    ) -> SahasraResult<Box<dyn ManagedBrowserProcess>> {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(msg) = guard.fail_next_queue.pop_front() {
            return Err(SahasraError::Internal(msg));
        }
        if let Some(msg) = &guard.fail_launches {
            return Err(SahasraError::Internal(msg.clone()));
        }

        let pid = self.inner.next_pid.fetch_add(1, Ordering::Relaxed);
        let port = if spec.remote_debugging_port == 0 {
            DEFAULT_FAKE_CDP_PORT
        } else {
            spec.remote_debugging_port
        };
        let cdp_endpoint = format!("ws://127.0.0.1:{port}/devtools/browser/fake-{pid}");
        let notify = Arc::new(Notify::new());

        guard.launched_specs.push(spec.clone());
        guard.processes.insert(
            pid,
            FakeProcessRecord {
                exit_status: None,
                ignore_sigterm: false,
                notify: Arc::clone(&notify),
            },
        );
        drop(guard);

        Ok(Box::new(FakeManagedProcess {
            pid,
            cdp_endpoint,
            notify,
            inner: Arc::clone(&self.inner),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use sahasra_core::{BrowserEngine, HandId};
    use sahasra_proto::LITE_CHROMIUM_PROFILE_FLAGS;

    use super::{BrowserLaunchSpec, FakeProcessLauncher, ProcessLauncher};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn browser_launch_spec_builds_expected_chromium_args() {
        let mut spec = BrowserLaunchSpec::new(
            HandId::new("h1"),
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/tmp/sahasra/enclaves/qa/profile"),
        );
        assert!(spec.headless);
        assert_eq!(spec.remote_debugging_port, 0);
        assert_eq!(spec.grace_shutdown_timeout, Duration::from_secs(3));
        assert_eq!(spec.engine, BrowserEngine::Chromium);
        assert!(!spec.lite_profile);

        spec.remote_debugging_port = 9333;
        spec.env
            .insert("SAHASRA_CHROMIUM_ALLOW_OCCLUSION".into(), "0".into());
        spec.extra_args.push("--window-size=1280,800".to_owned());
        spec.initial_url = Some("https://example.com".to_owned());

        assert_eq!(
            spec.build_args(),
            vec![
                "--user-data-dir=/tmp/sahasra/enclaves/qa/profile",
                "--remote-debugging-port=9333",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--headless=new",
                "--disable-backgrounding-occluded-windows",
                "--window-size=1280,800",
                "https://example.com",
            ]
        );

        spec.headless = false;
        spec.initial_url = Some("   ".to_owned());
        let headed_args = spec.build_args();
        assert!(!headed_args.iter().any(|arg| arg == "--headless=new"));
        assert!(
            !headed_args
                .iter()
                .any(|arg| arg == "--disable-backgrounding-occluded-windows")
        );
        assert_eq!(
            headed_args.last().map(String::as_str),
            Some("--window-size=1280,800")
        );
    }

    #[test]
    fn occlusion_override_only_applies_to_managed_full_headless_chromium() {
        let mut spec = BrowserLaunchSpec::new(
            HandId::new("h1"),
            PathBuf::from("/usr/bin/browser"),
            PathBuf::from("/tmp/profile"),
        );
        for (engine, lite, headless, opt_out, expected) in [
            (BrowserEngine::Chromium, false, true, "0", 1),
            (BrowserEngine::Chromium, false, true, "1", 0),
            (BrowserEngine::Chromium, true, true, "0", 0),
            (BrowserEngine::Chromium, false, false, "0", 0),
            (BrowserEngine::Camoufox, false, true, "0", 0),
            (BrowserEngine::Lightpanda, false, true, "0", 0),
        ] {
            spec.engine = engine;
            spec.lite_profile = lite;
            spec.headless = headless;
            spec.env
                .insert("SAHASRA_CHROMIUM_ALLOW_OCCLUSION".into(), opt_out.into());
            let args = spec.build_args_for_engine();
            assert_eq!(
                args.iter()
                    .filter(|s| *s == "--disable-backgrounding-occluded-windows")
                    .count(),
                expected
            );
            assert!(!args.iter().any(|s| s == "--disable-frame-rate-limit"));
        }
    }

    #[test]
    fn build_args_for_engine_handles_full_lite_and_eco_engines() {
        let mut base = BrowserLaunchSpec::new(
            HandId::new("h-eco"),
            PathBuf::from("/usr/bin/browser"),
            PathBuf::from("/tmp/sahasra/enclaves/eco/profile"),
        );
        base.remote_debugging_port = 9333;
        base.extra_args.push("--custom-flag=1".to_owned());
        base.initial_url = Some("https://example.com".to_owned());

        // Full Chromium matches build_args() identically.
        assert_eq!(base.build_args_for_engine(), base.build_args());

        // Lite Profile omits Full-only scheduling and emits LITE_CHROMIUM_PROFILE_FLAGS.
        let lite = base.clone().with_engine(BrowserEngine::Chromium, true);
        let mut lite_base = base.build_args();
        lite_base.retain(|arg| arg != "--disable-backgrounding-occluded-windows");
        assert_eq!(lite.build_args(), lite_base);
        let lite_args = lite.build_args_for_engine();
        let mut expected_lite = vec![
            "--user-data-dir=/tmp/sahasra/enclaves/eco/profile".to_owned(),
            "--remote-debugging-port=9333".to_owned(),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--disable-background-networking".to_owned(),
        ];
        expected_lite.extend(LITE_CHROMIUM_PROFILE_FLAGS.iter().map(|s| (*s).to_owned()));
        expected_lite.push("--headless=new".to_owned());
        expected_lite.push("--custom-flag=1".to_owned());
        expected_lite.push("https://example.com".to_owned());
        assert_eq!(lite_args, expected_lite);

        // Obscura CLI args.
        let obscura = base.clone().with_engine(BrowserEngine::Obscura, false);
        assert_eq!(
            obscura.build_args_for_engine(),
            vec![
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "9333",
                "--user-data-dir",
                "/tmp/sahasra/enclaves/eco/profile",
                "--custom-flag=1",
            ]
        );

        // Moli CLI args (headless and headed).
        let mut moli = base.clone().with_engine(BrowserEngine::Moli, false);
        assert_eq!(
            moli.build_args_for_engine(),
            vec![
                "--headless",
                "--remote-debugging-port=9333",
                "--user-data-dir=/tmp/sahasra/enclaves/eco/profile",
                "--custom-flag=1",
            ]
        );
        moli.headless = false;
        assert_eq!(
            moli.build_args_for_engine(),
            vec![
                "--remote-debugging-port=9333",
                "--user-data-dir=/tmp/sahasra/enclaves/eco/profile",
                "--custom-flag=1",
            ]
        );

        // Lightpanda BYOB CLI args must NEVER emit Chromium flags.
        let lp = base.clone().with_engine(BrowserEngine::Lightpanda, false);
        let lp_args = lp.build_args_for_engine();
        assert_eq!(
            lp_args,
            vec!["serve", "--host", "127.0.0.1", "--port", "9333"]
        );
        for forbidden_prefix in [
            "--user-data-dir",
            "--headless=new",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-gpu",
            "--disable-extensions",
            "--mute-audio",
            "--blink-settings=",
        ] {
            assert!(
                !lp_args.iter().any(|arg| arg.starts_with(forbidden_prefix)),
                "Lightpanda args must not contain `{forbidden_prefix}`: {lp_args:?}"
            );
        }

        // Camoufox delegates to build_args().
        let camoufox = base.with_engine(BrowserEngine::Camoufox, false);
        assert_eq!(camoufox.build_args_for_engine(), camoufox.build_args());
    }

    #[tokio::test]
    async fn fake_launcher_tracks_pids_crashes_and_termination_modes() -> TestResult {
        let launcher = FakeProcessLauncher::default();
        let spec_a = BrowserLaunchSpec::new(
            HandId::new("h1"),
            PathBuf::from("/fake/chromium"),
            PathBuf::from("/tmp/enclave-a"),
        );
        let mut spec_b = BrowserLaunchSpec::new(
            HandId::new("h2"),
            PathBuf::from("/fake/chromium"),
            PathBuf::from("/tmp/enclave-b"),
        );
        spec_b.remote_debugging_port = 9555;
        let spec_c = BrowserLaunchSpec::new(
            HandId::new("h3"),
            PathBuf::from("/fake/chromium"),
            PathBuf::from("/tmp/enclave-c"),
        );

        // One-shot failure followed by persistent failure and reset.
        launcher.fail_next_launch("transient launch error");
        assert!(launcher.launch(&spec_a).await.is_err());

        launcher.set_fail_launches(Some("permanent error".to_owned()));
        assert!(launcher.launch(&spec_a).await.is_err());
        launcher.set_fail_launches(None);

        let proc_a = launcher.launch(&spec_a).await?;
        let proc_b = launcher.launch(&spec_b).await?;
        let proc_c = launcher.launch(&spec_c).await?;

        assert_eq!(proc_a.pid(), 40_000);
        assert_eq!(proc_b.pid(), 40_001);
        assert_eq!(proc_c.pid(), 40_002);
        assert_eq!(
            proc_a.cdp_endpoint(),
            Some("ws://127.0.0.1:9222/devtools/browser/fake-40000")
        );
        assert_eq!(
            proc_b.cdp_endpoint(),
            Some("ws://127.0.0.1:9555/devtools/browser/fake-40001")
        );
        assert_eq!(launcher.launched_specs().len(), 3);
        assert_eq!(launcher.active_pids(), vec![40_000, 40_001, 40_002]);
        assert!(proc_a.try_check_exit().await?.is_none());

        // Crash simulation detected via try_check_exit and wait_for_exit.
        assert!(launcher.simulate_crash(40_000, 137));
        assert!(!launcher.simulate_crash(40_000, 1));
        assert!(!launcher.simulate_crash(99_999, 1));
        let Some(crash_status) = proc_a.try_check_exit().await? else {
            panic!("expected crash status for pid 40000");
        };
        assert_eq!(crash_status.code, Some(137));
        assert!(!crash_status.terminated_gracefully);
        assert!(!crash_status.forced_kill);
        assert_eq!(proc_a.wait_for_exit().await?, crash_status);
        assert!(launcher.is_terminated(40_000));
        assert!(!launcher.was_force_killed(40_000));

        // Graceful termination and idempotency.
        let graceful = proc_b.terminate(Duration::from_millis(50)).await?;
        assert!(graceful.terminated_gracefully);
        assert!(!graceful.forced_kill);
        assert_eq!(graceful.code, Some(0));
        assert_eq!(proc_b.terminate(Duration::from_millis(50)).await?, graceful);
        assert!(launcher.is_terminated(40_001));
        assert!(!launcher.was_force_killed(40_001));

        // SIGTERM-ignoring process falls back to forced kill.
        assert!(launcher.simulate_ignore_sigterm(40_002));
        let forced = proc_c.terminate(Duration::from_millis(25)).await?;
        assert!(!forced.terminated_gracefully);
        assert!(forced.forced_kill);
        assert_eq!(proc_c.terminate(Duration::from_millis(25)).await?, forced);
        assert!(launcher.is_terminated(40_002));
        assert!(launcher.was_force_killed(40_002));
        assert!(launcher.active_pids().is_empty());

        // Verify wait_for_exit wakes asynchronously on concurrent crash.
        let proc_d = launcher.launch(&spec_a).await?;
        let pid_d = proc_d.pid();
        let launcher_clone = launcher.clone();
        let crasher = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            launcher_clone.simulate_crash(pid_d, 9)
        });
        let async_exit = proc_d.wait_for_exit().await?;
        assert!(crasher.await?);
        assert_eq!(async_exit.code, Some(9));
        Ok(())
    }

    #[cfg(unix)]
    mod unix_tokio_tests {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::time::Duration;

        use sahasra_core::{ErrorCode, HandId};
        use tempfile::tempdir;

        use super::super::{BrowserLaunchSpec, ProcessLauncher, TokioProcessLauncher};

        type TestResult = Result<(), Box<dyn std::error::Error>>;

        fn write_script(dir: &Path, name: &str, body: &str) -> Result<PathBuf, std::io::Error> {
            let path = dir.join(name);
            fs::write(&path, body)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(path)
        }

        #[tokio::test]
        async fn tokio_launcher_returns_browser_not_found_for_missing_binary() -> TestResult {
            let dir = tempdir()?;
            let launcher = TokioProcessLauncher::new();
            let spec = BrowserLaunchSpec::new(
                HandId::new("h-missing"),
                dir.path().join("no-such-binary"),
                dir.path().join("profile"),
            );
            let Err(err) = launcher.launch(&spec).await else {
                panic!("expected BrowserNotFound for missing binary");
            };
            assert_eq!(err.code(), ErrorCode::BrowserNotFound);
            Ok(())
        }

        #[tokio::test]
        async fn tokio_launcher_reports_nonzero_exit_code_from_sh() -> TestResult {
            let dir = tempdir()?;
            let script = write_script(
                dir.path(),
                "exit42.sh",
                "#!/bin/sh\n/bin/sh -c \"exit 42\"\n",
            )?;

            let launcher = TokioProcessLauncher::new();
            let spec =
                BrowserLaunchSpec::new(HandId::new("h-exit42"), script, dir.path().join("profile"));
            let proc = launcher.launch(&spec).await?;
            assert!(proc.pid() > 0);
            assert_eq!(proc.cdp_endpoint(), None);

            let status = proc.wait_for_exit().await?;
            assert_eq!(status.code, Some(42));
            assert!(!status.terminated_gracefully);
            assert!(!status.forced_kill);

            // Both try_check_exit and terminate return the cached exit status idempotently.
            assert_eq!(proc.try_check_exit().await?, Some(status.clone()));
            assert_eq!(proc.terminate(Duration::from_millis(100)).await?, status);
            Ok(())
        }

        #[tokio::test]
        async fn tokio_launcher_gracefully_terminates_sleep_process() -> TestResult {
            let dir = tempdir()?;
            let script = write_script(dir.path(), "sleep.sh", "#!/bin/sh\nexec /bin/sleep 30\n")?;

            let launcher = TokioProcessLauncher::new();
            let mut spec =
                BrowserLaunchSpec::new(HandId::new("h-sleep"), script, dir.path().join("profile"));
            spec.remote_debugging_port = 9444;

            let proc = launcher.launch(&spec).await?;
            assert_eq!(proc.cdp_endpoint(), Some("http://127.0.0.1:9444"));
            assert!(proc.try_check_exit().await?.is_none());

            let status = proc.terminate(Duration::from_secs(2)).await?;
            assert!(status.terminated_gracefully);
            assert!(!status.forced_kill);

            // Second terminate call is idempotent.
            let second = proc.terminate(Duration::from_secs(1)).await?;
            assert_eq!(second, status);
            assert_eq!(proc.try_check_exit().await?, Some(status));
            Ok(())
        }

        #[tokio::test]
        async fn tokio_launcher_force_kills_when_sigterm_is_ignored() -> TestResult {
            let dir = tempdir()?;
            let ready_file = dir.path().join("ready");
            let script = write_script(
                dir.path(),
                "ignore-term.sh",
                "#!/bin/sh\ntrap '' TERM\nprintf ready > \"$READY_FILE\"\nexec /bin/sleep 30\n",
            )?;

            let launcher = TokioProcessLauncher::new();
            let mut spec = BrowserLaunchSpec::new(
                HandId::new("h-stubborn"),
                script,
                dir.path().join("profile"),
            );
            spec.env.insert(
                "READY_FILE".to_owned(),
                ready_file.to_string_lossy().into_owned(),
            );

            let proc = launcher.launch(&spec).await?;

            // Wait until the child has installed `trap '' TERM` before terminating.
            for _ in 0..200 {
                if ready_file.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                ready_file.exists(),
                "stubborn test process failed to become ready"
            );

            let status = proc.terminate(Duration::from_millis(120)).await?;
            assert!(!status.terminated_gracefully);
            assert!(status.forced_kill);
            assert_eq!(proc.terminate(Duration::from_millis(50)).await?, status);
            Ok(())
        }
    }
}
