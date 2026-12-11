//! Local transport listeners for `sahasrad`: Unix Domain Socket (`0600`) and loopback-only TCP.

use std::fmt;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
#[cfg(unix)]
use std::path::{Path, PathBuf};

use axum::Router;
use sahasra_core::{SahasraError, SahasraResult};
use tokio_util::sync::CancellationToken;

/// Request extension marker attached to every HTTP/WebSocket request served over TCP loopback,
/// allowing control-plane middleware to classify TCP callers as [`sahasra_core::CallerSource::ExternalApi`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TcpTransportMarker;

/// Transport endpoint bound by `sahasrad` to serve its control-plane HTTP/WebSocket API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenTarget {
    /// Local Unix Domain Socket (default on macOS and Linux, enforced to mode `0600`).
    #[cfg(unix)]
    UnixSocket(PathBuf),
    /// Loopback-only TCP socket fallback (`127.0.0.1` or `::1`).
    Tcp(SocketAddr),
}

impl ListenTarget {
    /// Returns the displayable address reported in health payloads and startup logs.
    pub fn display_address(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ListenTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(unix)]
            Self::UnixSocket(path) => write!(f, "{}", path.display()),
            Self::Tcp(addr) => write!(f, "http://{addr}"),
        }
    }
}

/// Binds a Unix Domain Socket listener at `socket_path` with `0o600` permissions.
///
/// Creates any missing parent directories without changing permissions on pre-existing directories,
/// refuses to overwrite non-socket files or actively listening sockets, and removes stale sockets
/// before binding.
#[cfg(unix)]
pub fn bind_unix_listener(socket_path: &Path) -> SahasraResult<tokio::net::UnixListener> {
    if socket_path.as_os_str().is_empty() {
        return Err(SahasraError::InvalidConfig(
            "unix socket path must not be empty".to_owned(),
        ));
    }

    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create unix socket parent directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }

    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(SahasraError::InvalidConfig(format!(
                    "refusing to bind unix socket at `{}`: existing path is not a socket",
                    socket_path.display()
                )));
            }

            if is_unix_socket_actively_listening(socket_path) {
                return Err(SahasraError::InvalidConfig(format!(
                    "another sahasrad instance is already listening on `{}`",
                    socket_path.display()
                )));
            }

            tracing::debug!(
                path = %socket_path.display(),
                "removing stale unix socket before binding"
            );
            match fs::remove_file(socket_path) {
                Ok(()) => {}
                Err(remove_err) if remove_err.kind() == io::ErrorKind::NotFound => {}
                Err(remove_err) => {
                    return Err(SahasraError::Internal(format!(
                        "failed to remove stale unix socket `{}`: {remove_err}",
                        socket_path.display()
                    )));
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(SahasraError::Internal(format!(
                "failed to inspect unix socket path `{}`: {err}",
                socket_path.display()
            )));
        }
    }

    let listener = tokio::net::UnixListener::bind(socket_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to bind unix socket `{}`: {err}",
            socket_path.display()
        ))
    })?;

    if let Err(err) = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(socket_path);
        return Err(SahasraError::Internal(format!(
            "failed to set 0600 permissions on unix socket `{}`: {err}",
            socket_path.display()
        )));
    }

    Ok(listener)
}

/// Serves an Axum [`Router`] over a pre-bound Unix Domain Socket until `shutdown` is cancelled,
/// cleaning up `socket_path` on exit.
///
/// Takes `socket_path` by value so the returned future is `'static` and can be spawned on Tokio.
#[cfg(unix)]
#[allow(clippy::needless_pass_by_value)]
pub async fn serve_unix_listener(
    listener: tokio::net::UnixListener,
    socket_path: PathBuf,
    router: Router,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    let result = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
        .map_err(|err| {
            SahasraError::Internal(format!(
                "unix socket server failed on `{}`: {err}",
                socket_path.display()
            ))
        });

    cleanup_unix_socket(&socket_path);
    result
}

/// Binds and serves an Axum [`Router`] on a Unix Domain Socket until `shutdown` is cancelled.
#[cfg(unix)]
pub async fn serve_unix(
    socket_path: PathBuf,
    router: Router,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    let listener = bind_unix_listener(&socket_path)?;
    serve_unix_listener(listener, socket_path, router, shutdown).await
}

#[cfg(unix)]
fn is_unix_socket_actively_listening(socket_path: &Path) -> bool {
    use std::io::Read as _;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    const PROBE_ATTEMPTS: usize = 3;
    const PROBE_BACKOFF: Duration = Duration::from_millis(20);

    for attempt in 0..PROBE_ATTEMPTS {
        let Ok(mut stream) = UnixStream::connect(socket_path) else {
            return false;
        };

        // On macOS, a just-closed socket can briefly return Ok from connect() while the
        // kernel tears down a closing listener fd. Confirm the peer stays reachable across
        // a brief backoff and does not immediately EOF/reset.
        let _ = stream.set_nonblocking(true);
        let mut probe_buf = [0_u8; 1];
        let peer_closed = match stream.read(&mut probe_buf) {
            Ok(0) => true,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::NotConnected
                ) =>
            {
                true
            }
            Ok(_) | Err(_) => false,
        };
        drop(stream);

        if peer_closed {
            if attempt + 1 < PROBE_ATTEMPTS {
                std::thread::sleep(PROBE_BACKOFF);
                continue;
            }
            return false;
        }

        if attempt + 1 < PROBE_ATTEMPTS {
            std::thread::sleep(PROBE_BACKOFF);
            continue;
        }
        return true;
    }

    false
}

