//! Sahasra local Runtime Supervisor / Control Plane daemon library.
//!
//! Provides the local control-plane backend, Axum `/v1` HTTP and WebSocket router,
//! Unix Domain Socket / loopback TCP transport server, CLI configuration parsing,
//! and unified daemon entrypoint [`run_daemon`].

pub mod backend;
pub mod cli;
pub mod error;
pub mod routes;
pub mod state;
pub mod uds;
pub mod ws;

pub use backend::{
    AuditQuery, BoxFuture, ControlPlaneBackend, HandListFilter, LocalDaemonBackend, NavigateAction,
    NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse, TakeoverResponse,
};
pub use cli::{CliArgs, LogFormat};
pub use error::{ApiError, ApiResult};
pub use routes::build_router;
pub use state::AppState;
pub use uds::ListenTarget;

use sahasra_core::{SahasraPaths, SahasraResult};
use tokio_util::sync::CancellationToken;

/// Resolves runtime paths and configuration, builds the control-plane router,
/// and serves requests until `shutdown` is cancelled.
pub async fn run_daemon(args: CliArgs, shutdown: CancellationToken) -> SahasraResult<()> {
    let paths = resolve_paths(&args)?;
    let config = args.load_config(&paths)?;
    let target = args.resolve_listen_target(paths.socket_path);
    let listen_address = target.display_address();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        listen = %listen_address,
        max_ram_mb = config.max_ram_mb,
        max_concurrent_hands = config.max_concurrent_hands,
        default_enclave = %config.default_enclave,
        overflow_mode = ?config.overflow_mode,
        "starting sahasrad control plane"
    );

    let state = AppState::local_default(config, listen_address);
    let router = build_router(state);

    uds::serve(target, router, shutdown).await?;

    tracing::info!("sahasrad control plane stopped cleanly");
    Ok(())
}

fn resolve_paths(args: &CliArgs) -> SahasraResult<SahasraPaths> {
    match SahasraPaths::resolve_default() {
        Ok(paths) => Ok(paths),
        Err(_) if (args.socket.is_some() || args.listen_tcp.is_some()) && args.config.is_some() => {
            Ok(SahasraPaths::from_home(
                std::env::temp_dir().join("sahasra"),
            ))
        }
        Err(err) => Err(err),
    }
}
