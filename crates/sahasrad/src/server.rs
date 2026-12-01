//! Unix Domain Socket (`0600`) + optional loopback-only Bearer-authenticated debug HTTP
//! server lifecycle, stale socket detection, PID file management, and graceful shutdown.

use std::fmt;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use sahasra_core::{
    ApiEnvelope, AuditSink, AuthProvider, DefaultPolicyHook, EntitlementGate, LocalUidAuthProvider,
    PolicyEnforcementHook, SahasraError, SahasraResult,
};
use sahasra_runtime::{DriverFactory, HandSupervisor};
use sahasra_swarm::{SwarmEventBus, SwarmScheduler};
use sahasra_vault::VaultStore;
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::config::{
    DaemonConfig, discover_enclave_configs, generate_bearer_token, load_entitlement_gate,
    validate_debug_http_addr,
};
use crate::routes;
use crate::state::DaemonState;

const GRACEFUL_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

struct BoundDebugHttp {
    listener: TcpListener,
    local_addr: SocketAddr,
    bearer_token: String,
}

/// Bound and initialized `sahasrad` Runtime Supervisor / Control Plane server.
///
/// Created via [`DaemonServer::bind`] (or [`DaemonServer::bind_with_components`]), which
/// prepares directories (`0700`), probes stale sockets, opens SQLite WAL, binds the `0600`
/// UDS listener, writes the PID file, and optionally binds a loopback-only debug HTTP port.
pub struct DaemonServer {
    state: DaemonState,
    socket_path: PathBuf,
    pid_path: PathBuf,
    unix_listener: UnixListener,
    debug_http: Option<BoundDebugHttp>,
    bridge_handle: JoinHandle<()>,
}

impl fmt::Debug for DaemonServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonServer")
            .field("socket_path", &self.socket_path)
            .field("pid_path", &self.pid_path)
            .field(
                "debug_http_addr",
                &self.debug_http.as_ref().map(|d| d.local_addr),
            )
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Handle to a backgrounded [`DaemonServer`] returned by [`DaemonServer::spawn`].
pub struct RunningDaemonHandle {
    state: DaemonState,
    socket_path: PathBuf,
    pid_path: PathBuf,
    debug_http_addr: Option<SocketAddr>,
    debug_bearer_token: Option<String>,
    task: JoinHandle<SahasraResult<()>>,
}

