//! Sahasra local Runtime Supervisor / Control Plane daemon library.
//!
//! Provides the local control-plane backend, Axum `/v1` HTTP and WebSocket router,
//! Unix Domain Socket / loopback TCP transport server, CLI configuration parsing,
//! and unified daemon entrypoint [`run_daemon`].

pub mod backend;
pub mod cli;
pub mod error;
pub mod integrations;
pub mod live_backend;
pub mod phase456;
pub mod phase7_control;
pub mod routes;
pub mod scheduler;
pub mod state;
pub mod uds;
pub mod v02_controls;
pub mod ws;

pub use backend::{
    AuditQuery, BoxFuture, ControlPlaneBackend, HandListFilter, LocalDaemonBackend, NavigateAction,
    NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse, TakeoverResponse,
};
pub use cli::{CliArgs, DaemonDriverKind, LogFormat};
pub use error::{ApiError, ApiResult};
pub use integrations::{NetPolicyGuard, SwarmRunnerBridge, VaultBackedAuditSink, VaultPersistence};
pub use live_backend::LiveChromiumBackend;
pub use phase7_control::{
    ApiHandInvokeRequest, AuditExportQuery, AuditExportResponse, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, FleetManager, FleetPlanRequest,
    L3HostCapabilities, LicenseKeyRequest, LicenseManager, LicenseVerifyResponse,
    McpHandCallRequest, MintTokenRequest, MintTokenResponse, Phase7EcosystemManager, RbacManager,
    RbacStatusResponse, RegisterFleetNodeRequest, RemoveFleetNodeResponse,
    TRUSTED_LICENSE_KEYS_ENV,
};
pub use phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagNodeSpecDto, DagNodeStatusDto,
    DagResumeRequest, DagRunRequest, DagRunSummary, DagService, EnclaveProxyManager,
    EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest, MigrationReport,
    MultiCursorBroadcastRequest, MultiCursorBroadcastSummary, MultiCursorDeliveryDto,
    MultiCursorFollowerSpec, MultiCursorGroupInfo, MultiCursorService, Phase456Manager,
    ShutdownRequest, ShutdownResponse, StartProxyRequest,
};
pub use routes::build_router;
pub use scheduler::{
    CancelScheduleResponse, CompleteScheduleRequest, CreateScheduleRequest,
    DEFAULT_CAPTCHA_GUARD_KEYWORDS, HumanHandoffMode, MIN_POLL_INTERVAL_MS, ScheduleManager,
    ScheduleTaskSummary, WatchActionStep, WatchCondition, WatchTaskState, WatchTrigger,
};
pub use state::AppState;
pub use uds::ListenTarget;
pub use v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus, ScreencastQuery, ScreencastWireFrame, ValidatedHumanInput,
};

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sahasra_core::{EnclaveConfig, SahasraError, SahasraPaths, SahasraResult};
use tokio_util::sync::CancellationToken;

/// Resolves runtime paths and configuration, builds the control-plane router,
/// and serves requests until `shutdown` is cancelled.
pub async fn run_daemon(args: CliArgs, shutdown: CancellationToken) -> SahasraResult<()> {
    let paths = resolve_paths(&args)?;
    let config = args.load_config(&paths)?;
    let target = args.resolve_listen_target(paths.socket_path.clone());
    let listen_address = target.display_address();
    let enclaves = load_enclave_configs_from_dir(&paths.enclaves_dir)?;

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        driver = ?args.driver,
        listen = %listen_address,
        db_path = %paths.db_path.display(),
        max_ram_mb = config.max_ram_mb,
        max_concurrent_hands = config.max_concurrent_hands,
        default_enclave = %config.default_enclave,
        overflow_mode = ?config.overflow_mode,
        "starting sahasrad control plane"
    );

    match args.driver {
        DaemonDriverKind::Simulated => {
            let local = Arc::new(
                LocalDaemonBackend::open_with_vault(config, listen_address, &paths.db_path).await?,
            );
            for enclave in enclaves {
                let name = enclave.enclave.name.clone();
                local.register_enclave(enclave).await?;
                tracing::info!(enclave = %name, "registered enclave policy from disk");
            }
            let backend: Arc<dyn ControlPlaneBackend> =
                Arc::clone(&local) as Arc<dyn ControlPlaneBackend>;
            let state = AppState::new(backend).with_shutdown_token(shutdown.clone());
            let router = build_router(state);

            let serve_result = uds::serve(target, router, shutdown).await;
            let _ = local.shutdown().await;
            serve_result?;
        }
        DaemonDriverKind::Chromium => {
            let live = Arc::new(
                LiveChromiumBackend::open_with_vault(config, listen_address, &paths.db_path)
                    .await?
                    .with_enclaves_dir(paths.enclaves_dir.clone()),
            );
            for enclave in enclaves {
                let name = enclave.enclave.name.clone();
                live.register_enclave(enclave).await?;
                tracing::info!(enclave = %name, "registered enclave policy from disk");
            }
            let backend: Arc<dyn ControlPlaneBackend> =
                Arc::clone(&live) as Arc<dyn ControlPlaneBackend>;
            let state = AppState::new(backend).with_shutdown_token(shutdown.clone());
            let router = build_router(state);

            let serve_result = uds::serve(target, router, shutdown).await;
            live.shutdown().await;
            serve_result?;
        }
    }

    tracing::info!("sahasrad control plane stopped cleanly");
    Ok(())
}

fn load_enclave_configs_from_dir(enclaves_dir: &Path) -> SahasraResult<Vec<EnclaveConfig>> {
    if !enclaves_dir.exists() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(enclaves_dir).map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "failed to read enclaves directory `{}`: {err}",
            enclaves_dir.display()
        ))
    })?;

    let mut toml_paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to inspect entry in `{}`: {err}",
                enclaves_dir.display()
            ))
        })?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(OsStr::to_str) == Some("toml") {
            toml_paths.push(path);
        } else if path.is_dir() {
            let nested = path.join("enclave.toml");
            if nested.is_file() {
                toml_paths.push(nested);
            }
        }
    }

    toml_paths.sort();

    let mut configs = Vec::with_capacity(toml_paths.len());
    for path in toml_paths {
        let raw = fs::read_to_string(&path).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to read enclave config `{}`: {err}",
                path.display()
            ))
        })?;
        let enclave = EnclaveConfig::from_toml_str(&raw)?;
        enclave.validate()?;
        configs.push(enclave);
    }

    Ok(configs)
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
