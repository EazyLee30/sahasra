//! Sahasra local Runtime Supervisor / Control Plane daemon library.
//!
//! Provides the local control-plane backend, Axum `/v1` HTTP and WebSocket router,
//! Unix Domain Socket / loopback TCP transport server, CLI configuration parsing,
//! hybrid protocol turbo scheduler, non-disruptive OTA / hot-reload manager,
//! and unified daemon entrypoint [`run_daemon`].

pub mod backend;
pub mod cli;
pub mod error;
pub mod integrations;
pub mod live_backend;
pub mod ota;
pub mod phase456;
pub mod phase7_control;
pub mod recorder;
pub mod routes;
pub mod scheduler;
pub mod scripts;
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
pub use ota::{
    CheckpointedHandMeta, ConfigReloadRequest, ConfigReloadResponse, DEFAULT_GITHUB_RELEASE_URL,
    HotUpgradeCheckpoint, HotUpgradeRecoveryReport, OFFICIAL_OTA_PUBLIC_KEY_B64,
    OTA_MANIFEST_URL_ENV, OTA_PUBLIC_KEY_B64_ENV, OTA_TARGET_BINARY_ENV, OtaApplyRequest,
    OtaApplyResponse, OtaAutoPolicy, OtaChannel, OtaCheckRequest, OtaCheckResponse, OtaManager,
    OtaManifest, OtaPlatformArtifact, OtaRollbackResponse, OtaStageRequest, OtaStageResponse,
    OtaState, OtaStatusResponse, canonical_ota_signing_message, load_enclaves_from_dir,
    verify_ota_ed25519_signature,
};
pub use phase7_control::{
    ApiHandInvokeRequest, AuditExportQuery, AuditExportResponse, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, FleetManager, FleetPlanRequest,
    L3HostCapabilities, LicenseKeyRequest, LicenseManager, LicenseVerifyResponse,
    McpHandCallRequest, MintTokenRequest, MintTokenResponse, Phase7EcosystemManager, RbacManager,
    RbacStatusResponse, RegisterFleetNodeRequest, RemoveFleetNodeResponse, RevokeTokenResponse,
    TRUSTED_LICENSE_KEYS_ENV,
};
pub use phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagNodeSpecDto, DagNodeStatusDto,
    DagResumeRequest, DagRunRequest, DagRunSummary, DagService, EnclaveProxyManager,
    EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest, MigrationReport,
    MultiCursorActionExecutor, MultiCursorBroadcastRequest, MultiCursorBroadcastSummary,
    MultiCursorDeliveryDto, MultiCursorFollowerOutcome, MultiCursorFollowerSpec,
    MultiCursorGroupInfo, MultiCursorService, Phase456Manager, ShutdownRequest, ShutdownResponse,
    StartProxyRequest,
};
pub use recorder::{
    DEFAULT_MAX_RECORDED_ENTRIES, MAX_RECORDED_ENTRIES_CAP, MAX_RECORDED_RESPONSE_BODY_BYTES,
    RecordedHttpExchange, RecordedRequestPreview, ScriptRecordingStatus,
    StartScriptRecordingRequest, StopScriptRecordingRequest, StopScriptRecordingResponse,
    StoppedRecordingCapture, SynthesisOptions, SynthesizedPipelineOutput,
    host_matches_include_list, is_static_asset_request, stop_recording_and_synthesize,
    synthesize_pipeline_from_exchanges, synthesize_pipeline_from_exchanges_with_options,
};
pub use routes::build_router;
pub use scheduler::{
    CancelScheduleResponse, CompleteScheduleRequest, CreateScheduleRequest,
    DEFAULT_CAPTCHA_GUARD_KEYWORDS, ExecutionProfile, HumanHandoffMode, MIN_POLL_INTERVAL_MS,
    ProtocolActionSpec, ProtocolProbeSpec, ScheduleManager, ScheduleTaskSummary,
    ServerClockCalibration, WatchActionStep, WatchCondition, WatchTaskState, WatchTrigger,
    calibrate_server_clock, extract_json_path,
};
pub use scripts::{
    DeleteScriptResponse, PipelineStepTelemetry, ProtocolPipelineSpec, ProtocolPipelineStep,
    ScriptHandoffAction, ScriptKind, ScriptManager, ScriptRecord, ScriptRunRequest,
    ScriptRunResult, ScriptSource, ScriptSummary, UpsertScriptRequest, hmac_sha256_hex,
    interpolate_template, redact_secrets, validate_pipeline_spec, validate_script_name,
};
pub use state::AppState;
pub use uds::ListenTarget;
pub use v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus, ScreencastQuery, ScreencastWireFrame, ValidatedHumanInput,
};
pub use ws::WS_HEARTBEAT_INTERVAL;