impl fmt::Debug for RunningDaemonHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningDaemonHandle")
            .field("socket_path", &self.socket_path)
            .field("pid_path", &self.pid_path)
            .field("debug_http_addr", &self.debug_http_addr)
            .field(
                "debug_bearer_token",
                &self.debug_bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

impl RunningDaemonHandle {
    /// Returns a reference to the live [`DaemonState`].
    pub const fn state(&self) -> &DaemonState {
        &self.state
    }

    /// Returns the bound Unix Domain Socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the daemon PID file path.
    pub fn pid_path(&self) -> &Path {
        &self.pid_path
    }

    /// Returns the bound loopback debug HTTP address, if enabled.
    pub const fn debug_http_addr(&self) -> Option<SocketAddr> {
        self.debug_http_addr
    }

    /// Returns the debug HTTP Bearer token, if the loopback debug listener is enabled.
    pub fn debug_bearer_token(&self) -> Option<&str> {
        self.debug_bearer_token.as_deref()
    }

    /// Signals graceful shutdown of the background daemon.
    pub fn trigger_shutdown(&self) {
        self.state.trigger_shutdown();
    }

    /// Awaits clean completion of the background daemon task (including supervisor hand
    /// shutdown and socket/PID file removal).
    pub async fn wait(self) -> SahasraResult<()> {
        self.task
            .await
            .map_err(|err| SahasraError::Internal(format!("daemon task panicked: {err}")))?
    }
}

impl DaemonServer {
    /// Opens the SQLite WAL vault, loads optional offline entitlements, initializes
    /// [`HandSupervisor`], [`SwarmEventBus`], and [`SwarmScheduler`], and binds the local
    /// `0600` Unix Domain Socket (plus optional loopback debug HTTP listener).
    pub async fn bind(
        config: DaemonConfig,
        driver_factory: Arc<dyn DriverFactory>,
    ) -> SahasraResult<Self> {
        config.validate()?;
        ensure_secure_dir(&config.paths.home_dir)?;

        let vault = VaultStore::open(&config.paths.db_path).await?;
        let (entitlements, license_path) =
            load_entitlement_gate(&config.paths, config.license_verifying_key.as_ref());
        let auth_provider: Arc<dyn AuthProvider> = Arc::new(LocalUidAuthProvider::new(
            "local-user",
            entitlements.edition(),
        ));
        let policy_hook: Arc<dyn PolicyEnforcementHook> = Arc::new(DefaultPolicyHook);
        let audit_sink: Arc<dyn AuditSink> = Arc::new(vault.audit_sink());

        Self::bind_with_components(
            config,
            vault,
            driver_factory,
            auth_provider,
            policy_hook,
            audit_sink,
            entitlements,
            license_path,
        )
        .await
    }

    /// Binds a [`DaemonServer`] with explicitly injected Open-Core components (useful for
    /// custom enterprise auth/policy hooks or in-memory test harnesses).
    #[allow(clippy::too_many_arguments)]
    pub async fn bind_with_components(
        config: DaemonConfig,
        vault: VaultStore,
        driver_factory: Arc<dyn DriverFactory>,
        auth_provider: Arc<dyn AuthProvider>,
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        audit_sink: Arc<dyn AuditSink>,
        entitlements: EntitlementGate,
        license_path: Option<String>,
    ) -> SahasraResult<Self> {
        config.validate()?;
        ensure_secure_dir(&config.paths.home_dir)?;

        // Probe stale sockets BEFORE touching existing files or starting background tasks.
        prepare_socket_path(&config.paths.socket_path).await?;

        let entitlements_arc = Arc::new(entitlements.clone());
        let supervisor = Arc::new(
            HandSupervisor::new(
                config.global.clone(),
                config.paths.clone(),
                vault,
                driver_factory,
                policy_hook,
                audit_sink,
                entitlements,
            )
            .with_eco_engine_enabled(config.allow_eco_engine),
        );
        supervisor.initialize().await?;

        // Load any declarative `<enclaves_dir>/<name>/enclave.toml` files present on disk.
        for enclave_cfg in discover_enclave_configs(&config.paths.enclaves_dir) {
            if let Err(err) = supervisor.register_enclave(enclave_cfg).await {
                warn!(error = %err, "failed registering discovered disk enclave during bootstrap");
            }
        }

        let event_bus = Arc::new(SwarmEventBus::default());
        let bridge_handle = event_bus.bridge_from_supervisor(&supervisor);
        let swarm_scheduler = Arc::new(SwarmScheduler::new(
            Arc::clone(&supervisor),
            Arc::clone(&event_bus),
            config.swarm.clone(),
        ));

        let unix_listener = bind_secure_unix_listener(&config.paths.socket_path)?;
        if let Err(err) = write_pid_file(&config.paths.pid_path) {
            bridge_handle.abort();
            cleanup_runtime_files(&config.paths.socket_path, &config.paths.pid_path);
            return Err(err);
        }

        let debug_http = match bind_optional_debug_http(
            config.debug_http_addr,
            config.debug_bearer_token.as_deref(),
        )
        .await
        {
            Ok(bound) => bound,
            Err(err) => {
                bridge_handle.abort();
                cleanup_runtime_files(&config.paths.socket_path, &config.paths.pid_path);
                return Err(err);
            }
        };

        let (shutdown_tx, _) = watch::channel(false);
        let state = DaemonState {
            supervisor,
            swarm_scheduler,
            event_bus,
            auth_provider,
            entitlements: entitlements_arc,
            license_path,
            start_time: Instant::now(),
            shutdown_tx,
            debug_bearer_token: debug_http.as_ref().map(|d| d.bearer_token.clone()),
        };

        info!(
            pid = std::process::id(),
            socket = %config.paths.socket_path.display(),
            pid_file = %config.paths.pid_path.display(),
            edition = %state.edition(),
            debug_http = ?debug_http.as_ref().map(|d| d.local_addr),
            "sahasrad control plane bound and ready"
        );

        Ok(Self {
            state,
            socket_path: config.paths.socket_path,
            pid_path: config.paths.pid_path,
            unix_listener,
            debug_http,
            bridge_handle,
        })
    }

    /// Returns a reference to the shared [`DaemonState`].
    pub const fn state(&self) -> &DaemonState {
        &self.state
    }

    /// Returns the bound Unix Domain Socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the written PID file path.
    pub fn pid_path(&self) -> &Path {
        &self.pid_path
    }

    /// Returns the bound loopback debug HTTP address, if configured.
    pub fn debug_http_addr(&self) -> Option<SocketAddr> {
        self.debug_http.as_ref().map(|d| d.local_addr)
    }

    /// Returns the Bearer token protecting the loopback debug HTTP listener, if enabled.
    pub fn debug_bearer_token(&self) -> Option<&str> {
        self.debug_http.as_ref().map(|d| d.bearer_token.as_str())
    }

    /// Spawns [`Self::serve`] onto a background Tokio task and returns a [`RunningDaemonHandle`].
    pub fn spawn(self) -> RunningDaemonHandle {
        let state = self.state.clone();
        let socket_path = self.socket_path.clone();
        let pid_path = self.pid_path.clone();
        let debug_http_addr = self.debug_http_addr();
        let debug_bearer_token = self.debug_bearer_token().map(ToOwned::to_owned);
        let task = tokio::spawn(async move { self.serve().await });

        RunningDaemonHandle {
            state,
            socket_path,
            pid_path,
            debug_http_addr,
            debug_bearer_token,
            task,
        }
    }

    /// Serves the control plane until `SIGTERM`, `SIGINT`, or `POST /v1/daemon/shutdown`,
    /// then cleanly shuts down all managed Hands and removes the socket and PID files.
    pub async fn serve_with_signals(self) -> SahasraResult<()> {
        let shutdown_tx = self.state.shutdown_tx.clone();
        let signal_task = tokio::spawn(async move {
            wait_for_os_shutdown_signal().await;
            info!("received OS shutdown signal; initiating graceful sahasrad shutdown");
            let _ = shutdown_tx.send(true);
        });

        let result = self.serve().await;
        signal_task.abort();
        result
    }

    /// Serves the control plane until the shutdown watch channel fires, then runs
    /// `supervisor.shutdown_all()`, closes the SQLite vault, and removes socket + PID files.
    pub async fn serve(self) -> SahasraResult<()> {
        let Self {
            state,
            socket_path,
            pid_path,
            unix_listener,
            debug_http,
            bridge_handle,
        } = self;

        let uds_router = routes::router(state.clone());
        let debug_server = debug_http.map(|bound| {
            let expected_token = Arc::new(bound.bearer_token);
            let debug_router = routes::router(state.clone()).layer(middleware::from_fn_with_state(
                expected_token,
                require_debug_bearer_auth,
            ));
            (bound.listener, debug_router)
        });

        let serve_fut = serve_listeners(
            unix_listener,
            uds_router,
            debug_server,
            state.shutdown_tx.clone(),
        );
        let mut shutdown_rx = state.subscribe_shutdown();
        tokio::pin!(serve_fut);

        let serve_result = tokio::select! {
            res = &mut serve_fut => res,
            () = wait_for_shutdown(&mut shutdown_rx) => {
                if let Ok(res) = tokio::time::timeout(GRACEFUL_DRAIN_TIMEOUT, serve_fut).await {
                    res
                } else {
                    warn!(
                        timeout_secs = GRACEFUL_DRAIN_TIMEOUT.as_secs(),
                        "graceful HTTP connection drain timed out; continuing shutdown"
                    );
                    Ok(())
                }
            }
        };

        let closed_hands = match state.supervisor.shutdown_all().await {
            Ok(count) => {
                info!(
                    closed_hands = count,
                    "closed all active Hands during shutdown"
                );
                Ok(count)
            }
            Err(err) => {
                warn!(error = %err, "error closing active Hands during shutdown");
                Err(err)
            }
        };

        bridge_handle.abort();
        state.supervisor.vault().close().await;
        cleanup_runtime_files(&socket_path, &pid_path);

        info!(
            socket = %socket_path.display(),
            pid_file = %pid_path.display(),
            "sahasrad shutdown complete; socket and PID files removed"
        );

        serve_result?;
        closed_hands.map(|_| ())
    }
}

async fn bind_optional_debug_http(
    addr: Option<SocketAddr>,
    configured_token: Option<&str>,
) -> SahasraResult<Option<BoundDebugHttp>> {
    let Some(addr) = addr else {
        return Ok(None);
    };
    let validated = validate_debug_http_addr(addr)?;
    let listener = TcpListener::bind(validated).await.map_err(|err| {
        SahasraError::Internal(format!(
            "failed to bind loopback debug HTTP listener at `{validated}`: {err}"
        ))
    })?;
    let local_addr = listener.local_addr().map_err(|err| {
        SahasraError::Internal(format!(
            "failed querying local address of debug HTTP listener: {err}"
        ))
    })?;
    let bearer_token = configured_token
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(generate_bearer_token, ToOwned::to_owned);
    Ok(Some(BoundDebugHttp {
        listener,
        local_addr,
        bearer_token,
    }))
}

async fn serve_listeners(
    unix_listener: UnixListener,
    uds_router: Router,
    debug_server: Option<(TcpListener, Router)>,
    shutdown_tx: watch::Sender<bool>,
) -> SahasraResult<()> {
    let mut uds_rx = shutdown_tx.subscribe();
    let uds_fut = async move {
        axum::serve(unix_listener, uds_router)
            .with_graceful_shutdown(async move { wait_for_shutdown(&mut uds_rx).await })
            .await
            .map_err(|err| SahasraError::Internal(format!("UDS HTTP server error: {err}")))
    };

    match debug_server {
        Some((tcp_listener, debug_router)) => {
            let mut tcp_rx = shutdown_tx.subscribe();
            let tcp_fut = async move {
                axum::serve(tcp_listener, debug_router)
                    .with_graceful_shutdown(async move { wait_for_shutdown(&mut tcp_rx).await })
                    .await
                    .map_err(|err| {
                        SahasraError::Internal(format!("debug HTTP server error: {err}"))
                    })
            };

            let (uds_res, tcp_res) = tokio::join!(uds_fut, tcp_fut);
            uds_res?;
            tcp_res
        }
        None => uds_fut.await,
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

async fn wait_for_os_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let sigterm = signal(SignalKind::terminate());
        match sigterm {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(err) => {
                warn!(error = %err, "failed registering SIGTERM handler; falling back to Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Constant-time byte-slice comparison for verifying Bearer tokens without timing leaks.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    for idx in 0..max_len {
        let lhs = a.get(idx).copied().unwrap_or(0);
        let rhs = b.get(idx).copied().unwrap_or(0);
        diff |= usize::from(lhs ^ rhs);
    }
    std::hint::black_box(diff) == 0
}

async fn require_debug_bearer_auth(
    State(expected_token): State<Arc<String>>,
    request: Request,
    next: Next,
) -> Response {
    let provided = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.trim().split_once(' '))
        .and_then(|(scheme, token)| {
            if scheme.eq_ignore_ascii_case("bearer") {
                Some(token.trim())
            } else {
                None
            }
        });

    if let Some(token) = provided
        && !token.is_empty()
        && constant_time_eq(token.as_bytes(), expected_token.as_bytes())
    {
        return next.run(request).await;
    }

    let err = SahasraError::InvalidLicense(
        "unauthorized debug HTTP request: missing or invalid `Authorization: Bearer <token>`"
            .to_owned(),
    );
    let envelope: ApiEnvelope<serde_json::Value> = ApiEnvelope::err(&err);
    (StatusCode::UNAUTHORIZED, Json(envelope)).into_response()
}

fn ensure_secure_dir(dir: &Path) -> SahasraResult<()> {
    std::fs::create_dir_all(dir).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create directory `{}`: {err}",
            dir.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let perms = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(dir, perms).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to set 0700 permissions on directory `{}`: {err}",
                dir.display()
            ))
        })?;
    }

    Ok(())
}