#[cfg(unix)]
fn cleanup_unix_socket(socket_path: &Path) {
    match fs::remove_file(socket_path) {
        Ok(()) => {
            tracing::debug!(path = %socket_path.display(), "removed unix socket on shutdown");
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::warn!(
                path = %socket_path.display(),
                %err,
                "failed to remove unix socket on shutdown"
            );
        }
    }
}

/// Binds a loopback-only TCP listener (`127.0.0.1` or `::1`), returning the listener and its
/// resolved local [`SocketAddr`].
pub async fn bind_tcp_listener(
    addr: SocketAddr,
) -> SahasraResult<(tokio::net::TcpListener, SocketAddr)> {
    if !addr.ip().is_loopback() {
        return Err(SahasraError::InvalidConfig(
            "TCP listener must bind to a loopback address (127.0.0.1 or ::1)".to_owned(),
        ));
    }

    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|err| {
        SahasraError::Internal(format!("failed to bind TCP listener on `{addr}`: {err}"))
    })?;

    let local_addr = listener.local_addr().map_err(|err| {
        SahasraError::Internal(format!(
            "failed to resolve local address for TCP listener `{addr}`: {err}"
        ))
    })?;

    Ok((listener, local_addr))
}

/// Serves an Axum [`Router`] over a pre-bound TCP listener until `shutdown` is cancelled.
pub async fn serve_tcp_listener(
    listener: tokio::net::TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    let tcp_router = router.layer(axum::Extension(TcpTransportMarker));
    axum::serve(listener, tcp_router)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
        .map_err(|err| SahasraError::Internal(format!("TCP loopback server failed: {err}")))
}

/// Binds a loopback-only TCP listener and serves an Axum [`Router`] until `shutdown` is cancelled.
pub async fn serve_tcp(
    addr: SocketAddr,
    router: Router,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    let (listener, _local_addr) = bind_tcp_listener(addr).await?;
    serve_tcp_listener(listener, router, shutdown).await
}

/// Serves an Axum [`Router`] on the requested [`ListenTarget`] until `shutdown` is cancelled.
pub async fn serve(
    target: ListenTarget,
    router: Router,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    match target {
        #[cfg(unix)]
        ListenTarget::UnixSocket(socket_path) => serve_unix(socket_path, router, shutdown).await,
        ListenTarget::Tcp(addr) => serve_tcp(addr, router, shutdown).await,
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use sahasra_core::ErrorCode;

    use super::*;

    #[test]
    fn listen_target_display_address_formats_cleanly() {
        let tcp = ListenTarget::Tcp(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787));
        assert_eq!(tcp.display_address(), "http://127.0.0.1:8787");
        assert_eq!(tcp.to_string(), "http://127.0.0.1:8787");

        #[cfg(unix)]
        {
            let uds = ListenTarget::UnixSocket(PathBuf::from("/tmp/sahasrad.sock"));
            assert_eq!(uds.display_address(), "/tmp/sahasrad.sock");
            assert_eq!(uds.to_string(), "/tmp/sahasrad.sock");
        }
    }

    #[tokio::test]
    async fn bind_tcp_listener_enforces_loopback_only() -> Result<(), Box<dyn std::error::Error>> {
        let wildcard = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let Err(err) = bind_tcp_listener(wildcard).await else {
            return Err("expected non-loopback address to be rejected".into());
        };
        assert_eq!(err.code(), ErrorCode::InvalidConfig);

        let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let (_listener, local_addr) = bind_tcp_listener(loopback).await?;
        assert!(local_addr.ip().is_loopback());
        assert_ne!(local_addr.port(), 0);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bind_unix_listener_guards_regular_files_active_and_stale_sockets()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;

        // Refuses to overwrite a regular file
        let regular_file = dir.path().join("not-a-socket");
        fs::write(&regular_file, b"keep-me")?;
        let Err(file_err) = bind_unix_listener(&regular_file) else {
            return Err("expected regular file to be rejected".into());
        };
        assert_eq!(file_err.code(), ErrorCode::InvalidConfig);
        assert_eq!(fs::read(&regular_file)?, b"keep-me");

        // Cleans up a stale socket and enforces 0o600 permissions
        let nested_socket = dir.path().join("run").join("sahasrad.sock");
        if let Some(parent) = nested_socket.parent() {
            fs::create_dir_all(parent)?;
        }
        {
            let _stale = std::os::unix::net::UnixListener::bind(&nested_socket)?;
        }
        let active_listener = bind_unix_listener(&nested_socket)?;
        let mode = fs::symlink_metadata(&nested_socket)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // Refuses to steal an actively listening socket
        let Err(active_err) = bind_unix_listener(&nested_socket) else {
            return Err("expected active socket to be rejected".into());
        };
        assert_eq!(active_err.code(), ErrorCode::InvalidConfig);

        drop(active_listener);
        Ok(())
    }
}