use std::sync::Arc;

use sahasra_core::{SahasraPaths, SahasraResult};
use tokio_util::sync::CancellationToken;

/// Resolves runtime paths and configuration, builds the control-plane router,
/// rehydrates persisted schedules, wires OTA / live hot-reload state, and serves
/// requests until `shutdown` is cancelled.
pub async fn run_daemon(args: CliArgs, shutdown: CancellationToken) -> SahasraResult<()> {
    let paths = resolve_paths(&args)?;
    let mut config = args.load_config(&paths)?;
    if args.allow_live_desktop_mutations {
        config.allow_live_desktop_mutations = true;
    }
    if args.require_rbac {
        config.require_rbac = true;
    }
    let target = args.resolve_listen_target(paths.socket_path.clone());
    let listen_address = target.display_address();
    let enclaves = load_enclaves_from_dir(&paths.enclaves_dir)?;
    let active_config_path = args
        .config
        .clone()
        .unwrap_or_else(|| paths.config_path.clone());

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        driver = ?args.driver,
        listen = %listen_address,
        db_path = %paths.db_path.display(),
        max_ram_mb = config.max_ram_mb,
        max_concurrent_hands = config.max_concurrent_hands,
        default_enclave = %config.default_enclave,
        overflow_mode = ?config.overflow_mode,
        allow_live_desktop_mutations = config.allow_live_desktop_mutations,
        require_rbac = config.require_rbac,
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
            let state = AppState::with_runtime_dirs(
                backend,
                &paths.home_dir,
                Some(active_config_path),
                Some(paths.enclaves_dir.clone()),
            )
            .with_shutdown_token(shutdown.clone());
            let serve_result = boot_and_serve_state(state, target, shutdown).await;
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
            let state = AppState::with_runtime_dirs(
                backend,
                &paths.home_dir,
                Some(active_config_path),
                Some(paths.enclaves_dir.clone()),
            )
            .with_shutdown_token(shutdown.clone());
            let serve_result = boot_and_serve_state(state, target, shutdown).await;
            live.shutdown().await;
            serve_result?;
        }
    }

    tracing::info!("sahasrad control plane stopped cleanly");
    Ok(())
}

async fn boot_and_serve_state(
    state: AppState,
    target: ListenTarget,
    shutdown: CancellationToken,
) -> SahasraResult<()> {
    if let Some(report) = state.ota().recover_from_hot_upgrade_checkpoint().await? {
        tracing::info!(
            from_version = %report.from_version,
            to_version = %report.to_version,
            hands_restored = report.hands_restored,
            hands_failed = report.hands_failed,
            schedules_restored = report.schedules_restored,
            "recovered state from hot-upgrade checkpoint"
        );
    }
    let rehydrated = state.scheduler().rehydrate_from_disk().await?;
    if rehydrated > 0 {
        tracing::info!(rehydrated, "rehydrated persisted schedules from disk");
    }
    let ota_loop = state.ota().start_auto_update_loop(shutdown.clone());
    let scheduler = state.scheduler_arc();
    let router = build_router(state);

    let serve_result = uds::serve(target, router, shutdown).await;
    let _ = ota_loop.await;
    scheduler.cancel_all().await;
    serve_result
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