async fn prepare_socket_path(socket_path: &Path) -> SahasraResult<()> {
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_secure_dir(parent)?;
    }

    let meta = match tokio::fs::symlink_metadata(socket_path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(SahasraError::Internal(format!(
                "failed inspecting socket path `{}`: {err}",
                socket_path.display()
            )));
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;

        if !meta.file_type().is_socket() {
            return Err(SahasraError::Internal(format!(
                "refusing to overwrite non-socket file at `{}`",
                socket_path.display()
            )));
        }
    }

    match UnixStream::connect(socket_path).await {
        Ok(_stream) => Err(SahasraError::Internal(format!(
            "another sahasrad instance is already listening on `{}`; refusing to clobber active socket",
            socket_path.display()
        ))),
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::ConnectionRefused | ErrorKind::NotFound
            ) =>
        {
            warn!(
                socket = %socket_path.display(),
                "detected stale Unix Domain Socket file; removing before bind"
            );
            tokio::fs::remove_file(socket_path)
                .await
                .map_err(|rm_err| {
                    SahasraError::Internal(format!(
                        "failed removing stale socket `{}`: {rm_err}",
                        socket_path.display()
                    ))
                })?;
            Ok(())
        }
        Err(err) => Err(SahasraError::Internal(format!(
            "failed probing existing socket `{}`: {err}",
            socket_path.display()
        ))),
    }
}

fn bind_secure_unix_listener(socket_path: &Path) -> SahasraResult<UnixListener> {
    let listener = UnixListener::bind(socket_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed binding Unix Domain Socket `{}`: {err}",
            socket_path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let perms = std::fs::Permissions::from_mode(0o600);
        if let Err(err) = std::fs::set_permissions(socket_path, perms) {
            drop(listener);
            let _ = std::fs::remove_file(socket_path);
            return Err(SahasraError::Internal(format!(
                "failed setting 0600 permissions on socket `{}`: {err}",
                socket_path.display()
            )));
        }
    }

    Ok(listener)
}

fn write_pid_file(pid_path: &Path) -> SahasraResult<()> {
    if let Some(parent) = pid_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_secure_dir(parent)?;
    }

    let contents = format!("{}\n", std::process::id());
    std::fs::write(pid_path, contents).map_err(|err| {
        SahasraError::Internal(format!(
            "failed writing PID file `{}`: {err}",
            pid_path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(pid_path, perms).map_err(|err| {
            SahasraError::Internal(format!(
                "failed setting 0600 permissions on PID file `{}`: {err}",
                pid_path.display()
            ))
        })?;
    }

    Ok(())
}

fn cleanup_runtime_files(socket_path: &Path, pid_path: &Path) {
    for (label, path) in [("socket", socket_path), ("PID file", pid_path)] {
        match std::fs::remove_file(path) {
            Ok(()) => debug!(path = %path.display(), "removed {label} during cleanup"),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => warn!(
                path = %path.display(),
                error = %err,
                "failed removing {label} during shutdown cleanup"
            ),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_compares_equal_and_unequal_slices_accurately() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-12"));
        assert!(!constant_time_eq(b"a", b"ab"));
        assert!(!constant_time_eq(b"", b"a"));
    }
}
