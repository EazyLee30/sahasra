//! Live Chromium control-plane backend spawning real headless browser processes over CDP.
//!
//! [`LiveChromiumBackend`] implements [`ControlPlaneBackend`] by launching isolated Chromium
//! child processes via [`TokioProcessLauncher`], polling `http://127.0.0.1:<port>/json/list`
//! for a live non-`devtools://` `"page"` target, and driving real pages through
//! [`ChromiumCdpDriver`].
//!
//! # Process RSS Measurement
//!
//! Each live Hand gets its share of the host process tree. The list, health and RAM
//! governor refresh whole hosts. Inspecting one Hand refreshes all of its siblings
//! on that PID. Internal metadata lookups use the last recorded share.
//! macOS uses physical footprint and Linux uses proportional set size where
//! available, with process RSS and then the root process sampler as fallbacks.

mod chromium_pool;
mod execution;
mod memory;
mod tabs;
#[cfg(all(test, unix))]
mod tabs_tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError, RwLock as StdRwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use sahasra_core::browser_dialogs::{
    BrowserDialogResolution, BrowserDialogStatus, ResolveBrowserDialog,
};
use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadCommand, BrowserDownloadContent, BrowserDownloadList,
};
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, AuditRecord, AuditSink, AuthContext, AuthProvider,
    BrowserEngine, CallerSource, CloudNodeSpec, CommercialFeature, ConsoleLogResponse,
    ConsoleQuery, CreateHandRequest, DaemonEvent, DefaultPolicyHook, EnclaveConfig, EngineMode,
    EntitlementGate, FleetPlacementDecision, FleetSnapshot, GlobalConfig, HandId, HandKind,
    HandState, HandSummary, HealthResponse, InteractionMode, LicenseStatusResponse,
    LocalOnlyOverflowScheduler, LocalUidAuthProvider, NetworkLogResponse, NetworkQuery,
    NoopAuditSink, OverflowMode, OverflowScheduler, OverflowTarget, PdfExportRequest,
    PdfExportResponse, PlacementRequest, PolicyAction, PolicyEnforcementHook, RbacPermission,
    RoutingMode, SahasraError, SahasraResult, ScreenshotRequest, ScreenshotResponse,
    SnapshotRequest, SnapshotResponse, SwarmRunRequest, SwarmRunStatus, TakeoverRequest,
    validate_enclave_name,
};
use sahasra_core::{ExecuteRequest, ExecuteResponse, ExecutionProgress};
use sahasra_proto::axtree::SnapshotSequence;
use sahasra_proto::{
    BrowserDriver, CdpClient, CdpEvent, ChromiumCdpDriver, CookieRecord,
    DEFAULT_LITE_BLOCKED_URL_PATTERNS, DriverCapabilities, EcoCdpDriver, KeyInputEvent,
    LITE_CHROMIUM_ARGS, LITE_CHROMIUM_PROFILE_FLAGS, NativeHttpEcoDriver, NavigationResult,
    PointerInputEvent, ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};
use sahasra_runtime::{
    ApiResponseResult, BrowserLaunchSpec, DesktopActionResult, DiscoverySource, EngineMatrixReport,
    ManagedBrowserProcess, McpToolCallResult, MemorySampler, ProcessLauncher, RamGovernor,
    SysinfoMemorySampler, TokioProcessLauncher, discover_chromium, discover_eco_binary,
    discover_eco_binary_with,
};
use sahasra_swarm::{SemanticAction, SwarmSchedulerConfig};
use sahasra_vault::{GENESIS_PREV_HASH, SessionCheckpoint, SignedAuditEntry, sign_audit_entry};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as TokioMutex, RwLock, broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::backend::{
    AuditQuery, BoxFuture, ControlPlaneBackend, HandListFilter, MultiCursorGroupWithEnclaves,
    NavigateAction, NavigateRequest, NavigateResponse, ResumeRequest, ResumeResponse,
    SwarmRunStatusResponse, TakeoverResponse, collect_swarm_enclaves, current_request_auth,
    enforce_policy_or_deny, filter_audit_records, validate_act_actions, validate_hand_name,
};
use crate::integrations::{NetPolicyGuard, SwarmRunnerBridge, VaultPersistence};
use crate::phase7_control::{
    ApiHandInvokeRequest, AuditExportQuery, AuditExportResponse, DeleteFleetNodeResponse,
    DesktopHandActionRequest, EnclaveIsolationReport, FleetPlanRequest, LicenseKeyRequest,
    LicenseVerifyResponse, McpHandCallRequest, MintTokenRequest, MintTokenResponse,
    Phase7EcosystemManager, RbacStatusResponse, RegisterFleetNodeRequest, RequestAuthContext,
    RevokeTokenResponse,
};
use crate::phase456::{
    CreateMultiCursorGroupRequest, DagApproveRequest, DagResumeRequest, DagRunRequest,
    DagRunSummary, EnclaveProxyStatus, HibernateRequest, HibernateResponse, MigrateRequest,
    MigrationReport, MultiCursorActionExecutor, MultiCursorBroadcastRequest,
    MultiCursorBroadcastSummary, MultiCursorFollowerOutcome, MultiCursorGroupInfo, Phase456Manager,
    ShutdownRequest, ShutdownResponse, StartProxyRequest, resolve_semantic_target_handle,
};
use crate::recorder::{
    LiveCdpRecorderSession, ScriptRecordingStatus, StartScriptRecordingRequest,
    StoppedRecordingCapture, load_vault_enclave_cookies, merge_cookies, save_vault_enclave_cookies,
};
use crate::v02_controls::{
    HumanInputRequest, HumanInputResponse, RamGovernorEnforceRequest, RamGovernorEnforceResponse,
    RamGovernorStatus, ScreencastWireFrame, ValidatedHumanInput, compute_overshoot_pct,
    compute_utilization_pct, every_nth_frame_to_fps, sanitize_screencast_config,
    target_mb_below_warn, watermark_for_usage,
};

#[path = "browser_dialogs.rs"]
mod browser_dialogs;
#[path = "live_downloads.rs"]
mod live_downloads;

const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_AUDIT_CAPACITY: usize = 1024;
const MAX_WAIT_CONDITION_MS: u64 = 30_000;
const FULL_ENGINE_ESTIMATED_RAM_MB: u64 = 160;
const ECO_ENGINE_ESTIMATED_RAM_MB: u64 = 2;
const RAM_PRESSURE_SOFT_PCT: u64 = 70;
const RAM_PRESSURE_HARD_PCT: u64 = 90;
const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 800;

const CDP_POLL_INTERVAL: Duration = Duration::from_millis(8);
const CDP_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);
const CDP_HTTP_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(2_000);
const MAX_CDP_HTTP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_LOAD_TIMEOUT: Duration = Duration::from_secs(15);
const PAGE_READY_POLL_INTERVAL: Duration = Duration::from_millis(8);
const PAGE_READY_FALLBACK_DELAY: Duration = Duration::from_millis(25);
const BROWSER_CLOSE_RPC_TIMEOUT: Duration = Duration::from_millis(500);
const GRACE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Environment variable disabling external Eco CDP engine binary discovery and spawning
/// when set to `"1"` or `"true"`.
pub const SAHASRA_ECO_DISABLE_EXTERNAL_ENV: &str = "SAHASRA_ECO_DISABLE_EXTERNAL";
const EXTERNAL_ECO_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const EXTERNAL_ECO_POLL_INTERVAL: Duration = Duration::from_millis(50);
const EXTERNAL_ECO_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(1_500);
const EXTERNAL_ECO_GRACE_TERM_TIMEOUT: Duration = Duration::from_millis(500);

/// Standard headless hygiene and memory-trim flags preventing unnecessary background
/// services, spare/BFCache renderers, top-chrome WebUI popup renderers, and OS keychain
/// prompts on automated Chromium sessions.
const HEADLESS_HYGIENE_ARGS: [&str; 20] = [
    "--disable-breakpad",
    "--disable-client-side-phishing-detection",
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-crash-reporter",
    "--disable-default-apps",
    "--disable-dev-shm-usage",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-search-engine-choice-screen",
    "--disable-sync",
    "--hide-scrollbars",
    "--metrics-recording-only",
    "--mute-audio",
    "--no-pings",
    "--password-store=basic",
    "--use-mock-keychain",
    "--disable-features=Translate,BackForwardCache,SpareRendererForSitePerProcess,AcceptCHFrame,MediaRouter,OptimizationHints,WebUIReloadButton,ProcessPerSiteUpToMainFrameThreshold,IsolateSandboxedIframes,WebUIOmniboxPopup,PreloadTopChromeWebUI",
];

static PROFILE_NONCE: AtomicU64 = AtomicU64::new(1);
static PORT_PROBE_CURSOR: AtomicU64 = AtomicU64::new(0);
const LOCAL_CDP_PORT_BASE: u16 = 20_000;
const LOCAL_CDP_PORT_SPAN: u16 = 12_000;

#[derive(Debug, Clone)]
struct CleanupEntry {
    pid: u32,
    profile_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct LiveHandMeta {
    runtime_id: u64,
    summary: HandSummary,
    agent_queue_frozen: bool,
    previous_interaction_mode: InteractionMode,
    takeover_token: Option<String>,
    human_note: Option<String>,
    hibernated_checkpoint: Option<(StorageSnapshot, SnapshotSequence)>,
}

#[derive(Clone)]
enum LiveHandDriver {
    Chromium(Arc<ChromiumCdpDriver>),
    NativeEco(Arc<NativeHttpEcoDriver>),
    ExternalEco(Arc<EcoCdpDriver>),
    #[cfg(test)]
    Stub(Arc<dyn BrowserDriver>),
}

impl LiveHandDriver {
    async fn snapshot_sequence(&self, hand: &HandId, last_rev: u64) -> SnapshotSequence {
        let mut sequence = match self {
            Self::Chromium(driver) => driver.snapshot_sequence(hand).await,
            Self::NativeEco(driver) => driver.snapshot_sequence(hand).await,
            Self::ExternalEco(driver) => driver.snapshot_sequence(hand).await,
            #[cfg(test)]
            Self::Stub(_) => SnapshotSequence {
                rev: last_rev,
                next_elem_seq: 1,
            },
        };
        // An internal guard probe can advance the engine before a client has
        // received an updated summary. Neither counter may move backwards.
        sequence.rev = sequence.rev.max(last_rev);
        sequence
    }

    async fn continue_snapshot_sequence(&self, hand: &HandId, sequence: SnapshotSequence) {
        match self {
            Self::Chromium(driver) => driver.continue_snapshot_sequence(hand, sequence).await,
            Self::NativeEco(driver) => driver.continue_snapshot_sequence(hand, sequence).await,
            Self::ExternalEco(driver) => driver.continue_snapshot_sequence(hand, sequence).await,
            #[cfg(test)]
            Self::Stub(_) => {}
        }
    }

    fn as_browser_driver(&self) -> &dyn BrowserDriver {
        match self {
            Self::Chromium(driver) => driver.as_ref(),
            Self::NativeEco(driver) => driver.as_ref(),
            Self::ExternalEco(driver) => driver.as_ref(),
            #[cfg(test)]
            Self::Stub(driver) => driver.as_ref(),
        }
    }

    async fn current_url(&self) -> SahasraResult<String> {
        self.as_browser_driver().current_url().await
    }

    async fn title(&self) -> SahasraResult<String> {
        self.as_browser_driver().title().await
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        self.as_browser_driver().snapshot(hand_id, req).await
    }

    async fn console_logs(
        &self,
        hand_id: &HandId,
        query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        self.as_browser_driver().console_logs(hand_id, query).await
    }

    async fn network_logs(
        &self,
        hand_id: &HandId,
        query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        self.as_browser_driver().network_logs(hand_id, query).await
    }

    async fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        self.as_browser_driver()
            .capture_screenshot(hand_id, req)
            .await
    }

    async fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        self.as_browser_driver().capture_pdf(hand_id, req).await
    }

    async fn apply_action_step(
        &self,
        hand_id: &HandId,
        action: ActKind,
        eval_results: &mut Vec<Value>,
    ) -> SahasraResult<(usize, u64)> {
        if let Self::Chromium(driver) = self {
            let rev = driver
                .apply_action_step(hand_id, &action, eval_results)
                .await?;
            return Ok((1, rev));
        }
        let req = ActRequest {
            actions: vec![action],
        };
        let step = self.as_browser_driver().act(hand_id, &req).await?;
        eval_results.extend(step.eval_results);
        Ok((step.applied, step.snapshot_rev))
    }

    async fn action_metadata(&self) -> (String, String) {
        if let Self::Chromium(driver) = self
            && let Ok(Some(pair)) = driver.read_page_metadata().await
        {
            return pair;
        }
        // Keep independent fallbacks for other drivers and failed CDP evaluations.
        let url = self
            .current_url()
            .await
            .ok()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| "about:blank".to_owned());
        (url, self.title().await.unwrap_or_default())
    }

    async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
        self.as_browser_driver().export_storage().await
    }

    #[cfg(test)]
    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        self.as_browser_driver().import_storage(snapshot).await
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.as_browser_driver().dispatch_pointer_input(event).await
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        self.as_browser_driver().dispatch_key_input(event).await
    }
}

type ChromiumHostPool = Arc<chromium_pool::ChromiumPool>;

struct SharedChromiumHost {
    host_key: (String, EngineMode),
    pid: u32,
    debug_port: u16,
    profile_dir: PathBuf,
    browser_cdp: Arc<CdpClient>,
    process: Arc<dyn ManagedBrowserProcess>,
    active_hands: AtomicUsize,
}

impl SharedChromiumHost {
    async fn is_alive(&self) -> bool {
        !self.browser_cdp.is_closed()
            && self.process.try_check_exit().await.ok().flatten().is_none()
    }

    async fn shutdown_host(&self, probe_os_processes: bool) {
        if !self.browser_cdp.is_closed() {
            let _ = self
                .browser_cdp
                .call_with_timeout("Browser.close", json!({}), BROWSER_CLOSE_RPC_TIMEOUT)
                .await;
        }
        let _ = self.browser_cdp.close().await;
        if let Err(err) = self.process.terminate(GRACE_SHUTDOWN_TIMEOUT).await {
            tracing::warn!(
                pid = self.pid,
                error = %err,
                "failed to terminate shared Chromium host cleanly"
            );
        }
        if probe_os_processes {
            sweep_profile_helper_processes(&self.profile_dir).await;
        }
        if let Err(err) = tokio::fs::remove_dir_all(&self.profile_dir).await
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(
                path = %self.profile_dir.display(),
                error = %err,
                "failed to remove ephemeral shared Chromium profile directory"
            );
        }
    }
}

enum LiveBrowserRuntime {
    Chromium {
        profile_dir: PathBuf,
        debug_port: u16,
        driver: Arc<ChromiumCdpDriver>,
        process: Arc<dyn ManagedBrowserProcess>,
        tabs: tabs::ChromiumTabs,
        downloads: Option<crate::downloads::HandDownloads>,
    },
    PooledChromium {
        pool: ChromiumHostPool,
        host: Arc<SharedChromiumHost>,
        browser_context_id: String,
        target_id: String,
        driver: Arc<ChromiumCdpDriver>,
        tabs: tabs::ChromiumTabs,
        downloads: Option<crate::downloads::HandDownloads>,
    },
    NativeEco {
        driver: Arc<NativeHttpEcoDriver>,
    },
    ExternalEco {
        engine: BrowserEngine,
        driver: Arc<EcoCdpDriver>,
        child: Arc<TokioMutex<Option<tokio::process::Child>>>,
        pid: u32,
        profile_dir: Option<PathBuf>,
    },
    #[cfg(test)]
    Stub {
        driver: Arc<dyn BrowserDriver>,
    },
}

impl LiveBrowserRuntime {
    fn chromium(
        profile_dir: PathBuf,
        debug_port: u16,
        driver: Arc<ChromiumCdpDriver>,
        process: Arc<dyn ManagedBrowserProcess>,
    ) -> Self {
        Self::Chromium {
            profile_dir,
            debug_port,
            tabs: tabs::ChromiumTabs::dedicated(debug_port, &driver),
            driver,
            process,
            downloads: None,
        }
    }

    fn driver(&self) -> LiveHandDriver {
        match self {
            Self::Chromium { driver, .. } | Self::PooledChromium { driver, .. } => {
                LiveHandDriver::Chromium(Arc::clone(driver))
            }
            Self::NativeEco { driver } => LiveHandDriver::NativeEco(Arc::clone(driver)),
            Self::ExternalEco { driver, .. } => LiveHandDriver::ExternalEco(Arc::clone(driver)),
            #[cfg(test)]
            Self::Stub { driver } => LiveHandDriver::Stub(Arc::clone(driver)),
        }
    }

    fn pid(&self) -> Option<u32> {
        match self {
            Self::Chromium { process, .. } => Some(process.pid()),
            Self::PooledChromium { host, .. } => Some(host.pid),
            Self::NativeEco { .. } => None,
            Self::ExternalEco { pid, .. } => Some(*pid),
            #[cfg(test)]
            Self::Stub { .. } => None,
        }
    }

    fn shared_host_active_hands(&self) -> usize {
        match self {
            Self::PooledChromium { host, .. } => host.active_hands.load(Ordering::SeqCst).max(1),
            Self::Chromium { .. } | Self::NativeEco { .. } | Self::ExternalEco { .. } => 1,
            #[cfg(test)]
            Self::Stub { .. } => 1,
        }
    }

    const fn engine(&self) -> BrowserEngine {
        match self {
            Self::Chromium { .. } | Self::PooledChromium { .. } => BrowserEngine::Chromium,
            Self::NativeEco { .. } => BrowserEngine::NativeHttpEco,
            Self::ExternalEco { engine, .. } => *engine,
            #[cfg(test)]
            Self::Stub { .. } => BrowserEngine::Chromium,
        }
    }

    fn cleanup_entry(&self) -> Option<CleanupEntry> {
        match self {
            Self::Chromium {
                profile_dir,
                process,
                ..
            } => Some(CleanupEntry {
                pid: process.pid(),
                profile_dir: Some(profile_dir.clone()),
            }),
            Self::PooledChromium { host, .. } => Some(CleanupEntry {
                pid: host.pid,
                profile_dir: Some(host.profile_dir.clone()),
            }),
            Self::NativeEco { .. } => None,
            Self::ExternalEco {
                pid, profile_dir, ..
            } => Some(CleanupEntry {
                pid: *pid,
                profile_dir: profile_dir.clone(),
            }),
            #[cfg(test)]
            Self::Stub { .. } => None,
        }
    }

    async fn cleanup(self, probe_os_processes: bool) {
        match self {
            Self::Chromium {
                profile_dir,
                driver,
                process,
                downloads,
                ..
            } => {
                if let Some(downloads) = downloads {
                    downloads.shutdown().await;
                }
                cleanup_unregistered_hand(&driver, &process, &profile_dir, probe_os_processes)
                    .await;
            }
            Self::PooledChromium {
                pool,
                host,
                browser_context_id,
                target_id,
                driver,
                downloads,
                ..
            } => {
                if let Some(downloads) = downloads {
                    downloads.shutdown().await;
                }
                if let Err(err) = driver.close().await {
                    tracing::debug!(error = %err, "ignoring CDP page close error during pooled hand teardown");
                }
                release_pooled_browser_context(
                    &pool,
                    &host,
                    &browser_context_id,
                    &target_id,
                    probe_os_processes,
                )
                .await;
            }
            Self::NativeEco { driver } => {
                let _ = driver.close().await;
            }
            Self::ExternalEco {
                driver,
                child,
                pid,
                profile_dir,
                ..
            } => {
                cleanup_external_eco_runtime(
                    &driver,
                    &child,
                    pid,
                    profile_dir.as_deref(),
                    probe_os_processes,
                )
                .await;
            }
            #[cfg(test)]
            Self::Stub { driver } => {
                let _ = driver.close().await;
            }
        }
    }
}

impl fmt::Debug for LiveBrowserRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Chromium {
                profile_dir,
                process,
                ..
            } => f
                .debug_struct("LiveBrowserRuntime::Chromium")
                .field("pid", &process.pid())
                .field("profile_dir", profile_dir)
                .finish_non_exhaustive(),
            Self::PooledChromium {
                host,
                browser_context_id,
                target_id,
                ..
            } => f
                .debug_struct("LiveBrowserRuntime::PooledChromium")
                .field("pid", &host.pid)
                .field("browser_context_id", browser_context_id)
                .field("target_id", target_id)
                .finish_non_exhaustive(),
            Self::NativeEco { .. } => f
                .debug_struct("LiveBrowserRuntime::NativeEco")
                .field("engine", &BrowserEngine::NativeHttpEco)
                .finish_non_exhaustive(),
            Self::ExternalEco {
                engine,
                pid,
                profile_dir,
                ..
            } => f
                .debug_struct("LiveBrowserRuntime::ExternalEco")
                .field("engine", engine)
                .field("pid", pid)
                .field("profile_dir", profile_dir)
                .finish_non_exhaustive(),
            #[cfg(test)]
            Self::Stub { .. } => f
                .debug_struct("LiveBrowserRuntime::Stub")
                .finish_non_exhaustive(),
        }
    }
}

struct LiveHandEntry {
    hand_id: HandId,
    runtime: RwLock<Option<LiveBrowserRuntime>>,
    op_lock: TokioMutex<()>,
    cancel: CancellationToken,
    meta: RwLock<LiveHandMeta>,
}

impl LiveHandEntry {
    fn ensure_open(&self) -> SahasraResult<()> {
        if self.cancel.is_cancelled() {
            return Err(SahasraError::HandNotFound(self.hand_id.to_string()));
        }
        Ok(())
    }

    async fn current_driver(&self) -> SahasraResult<LiveHandDriver> {
        let guard = self.runtime.read().await;
        if let Some(
            LiveBrowserRuntime::Chromium { driver, .. }
            | LiveBrowserRuntime::PooledChromium { driver, .. },
        ) = guard.as_ref()
            && driver.client().is_closed()
        {
            return Err(SahasraError::ProtocolError(
                "active Chromium page disconnected; list and select an available tab, or open a new one".to_owned(),
            ));
        }
        guard
            .as_ref()
            .map(LiveBrowserRuntime::driver)
            .ok_or(SahasraError::InvalidStateTransition {
                from: HandState::Hibernated,
                to: HandState::Running,
            })
    }
}

impl fmt::Debug for LiveHandEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pid = self
            .runtime
            .try_read()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(LiveBrowserRuntime::pid));
        f.debug_struct("LiveHandEntry")
            .field("hand_id", &self.hand_id)
            .field("pid", &pid)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct LiveStore {
    next_hand_seq: u64,
    next_audit_seq: u64,
    last_audit_hash: String,
    hands: BTreeMap<HandId, Arc<LiveHandEntry>>,
    swarms: BTreeMap<String, SwarmRunStatus>,
    swarm_enclaves: HashMap<String, Vec<String>>,
    audit_chain: VecDeque<SignedAuditEntry>,
    enclave_cookies: BTreeMap<String, Vec<CookieRecord>>,
}

enum LiveBrowserTarget {
    Chromium,
    NativeEco,
    ExternalEco(BrowserEngine, PathBuf),
}

const EXTERNAL_ECO_ENGINES: [BrowserEngine; 3] = [
    BrowserEngine::Obscura,
    BrowserEngine::Moli,
    BrowserEngine::Lightpanda,
];

struct ValidatedCreateHand {
    name: String,
    enclave: String,
    url: Option<String>,
    engine_mode: EngineMode,
    engine: Option<BrowserEngine>,
    interaction_mode: InteractionMode,
}

struct AdmittedCreateHand {
    validated: ValidatedCreateHand,
    req_auth: RequestAuthContext,
    estimated_ram_mb: u64,
    target: OverflowTarget,
    spawn_guard: InFlightSpawnGuard,
}

struct LaunchedHandRegistration {
    hand_id: HandId,
    validated: ValidatedCreateHand,
    estimated_ram_mb: u64,
    target: OverflowTarget,
    runtime: LiveBrowserRuntime,
    summary_url: Option<String>,
    summary_title: Option<String>,
    rss_mb: u64,
}

#[derive(Debug, Clone, Default)]
struct PageReadyMetadata {
    url: String,
    title: Option<String>,
}

struct BrowserNavOutcome {
    result: SahasraResult<Option<PageReadyMetadata>>,
    net_audit: Option<AuditRecord>,
}

struct RestoredStorageCounts {
    url_preserved: bool,
    cookies_restored: usize,
    local_storage_restored: usize,
}

struct LiveMigrationOutcome {
    noop: bool,
    previous_state: HandState,
    from_mode: EngineMode,
    to_mode: EngineMode,
    from_engine: BrowserEngine,
    summary: HandSummary,
    storage: StorageSnapshot,
    restored: RestoredStorageCounts,
}

trait SpawnGuardHooks: Send {
    fn record_profile_dir(&mut self, dir: PathBuf);
    fn record_pid(&mut self, pid: u32);
}

/// RAII guard ensuring in-flight Hand spawn slots, child processes, and profile directories
/// are cleaned up if `create_hand` errors or is cancelled mid-flight.
struct InFlightSpawnGuard {
    in_flight: Arc<AtomicUsize>,
    profile_dir: Option<PathBuf>,
    pid: Option<u32>,
    probe_os_processes: bool,
    armed: bool,
}

impl InFlightSpawnGuard {
    fn new(in_flight: Arc<AtomicUsize>, probe_os_processes: bool) -> Self {
        in_flight.fetch_add(1, Ordering::SeqCst);
        Self {
            in_flight,
            profile_dir: None,
            pid: None,
            probe_os_processes,
            armed: true,
        }
    }

    fn set_profile_dir(&mut self, dir: PathBuf) {
        self.profile_dir = Some(dir);
    }

    fn set_pid(&mut self, pid: u32) {
        self.pid = Some(pid);
    }

    fn disarm(&mut self) {
        if self.armed {
            self.armed = false;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl SpawnGuardHooks for InFlightSpawnGuard {
    fn record_profile_dir(&mut self, dir: PathBuf) {
        self.set_profile_dir(dir);
    }

    fn record_pid(&mut self, pid: u32) {
        self.set_pid(pid);
    }
}

impl Drop for InFlightSpawnGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if self.probe_os_processes
                && let Some(pid) = self.pid
            {
                terminate_pid_best_effort(pid);
            }
            if let Some(dir) = &self.profile_dir {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
}

/// Lightweight RAII cleanup guard for replacement spawns during in-place live migration
/// (does not alter `in_flight_creates` so migrating at `max_concurrent_hands == 1` succeeds).
struct MigrationSpawnGuard {
    profile_dir: Option<PathBuf>,
    pid: Option<u32>,
    probe_os_processes: bool,
    armed: bool,
}

impl MigrationSpawnGuard {
    const fn new(probe_os_processes: bool) -> Self {
        Self {
            profile_dir: None,
            pid: None,
            probe_os_processes,
            armed: true,
        }
    }

    fn set_profile_dir(&mut self, dir: PathBuf) {
        self.profile_dir = Some(dir);
    }

    fn set_pid(&mut self, pid: u32) {
        self.pid = Some(pid);
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl SpawnGuardHooks for MigrationSpawnGuard {
    fn record_profile_dir(&mut self, dir: PathBuf) {
        self.set_profile_dir(dir);
    }

    fn record_pid(&mut self, pid: u32) {
        self.set_pid(pid);
    }
}

impl Drop for MigrationSpawnGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            if self.probe_os_processes
                && let Some(pid) = self.pid
            {
                terminate_pid_best_effort(pid);
            }
            if let Some(dir) = &self.profile_dir {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
}

/// Live Chromium [`ControlPlaneBackend`] driving real headless Chrome/Chromium processes
/// over native Chrome DevTools Protocol (CDP) WebSockets.
///
/// Each Hand receives an isolated ephemeral debugging port and user-data directory so
/// concurrent Hands never collide on Chromium's `SingletonLock`. Full process-tree RSS is
/// sampled live on Unix via `ps -axo pid=,ppid=,rss=` (aggregating the browser process and
/// all descendant renderer/GPU/utility helpers, with [`SysinfoMemorySampler`] fallback).
///
/// Always prefer calling [`Self::shutdown`] before dropping to gracefully close CDP sessions,
/// terminate and reap Chromium child processes, and clean up per-Hand profile directories.
/// [`Drop`] also performs best-effort synchronous cleanup as a safety net.
pub struct LiveChromiumBackend {
    config: StdRwLock<GlobalConfig>,
    socket_path: String,
    enclaves_dir: PathBuf,
    started_at: Instant,
    entitlement_gate: EntitlementGate,
    license_path: Option<String>,
    auth_provider: Arc<dyn AuthProvider>,
    audit_sink: Arc<dyn AuditSink>,
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    overflow_scheduler: Arc<dyn OverflowScheduler>,
    events: broadcast::Sender<DaemonEvent>,
    audit_capacity: usize,
    launcher: Arc<dyn ProcessLauncher>,
    memory_sampler: Arc<SysinfoMemorySampler>,
    rss_refresh: TokioMutex<()>,
    // Order final capacity checks and publication across creates and wakes.
    // Browser launch, restoration, OS sampling and cleanup stay outside.
    launch_commit: TokioMutex<()>,
    probe_os_processes: bool,
    in_flight_creates: Arc<AtomicUsize>,
    next_takeover_seq: AtomicU64,
    shutting_down: AtomicBool,
    store: Arc<RwLock<LiveStore>>,
    recordings: TokioMutex<HashMap<HandId, LiveCdpRecorderSession>>,
    chromium_pool: ChromiumHostPool,
    cleanup_registry: Arc<StdMutex<BTreeMap<HandId, CleanupEntry>>>,
    vault: Option<VaultPersistence>,
    vault_owns_audit_sink: bool,
    net_guard: Arc<NetPolicyGuard>,
    swarm_bridge: StdRwLock<SwarmRunnerBridge>,
    phase456: Phase456Manager,
    phase7: Phase7EcosystemManager,
    dag_checkpoint_dir: Option<PathBuf>,
    eco_binary_overrides: HashMap<BrowserEngine, PathBuf>,
    disable_external_eco: Option<bool>,
}

impl fmt::Debug for LiveChromiumBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveChromiumBackend")
            .field("config", &self.current_config_snapshot())
            .field("socket_path", &self.socket_path)
            .field("enclaves_dir", &self.enclaves_dir)
            .field("edition", &self.phase7.license().edition())
            .field("license_path", &self.license_path)
            .field("audit_capacity", &self.audit_capacity)
            .field("has_vault", &self.vault.is_some())
            .field("dag_checkpoint_dir", &self.dag_checkpoint_dir)
            .field("shutting_down", &self.shutting_down.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl Drop for LiveChromiumBackend {
    fn drop(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        if let Ok(mut store) = self.store.try_write() {
            store.hands.clear();
        }
        let entries = {
            let mut reg = self
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *reg)
        };
        let mut killed_pids = HashSet::new();
        let mut removed_dirs = HashSet::new();
        for (_, entry) in entries {
            if self.probe_os_processes && killed_pids.insert(entry.pid) {
                terminate_pid_best_effort(entry.pid);
            }
            if let Some(dir) = entry.profile_dir
                && removed_dirs.insert(dir.clone())
            {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }
}

impl LiveChromiumBackend {
    /// Creates a new [`LiveChromiumBackend`] configured with Community Edition defaults.
    pub fn new(config: GlobalConfig, socket_path: impl Into<String>) -> Self {
        let (events, _) = broadcast::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        let entitlement_gate = EntitlementGate::community();
        let auth_provider: Arc<dyn AuthProvider> =
            Arc::new(LocalUidAuthProvider::community_default());
        let audit_sink: Arc<dyn AuditSink> = Arc::new(NoopAuditSink);
        let policy_hook: Arc<dyn PolicyEnforcementHook> = Arc::new(DefaultPolicyHook);
        let net_guard = Arc::new(NetPolicyGuard::new());
        let swarm_bridge = SwarmRunnerBridge::new(
            entitlement_gate.clone(),
            SwarmSchedulerConfig::default(),
            events.clone(),
            Arc::clone(&policy_hook),
            Arc::clone(&net_guard),
            Arc::clone(&auth_provider),
            Arc::clone(&audit_sink),
        );
        let phase456 = Phase456Manager::new(
            events.clone(),
            Arc::clone(&policy_hook),
            Arc::clone(&net_guard),
            Arc::clone(&auth_provider),
            Arc::clone(&audit_sink),
        );
        let phase7 = Phase7EcosystemManager::new(entitlement_gate.clone(), None)
            .with_allow_live_desktop_mutations(config.allow_live_desktop_mutations)
            .with_require_rbac(config.require_rbac);

        Self {
            config: StdRwLock::new(config),
            socket_path: socket_path.into(),
            enclaves_dir: default_temp_enclaves_dir(),
            started_at: Instant::now(),
            entitlement_gate,
            license_path: None,
            auth_provider,
            audit_sink,
            policy_hook,
            overflow_scheduler: Arc::new(LocalOnlyOverflowScheduler),
            events,
            audit_capacity: DEFAULT_AUDIT_CAPACITY,
            launcher: Arc::new(TokioProcessLauncher::new()),
            memory_sampler: Arc::new(SysinfoMemorySampler::new()),
            rss_refresh: TokioMutex::new(()),
            launch_commit: TokioMutex::new(()),
            probe_os_processes: true,
            in_flight_creates: Arc::new(AtomicUsize::new(0)),
            next_takeover_seq: AtomicU64::new(0),
            shutting_down: AtomicBool::new(false),
            store: Arc::new(RwLock::new(LiveStore::default())),
            recordings: TokioMutex::new(HashMap::new()),
            chromium_pool: ChromiumHostPool::default(),
            cleanup_registry: Arc::new(StdMutex::new(BTreeMap::new())),
            vault: None,
            vault_owns_audit_sink: false,
            net_guard,
            swarm_bridge: StdRwLock::new(swarm_bridge),
            phase456,
            phase7,
            dag_checkpoint_dir: None,
            eco_binary_overrides: HashMap::new(),
            disable_external_eco: None,
        }
    }

    /// Opens a file-backed SQLite WAL vault at `vault_path`, loads persisted enclave policies
    /// into [`NetPolicyGuard`], ensures `config.default_enclave` is persisted and registered,
    /// and returns a vault-backed [`LiveChromiumBackend`].
    ///
    /// Per-Hand Chromium profile directories default to `<vault_parent>/enclaves/<enclave>/profiles/`
    /// and can be overridden with [`Self::with_enclaves_dir`].
    pub async fn open_with_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
        vault_path: &Path,
    ) -> SahasraResult<Self> {
        let vault = VaultPersistence::open(vault_path).await?;
        let vault_parent = vault_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        let enclaves_dir =
            vault_parent.map_or_else(default_temp_enclaves_dir, |parent| parent.join("enclaves"));
        let mut backend =
            Self::init_with_vault(config, socket_path.into(), enclaves_dir, vault).await?;
        backend.rehydrate_hibernated_hands().await?;
        if let Some(parent) = vault_parent {
            backend = backend.with_dag_checkpoint_dir(parent.join("dag_checkpoints"));
        }
        Ok(backend)
    }

    async fn rehydrate_hibernated_hands(&self) -> SahasraResult<()> {
        let Some(vault) = &self.vault else {
            return Ok(());
        };
        let hands = vault.store().list_hands(None, None).await?;
        let mut store = self.store.write().await;
        for mut summary in hands {
            let hand_id = summary.hand_id.clone();
            if let Some(seq) = hand_id
                .as_str()
                .strip_prefix('h')
                .and_then(|s| s.parse().ok())
            {
                store.next_hand_seq = store.next_hand_seq.max(seq);
            }
            if summary.state != HandState::Hibernated || summary.kind != HandKind::Browser {
                continue;
            }
            summary.pid = None;
            summary.rss_mb = 0;
            store.hands.insert(
                hand_id.clone(),
                Arc::new(LiveHandEntry {
                    hand_id,
                    runtime: RwLock::new(None),
                    op_lock: TokioMutex::new(()),
                    cancel: CancellationToken::new(),
                    meta: RwLock::new(LiveHandMeta {
                        runtime_id: memory::next_runtime_id(),
                        previous_interaction_mode: summary.interaction_mode,
                        summary,
                        agent_queue_frozen: false,
                        takeover_token: None,
                        human_note: None,
                        hibernated_checkpoint: None,
                    }),
                }),
            );
        }
        Ok(())
    }

    /// Opens an in-memory SQLite vault, ensures `config.default_enclave` is persisted and
    /// registered, and returns a vault-backed [`LiveChromiumBackend`].
    pub async fn in_memory_with_vault(
        config: GlobalConfig,
        socket_path: impl Into<String>,
    ) -> SahasraResult<Self> {
        let vault = VaultPersistence::open_in_memory().await?;
        Self::init_with_vault(
            config,
            socket_path.into(),
            default_temp_enclaves_dir(),
            vault,
        )
        .await
    }

    async fn init_with_vault(
        config: GlobalConfig,
        socket_path: String,
        enclaves_dir: PathBuf,
        vault: VaultPersistence,
    ) -> SahasraResult<Self> {
        let persisted = vault.list_enclaves().await?;
        let net_guard = Arc::new(NetPolicyGuard::with_enclaves(persisted)?);

        if vault.get_enclave(&config.default_enclave).await?.is_none() {
            let default_cfg = EnclaveConfig::default_for(&config.default_enclave);
            default_cfg.validate()?;
            vault.persist_enclave(&default_cfg).await?;
            net_guard.register_enclave(default_cfg).await?;
        }

        let persisted_tokens = vault.list_rbac_tokens().await?;
        let persisted_fleet_nodes = vault.list_fleet_nodes().await?;

        let backend = Self::new(config, socket_path)
            .with_enclaves_dir(enclaves_dir)
            .with_net_guard(net_guard)
            .with_vault(vault);
        let _ = backend.phase7.rbac().hydrate_tokens(persisted_tokens)?;
        let _ = backend
            .phase7
            .fleet()
            .hydrate_nodes(persisted_fleet_nodes)?;
        Ok(backend)
    }

    fn build_swarm_bridge(&self, gate: EntitlementGate) -> SwarmRunnerBridge {
        SwarmRunnerBridge::new(
            gate,
            SwarmSchedulerConfig::default(),
            self.events.clone(),
            Arc::clone(&self.policy_hook),
            Arc::clone(&self.net_guard),
            Arc::clone(&self.auth_provider),
            Arc::clone(&self.audit_sink),
        )
    }

    fn refresh_swarm_bridge_gate(&self) {
        let bridge = self.build_swarm_bridge(self.phase7.license().current_gate());
        *self
            .swarm_bridge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = bridge;
    }

    fn rebuild_swarm_bridge(&mut self) {
        self.entitlement_gate = self.phase7.license().current_gate();
        let bridge = self.build_swarm_bridge(self.entitlement_gate.clone());
        *self
            .swarm_bridge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = bridge;
        let mut phase456 = Phase456Manager::new(
            self.events.clone(),
            Arc::clone(&self.policy_hook),
            Arc::clone(&self.net_guard),
            Arc::clone(&self.auth_provider),
            Arc::clone(&self.audit_sink),
        );
        if let Some(dir) = self.dag_checkpoint_dir.clone() {
            phase456 = phase456.with_dag_checkpoint_dir(dir);
        }
        self.phase456 = phase456;
    }

    /// Configures a durable directory for atomic `<run_id>.dag.json` workflow DAG checkpoints.
    pub fn with_dag_checkpoint_dir(mut self, dir: PathBuf) -> Self {
        self.dag_checkpoint_dir = Some(dir);
        self.rebuild_swarm_bridge();
        self
    }

    /// Sets the root enclaves directory used to isolate per-Hand Chromium profile directories.
    pub fn with_enclaves_dir(mut self, enclaves_dir: PathBuf) -> Self {
        self.enclaves_dir = enclaves_dir;
        self
    }

    /// Overrides the active [`EntitlementGate`].
    pub fn with_entitlement_gate(mut self, gate: EntitlementGate) -> Self {
        self.phase7.license().set_gate(gate.clone());
        self.entitlement_gate = gate;
        self.rebuild_swarm_bridge();
        self
    }

    /// Sets the reported license file path returned by `GET /v1/license`.
    pub fn with_license_path(mut self, license_path: Option<String>) -> Self {
        self.phase7.license().set_license_path(license_path.clone());
        self.license_path = license_path;
        self
    }

    /// Decodes and registers an additional trusted Ed25519 verifying key for offline license checks.
    pub fn with_license_key_b64(
        self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> SahasraResult<Self> {
        self.phase7
            .license()
            .register_key_b64(key_id, verifying_key_b64)?;
        Ok(self)
    }

    /// Decodes and registers an additional trusted Ed25519 verifying key at runtime.
    pub fn register_license_key_b64(
        &self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> SahasraResult<()> {
        self.phase7
            .license()
            .register_key_b64(key_id, verifying_key_b64)
    }

    /// Returns a reference to the unified Phase 4–7 [`Phase7EcosystemManager`].
    pub const fn phase7(&self) -> &Phase7EcosystemManager {
        &self.phase7
    }

    /// Explicitly permits or forbids live OS desktop mutations (`use_mock = false`).
    pub fn with_allow_live_desktop_mutations(self, allow: bool) -> Self {
        self.config
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .allow_live_desktop_mutations = allow;
        self.phase7.set_allow_live_desktop_mutations(allow);
        self
    }

    /// Explicitly enables or disables strict bearer-token RBAC (`require_rbac`).
    pub fn with_require_rbac(self, require: bool) -> Self {
        self.config
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .require_rbac = require;
        self.phase7.set_require_rbac(require);
        self
    }

    /// Overrides the [`AuthProvider`] extension hook.
    pub fn with_auth_provider(mut self, auth_provider: Arc<dyn AuthProvider>) -> Self {
        self.auth_provider = auth_provider;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`AuditSink`] extension hook.
    pub fn with_audit_sink(mut self, audit_sink: Arc<dyn AuditSink>) -> Self {
        self.audit_sink = audit_sink;
        self.vault_owns_audit_sink = false;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`PolicyEnforcementHook`] extension hook.
    pub fn with_policy_hook(mut self, policy_hook: Arc<dyn PolicyEnforcementHook>) -> Self {
        self.policy_hook = policy_hook;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the [`OverflowScheduler`] extension hook.
    pub fn with_overflow_scheduler(
        mut self,
        overflow_scheduler: Arc<dyn OverflowScheduler>,
    ) -> Self {
        self.overflow_scheduler = overflow_scheduler;
        self
    }

    /// Overrides the bounded in-memory audit ring buffer capacity.
    pub fn with_audit_capacity(mut self, capacity: usize) -> Self {
        self.audit_capacity = capacity;
        self
    }

    /// Attaches a [`VaultPersistence`] store and wires its SQLite-backed [`AuditSink`].
    pub fn with_vault(mut self, vault: VaultPersistence) -> Self {
        self.audit_sink = vault.audit_sink();
        self.vault = Some(vault);
        self.vault_owns_audit_sink = true;
        self.rebuild_swarm_bridge();
        self
    }

    /// Overrides the active [`NetPolicyGuard`] registry.
    pub fn with_net_guard(mut self, net_guard: Arc<NetPolicyGuard>) -> Self {
        self.net_guard = net_guard;
        self.rebuild_swarm_bridge();
        self
    }

    /// Registers an explicit external Eco CDP executable override for `engine`
    /// (`Obscura`, `Moli`, or `Lightpanda`), bypassing ambient `PATH`/env lookup.
    pub fn with_eco_binary_override(mut self, engine: BrowserEngine, path: PathBuf) -> Self {
        if engine.engine_mode() == EngineMode::Eco {
            self.eco_binary_overrides.insert(engine, path);
        }
        self
    }

    /// Explicitly disables or enables external Eco CDP subprocess launching on this backend.
    pub const fn with_disable_external_eco(mut self, disable: bool) -> Self {
        self.disable_external_eco = Some(disable);
        self
    }

    #[cfg(test)]
    fn with_launcher(mut self, launcher: Arc<dyn ProcessLauncher>) -> Self {
        self.launcher = launcher;
        self.probe_os_processes = false;
        self
    }

    /// Returns a reference to the attached [`VaultPersistence`] store, if configured.
    pub const fn vault(&self) -> Option<&VaultPersistence> {
        self.vault.as_ref()
    }

    /// Returns a reference to the active [`NetPolicyGuard`] enclave policy registry.
    pub const fn net_guard(&self) -> &Arc<NetPolicyGuard> {
        &self.net_guard
    }

    /// Validates and registers `enclave` in [`NetPolicyGuard`] and persists it to
    /// [`VaultPersistence`] when vault persistence is enabled.
    pub async fn register_enclave(&self, enclave: EnclaveConfig) -> SahasraResult<()> {
        self.net_guard.register_enclave(enclave.clone()).await?;
        if let Some(vault) = &self.vault {
            vault.persist_enclave(&enclave).await?;
        }
        Ok(())
    }

    /// Returns a clone of the broadcast sender for daemon events.
    pub fn event_sender(&self) -> broadcast::Sender<DaemonEvent> {
        self.events.clone()
    }

    /// Gracefully closes all active CDP drivers, terminates and reaps every managed Chromium
    /// process, shuts down Phase 4–6 enclave proxies, and cleans up isolated per-Hand profile
    /// directories.
    ///
    /// Safe to call multiple times; subsequent calls are no-ops once all Hands are drained.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_and_count().await;
    }

    async fn shutdown_and_count(&self) -> usize {
        self.shutting_down.store(true, Ordering::SeqCst);

        {
            let mut recordings = self.recordings.lock().await;
            for (_, session) in recordings.drain() {
                session.abort();
            }
        }

        let entries: Vec<Arc<LiveHandEntry>> = {
            let mut store = self.store.write().await;
            store
                .hands
                .split_off(&HandId::new(String::new()))
                .into_values()
                .collect()
        };

        for entry in &entries {
            entry.cancel.cancel();
        }
        let closed_events = join_all(entries.into_iter().map(|entry| async move {
            let _op_guard = entry.op_lock.lock().await;
            let previous_state = entry.meta.read().await.summary.state;
            terminate_live_hand(
                Arc::clone(&entry),
                Arc::clone(&self.cleanup_registry),
                self.probe_os_processes,
            )
            .await;
            if previous_state.is_terminal() || previous_state == HandState::Hibernated {
                return None;
            }
            Some(close_live_hand_meta(&entry).await)
        }))
        .await;
        let probe_os_processes = self.probe_os_processes;

        let remaining_hosts = self.chromium_pool.drain().await;
        for host in remaining_hosts {
            host.shutdown_host(probe_os_processes).await;
        }

        let leftovers = {
            let mut reg = self
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *reg)
        };
        let mut killed_pids = HashSet::new();
        let mut removed_dirs = HashSet::new();
        for (_, entry) in leftovers {
            if self.probe_os_processes && killed_pids.insert(entry.pid) {
                terminate_pid_best_effort(entry.pid);
            }
            if let Some(dir) = entry.profile_dir
                && removed_dirs.insert(dir.clone())
            {
                let _ = tokio::fs::remove_dir_all(&dir).await;
            }
        }

        let mut closed_hands = 0;
        for (previous_state, summary) in closed_events.into_iter().flatten() {
            closed_hands += 1;
            self.emit_event(DaemonEvent::HandStateChanged {
                hand_id: summary.hand_id.clone(),
                from: previous_state,
                to: HandState::Closed,
                interaction_mode: summary.interaction_mode,
                url: summary.url.clone(),
                rss_mb: 0,
                reason: Some("daemon shutting down".to_owned()),
                timestamp: summary.updated_at,
            });
            if let Some(vault) = &self.vault
                && let Err(err) = vault.store().commit_hand_session(&summary, None).await
            {
                tracing::warn!(
                    hand_id = %summary.hand_id,
                    error = %err,
                    "failed to persist closed hand during shutdown"
                );
            }
        }

        self.phase456.shutdown_all().await;
        closed_hands
    }

    async fn resolve_request_auth(&self) -> SahasraResult<RequestAuthContext> {
        if let Some(ctx) = current_request_auth() {
            return Ok(ctx);
        }
        let auth = self.auth_provider.authenticate(None).await?;
        Ok(RequestAuthContext::local_unscoped(
            auth,
            CallerSource::HumanLocal,
        ))
    }

    async fn check_enclave_access(
        &self,
        req_auth: &RequestAuthContext,
        enclave: &str,
        action: Option<&PolicyAction>,
    ) -> SahasraResult<EnclaveConfig> {
        req_auth.require_enclave(enclave)?;
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        if let Some(act) = action {
            enforce_policy_or_deny(
                &*self.policy_hook,
                &req_auth.auth,
                req_auth.caller_source,
                &enclave_cfg,
                act,
            )
            .await?;
        } else if !self
            .policy_hook
            .is_enclave_visible(req_auth.caller_source, &enclave_cfg)
        {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{enclave}` is not accessible to caller source `{:?}`",
                req_auth.caller_source
            )));
        }
        Ok(enclave_cfg)
    }

    async fn record_audit(&self, record: AuditRecord) -> SahasraResult<()> {
        if self.audit_capacity > 0 {
            let mut store = self.store.write().await;
            let seq = store.next_audit_seq;
            let prev_hash = if seq == 0 {
                GENESIS_PREV_HASH.to_owned()
            } else {
                store.last_audit_hash.clone()
            };
            let signed = sign_audit_entry(seq, &prev_hash, &record);
            store.next_audit_seq = seq.saturating_add(1);
            store.last_audit_hash.clone_from(&signed.entry_hash);
            while store.audit_chain.len() >= self.audit_capacity {
                store.audit_chain.pop_front();
            }
            store.audit_chain.push_back(signed);
        }

        self.audit_sink.record(&record).await?;
        let _ = self.events.send(DaemonEvent::AuditLogged { record });
        Ok(())
    }

    fn emit_event(&self, event: DaemonEvent) {
        let _ = self.events.send(event);
    }

    async fn enforce_network_url(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
        actor: &str,
    ) -> SahasraResult<()> {
        match self.net_guard.check_url(enclave, url, hand_id, actor).await {
            Ok((_, net_audit)) => {
                self.record_audit(net_audit).await?;
                Ok(())
            }
            Err((blocked, net_audit)) => {
                self.record_audit(net_audit).await?;
                Err(blocked)
            }
        }
    }

    async fn persist_hand_and_checkpoint(
        &self,
        summary: &HandSummary,
        effective_url: &str,
        metadata: Value,
    ) -> SahasraResult<()> {
        if let Some(vault) = &self.vault {
            let checkpoint = SessionCheckpoint::new(
                summary.hand_id.clone(),
                &summary.enclave,
                effective_url,
                json!([]),
                json!({}),
                metadata,
            );
            vault
                .store()
                .commit_hand_session(summary, Some(&checkpoint))
                .await?;
        }
        Ok(())
    }

    fn current_config_snapshot(&self) -> GlobalConfig {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn check_capacity_limits(
        &self,
        active_hands: usize,
        used_mb: u64,
        requested_mb: u64,
        enforce_ram: bool,
    ) -> SahasraResult<()> {
        let cfg = self.current_config_snapshot();
        let gate = self.phase7.license().current_gate();
        if active_hands >= cfg.max_concurrent_hands {
            if matches!(
                cfg.overflow_mode,
                OverflowMode::CloudOnPressure | OverflowMode::CloudOnly
            ) {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: cfg.max_ram_mb,
            });
        }
        if enforce_ram && used_mb.saturating_add(requested_mb) > cfg.max_ram_mb {
            if cfg.overflow_mode == OverflowMode::CloudOnPressure {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb,
                used_mb,
                limit_mb: cfg.max_ram_mb,
            });
        }
        Ok(())
    }

    fn build_ram_pressure_warning(
        &self,
        used_mb: u64,
        active_hands: usize,
        affected_hands: Vec<HandId>,
        timestamp: DateTime<Utc>,
    ) -> Option<DaemonEvent> {
        let limit_mb = self.current_config_snapshot().max_ram_mb;
        if limit_mb == 0 {
            return None;
        }
        if used_mb.saturating_mul(100) < limit_mb.saturating_mul(RAM_PRESSURE_SOFT_PCT) {
            return None;
        }
        let watermark =
            if used_mb.saturating_mul(100) >= limit_mb.saturating_mul(RAM_PRESSURE_HARD_PCT) {
                "hard"
            } else {
                "soft"
            };
        Some(DaemonEvent::RamPressureWarning {
            used_mb,
            limit_mb,
            active_hands,
            watermark: watermark.to_owned(),
            affected_hands,
            timestamp,
        })
    }

    async fn enforce_action_policies(
        &self,
        req_auth: &RequestAuthContext,
        enclave_cfg: &EnclaveConfig,
        current_url: Option<String>,
        actions: &[ActKind],
    ) -> SahasraResult<()> {
        let mut active_url = current_url;
        for action in actions {
            let policy_action = crate::backend::policy_for_action(action, &mut active_url);
            enforce_policy_or_deny(
                &*self.policy_hook,
                &req_auth.auth,
                req_auth.caller_source,
                enclave_cfg,
                &policy_action,
            )
            .await?;
        }
        Ok(())
    }

    async fn sample_rss_for_pids(&self, pids: &[u32]) -> HashMap<u32, u64> {
        if !self.probe_os_processes {
            return HashMap::new();
        }
        sample_process_tree_rss_mb(pids, Arc::clone(&self.memory_sampler)).await
    }

    async fn snapshot_live_entries(&self) -> Vec<Arc<LiveHandEntry>> {
        let store = self.store.read().await;
        store.hands.values().cloned().collect()
    }

    async fn get_hand_entry(&self, hand_id: &HandId) -> SahasraResult<Arc<LiveHandEntry>> {
        let entries: Vec<Arc<LiveHandEntry>> = {
            let store = self.store.read().await;
            if let Some(exact) = store.hands.get(hand_id) {
                return Ok(Arc::clone(exact));
            }
            store.hands.values().cloned().collect()
        };

        let needle = hand_id.as_str().trim();
        if needle.is_empty() || crate::backend::requires_exact_hand() {
            return Err(SahasraError::HandNotFound(hand_id.to_string()));
        }

        let mut matched: Option<Arc<LiveHandEntry>> = None;
        for entry in entries {
            let meta = entry.meta.read().await;
            if meta.summary.state != HandState::Closed && meta.summary.name == needle {
                if matched.is_some() {
                    return Err(SahasraError::InvalidConfig(format!(
                        "ambiguous hand name `{needle}`; specify exact hand_id"
                    )));
                }
                matched = Some(Arc::clone(&entry));
            }
        }
        matched.ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))
    }

    fn allocate_profile_dir(&self, enclave: &str, hand_id: &HandId) -> PathBuf {
        let nonce = PROFILE_NONCE.fetch_add(1, Ordering::Relaxed);
        self.enclaves_dir
            .join(enclave)
            .join("profiles")
            .join(format!("{hand_id}-p{}-{nonce}", std::process::id()))
    }

    fn next_takeover_token(&self) -> String {
        let seq = self
            .next_takeover_seq
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        format!("tk_{seq}")
    }

    async fn ensure_unique_hand_name(
        entries: &[Arc<LiveHandEntry>],
        name: &str,
        enclave: &str,
        req_auth: &RequestAuthContext,
    ) -> SahasraResult<()> {
        for entry in entries {
            let meta = entry.meta.read().await;
            if meta.summary.state != HandState::Closed && meta.summary.name == name {
                let same_visible_enclave = meta.summary.enclave == enclave
                    && req_auth.allows_enclave(&meta.summary.enclave);
                if same_visible_enclave {
                    return Err(SahasraError::InvalidConfig(format!(
                        "hand name `{name}` is already in use by active hand `{}`; choose a unique name or close `{}` first",
                        meta.summary.hand_id, meta.summary.hand_id
                    )));
                }
                return Err(SahasraError::InvalidConfig(format!(
                    "hand name `{name}` is already in use; choose a unique name"
                )));
            }
        }
        Ok(())
    }

    async fn enforce_act_network_urls(
        &self,
        enclave_name: &str,
        canonical_id: &HandId,
        principal: &str,
        actions: &[ActKind],
    ) -> SahasraResult<()> {
        for action in actions {
            if let ActKind::Navigate { url } = action {
                self.enforce_network_url(
                    enclave_name,
                    url.trim(),
                    Some(canonical_id.clone()),
                    principal,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn persist_and_emit_migration(
        &self,
        hand_id: &HandId,
        outcome: &LiveMigrationOutcome,
        reason: Option<&str>,
    ) -> SahasraResult<()> {
        if let Some(vault) = &self.vault {
            persist_hand_storage(
                vault,
                &outcome.summary,
                &outcome.storage,
                json!({
                    "event": "migrate",
                    "from_mode": outcome.from_mode,
                    "to_mode": outcome.to_mode,
                    "from_engine": outcome.from_engine,
                    "to_engine": outcome.summary.engine,
                    "pid": outcome.summary.pid,
                    "reason": reason,
                }),
            )
            .await?;
        }

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: outcome.previous_state,
            to: outcome.summary.state,
            interaction_mode: outcome.summary.interaction_mode,
            url: outcome.summary.url.clone(),
            rss_mb: outcome.summary.rss_mb,
            reason: reason.map(ToOwned::to_owned).or_else(|| {
                Some(format!(
                    "migrate:{:?}->{:?}",
                    outcome.from_mode, outcome.to_mode
                ))
            }),
            timestamp: outcome.summary.updated_at,
        });
        Ok(())
    }

    async fn admit_create_hand(&self, req: CreateHandRequest) -> SahasraResult<AdmittedCreateHand> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon is shutting down; cannot create new hands".to_owned(),
            ));
        }

        let validated = validate_create_hand_request(req)?;
        let gate = self.phase7.license().current_gate();
        gate.require(CommercialFeature::CoreRuntime)?;
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &validated.enclave,
                Some(&PolicyAction::CreateHand),
            )
            .await?;

        if validated.engine_mode == EngineMode::Eco
            && validated.interaction_mode == InteractionMode::Takeover
        {
            return Err(SahasraError::PolicyDenied(
                "eco engine hands do not support zero-restart takeover".to_owned(),
            ));
        }

        if let Some(ref url) = validated.url {
            enforce_policy_or_deny(
                &*self.policy_hook,
                auth,
                req_auth.caller_source,
                &enclave_cfg,
                &PolicyAction::Navigate { url: url.clone() },
            )
            .await?;
            self.enforce_network_url(&validated.enclave, url, None, &auth.principal)
                .await?;
        }

        let estimated_ram_mb = estimated_ram_mb_for(validated.engine_mode);
        let existing_entries = self.snapshot_live_entries().await;
        Self::ensure_unique_hand_name(
            &existing_entries,
            &validated.name,
            &validated.enclave,
            &req_auth,
        )
        .await?;
        let (active_hands, current_ram_mb) = self.admission_usage().await?;
        let in_flight = self.in_flight_creates.load(Ordering::SeqCst);
        self.check_capacity_limits(
            active_hands.saturating_add(in_flight),
            current_ram_mb,
            estimated_ram_mb,
            false,
        )?;

        let cfg = self.current_config_snapshot();
        let target = self
            .overflow_scheduler
            .schedule(
                &gate,
                &PlacementRequest {
                    enclave: validated.enclave.clone(),
                    estimated_ram_mb,
                    current_ram_mb,
                    max_ram_mb: cfg.max_ram_mb,
                    mode: cfg.overflow_mode,
                },
            )
            .await?;

        let spawn_guard = {
            let store = self.store.write().await;
            if self.shutting_down.load(Ordering::SeqCst) {
                return Err(SahasraError::Internal(
                    "daemon is shutting down; cannot create new hands".to_owned(),
                ));
            }
            let (live_active_hands, live_ram_mb) = active_hands_and_ram(&store).await;
            let live_in_flight = self.in_flight_creates.load(Ordering::SeqCst);
            self.check_capacity_limits(
                live_active_hands.saturating_add(live_in_flight),
                live_ram_mb,
                estimated_ram_mb,
                target == OverflowTarget::Local,
            )?;
            InFlightSpawnGuard::new(Arc::clone(&self.in_flight_creates), self.probe_os_processes)
        };

        Ok(AdmittedCreateHand {
            validated,
            req_auth,
            estimated_ram_mb,
            target,
            spawn_guard,
        })
    }

    async fn launch_shared_chromium_host(
        &self,
        host_key: &(String, EngineMode),
    ) -> SahasraResult<Arc<SharedChromiumHost>> {
        let (enclave, engine_mode) = host_key;
        let chromium_bin = self.current_config_snapshot().chromium_bin;
        let discovered = discover_chromium(chromium_bin.as_deref())?;
        let pool_hand_id = HandId::new(format!(
            "pool-{}",
            match engine_mode {
                EngineMode::Full => "full",
                EngineMode::Eco => "eco",
            }
        ));
        let profile_dir = self.allocate_profile_dir(enclave, &pool_hand_id);
        let debug_port = allocate_ephemeral_port()?;
        tokio::fs::create_dir_all(&profile_dir)
            .await
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create pooled profile directory `{}`: {err}",
                    profile_dir.display()
                ))
            })?;

        let spec = build_chromium_launch_spec(
            &pool_hand_id,
            discovered.path,
            profile_dir.clone(),
            debug_port,
            *engine_mode,
            ChromiumStartup::Pooled,
        );

        let process: Arc<dyn ManagedBrowserProcess> = match self.launcher.launch(&spec).await {
            Ok(proc_handle) => Arc::from(proc_handle),
            Err(err) => {
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err(err);
            }
        };
        let pid = process.pid();

        let connect = async {
            let url =
                poll_browser_ws_url(debug_port, process.as_ref(), CDP_DISCOVERY_TIMEOUT).await?;
            CdpClient::connect(url).await
        };
        let browser_cdp = match connect.await {
            Ok(client) => Arc::new(client),
            Err(err) => {
                let _ = process.terminate(GRACE_SHUTDOWN_TIMEOUT).await;
                if self.probe_os_processes {
                    sweep_profile_helper_processes(&profile_dir).await;
                }
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err(err);
            }
        };

        Ok(Arc::new(SharedChromiumHost {
            host_key: host_key.clone(),
            pid,
            debug_port,
            profile_dir,
            browser_cdp,
            process,
            active_hands: AtomicUsize::new(0),
        }))
    }

    async fn rollback_pooled_context(
        &self,
        cached: &mut Option<Arc<SharedChromiumHost>>,
        host: &Arc<SharedChromiumHost>,
        browser_context_id: Option<&str>,
    ) {
        // Retry on a fresh host even when the broken context allocator still
        // responds to liveness checks. Existing Hands retain the old process.
        let should_shutdown = chromium_pool::evict_if_current(cached, host)
            && host.active_hands.load(Ordering::SeqCst) == 0;

        if let Some(browser_context_id) = browser_context_id
            && !host.browser_cdp.is_closed()
        {
            let _ = host
                .browser_cdp
                .call_with_timeout(
                    "Target.disposeBrowserContext",
                    json!({ "browserContextId": browser_context_id }),
                    BROWSER_CLOSE_RPC_TIMEOUT,
                )
                .await;
        }
        if should_shutdown {
            host.shutdown_host(self.probe_os_processes).await;
        }
    }

    async fn acquire_or_launch_pooled_host(
        &self,
        cached: &mut Option<Arc<SharedChromiumHost>>,
        host_key: &(String, EngineMode),
    ) -> SahasraResult<(Arc<SharedChromiumHost>, bool)> {
        // This check must run inside the slot lock so drain() either sees the
        // in-flight launch or prevents it from starting after shutdown.
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon is shutting down; cannot acquire Chromium host".to_owned(),
            ));
        }
        if let Some(host) = cached.clone() {
            if host.is_alive().await {
                return Ok((host, false));
            }
            *cached = None;
            if host.active_hands.load(Ordering::SeqCst) == 0 {
                host.shutdown_host(self.probe_os_processes).await;
            }
        }
        let host = self.launch_shared_chromium_host(host_key).await?;
        *cached = Some(Arc::clone(&host));
        Ok((host, true))
    }

    async fn allocate_pooled_context_and_target(
        &self,
        enclave: &str,
        engine_mode: EngineMode,
    ) -> SahasraResult<(Arc<SharedChromiumHost>, String, String, bool)> {
        let host_key = (enclave.to_owned(), engine_mode);
        let slot = self.chromium_pool.slot(&host_key);

        for attempt in 0..2_u8 {
            let mut cached = slot.lock().await;
            let (host, freshly_launched) = self
                .acquire_or_launch_pooled_host(&mut cached, &host_key)
                .await?;

            let create_ctx = host
                .browser_cdp
                .call(
                    "Target.createBrowserContext",
                    json!({ "disposeOnDetach": false }),
                )
                .await;
            let Some(browser_context_id) = create_ctx
                .ok()
                .and_then(|val| val["browserContextId"].as_str().map(ToOwned::to_owned))
                .filter(|id| !id.is_empty())
            else {
                self.rollback_pooled_context(&mut cached, &host, None).await;
                if !freshly_launched && attempt == 0 {
                    tracing::warn!(
                        enclave = %enclave,
                        pid = host.pid,
                        "pooled Chromium host failed Target.createBrowserContext; pruning and re-launching fresh host"
                    );
                    continue;
                }
                return Err(SahasraError::ProtocolError(
                    "Chromium host did not return browserContextId from Target.createBrowserContext"
                        .to_owned(),
                ));
            };

            // Window bounds apply to a new Chromium window. This window still
            // belongs to the shared host and the newly allocated Hand context.
            let create_target = host
                .browser_cdp
                .call(
                    "Target.createTarget",
                    json!({
                        "url": "about:blank",
                        "browserContextId": browser_context_id,
                        "newWindow": true,
                        "width": DEFAULT_VIEWPORT_WIDTH,
                        "height": DEFAULT_VIEWPORT_HEIGHT,
                    }),
                )
                .await;
            let Some(target_id) = create_target
                .as_ref()
                .ok()
                .and_then(|val| val["targetId"].as_str().map(ToOwned::to_owned))
                .filter(|id| !id.is_empty())
            else {
                self.rollback_pooled_context(&mut cached, &host, Some(&browser_context_id))
                    .await;
                if !freshly_launched && attempt == 0 {
                    tracing::warn!(
                        enclave = %enclave,
                        pid = host.pid,
                        "pooled Chromium host failed Target.createTarget; pruning and re-launching fresh host"
                    );
                    continue;
                }
                return Err(create_target.err().unwrap_or_else(|| {
                    SahasraError::ProtocolError(
                        "Chromium host did not return targetId from Target.createTarget".to_owned(),
                    )
                }));
            };

            host.active_hands.fetch_add(1, Ordering::SeqCst);
            drop(cached);
            if freshly_launched {
                let browser_cdp = Arc::clone(&host.browser_cdp);
                let keep_target_id = target_id.clone();
                tokio::spawn(async move {
                    close_unused_default_targets(&browser_cdp, &keep_target_id).await;
                });
            }
            return Ok((host, browser_context_id, target_id, freshly_launched));
        }

        Err(SahasraError::ProtocolError(
            "failed to allocate pooled Chromium target after self-healing retry".to_owned(),
        ))
    }

    async fn acquire_pooled_chromium_runtime(
        &self,
        enclave: &str,
        engine_mode: EngineMode,
    ) -> SahasraResult<LiveBrowserRuntime> {
        for attempt in 0..2_u8 {
            let (host, browser_context_id, target_id, freshly_launched) = self
                .allocate_pooled_context_and_target(enclave, engine_mode)
                .await?;

            let page_ws_url = format!(
                "ws://127.0.0.1:{}/devtools/page/{target_id}",
                host.debug_port
            );
            let driver = match ChromiumCdpDriver::connect(&page_ws_url).await {
                Ok(connected) => Arc::new(connected),
                Err(err) => {
                    let host_died = !host.is_alive().await;
                    release_pooled_browser_context(
                        &self.chromium_pool,
                        &host,
                        &browser_context_id,
                        &target_id,
                        self.probe_os_processes,
                    )
                    .await;
                    if (!freshly_launched || host_died) && attempt == 0 {
                        tracing::warn!(
                            enclave = %enclave,
                            pid = host.pid,
                            error = %err,
                            "pooled Chromium page CDP connect failed; pruned stale host and retrying fresh host"
                        );
                        continue;
                    }
                    return Err(err);
                }
            };

            if engine_mode == EngineMode::Eco {
                apply_eco_network_blocking(&driver).await;
            }

            return Ok(LiveBrowserRuntime::PooledChromium {
                pool: Arc::clone(&self.chromium_pool),
                tabs: tabs::ChromiumTabs::pooled(&host, &browser_context_id, &target_id),
                host,
                browser_context_id,
                target_id,
                driver,
                downloads: None,
            });
        }

        Err(SahasraError::ProtocolError(
            "failed to acquire pooled Chromium runtime after retry".to_owned(),
        ))
    }

    async fn try_launch_pooled_initial_runtime(
        &self,
        validated: &ValidatedCreateHand,
    ) -> SahasraResult<(LiveBrowserRuntime, Option<String>, Option<String>, u64)> {
        let runtime = self
            .acquire_pooled_chromium_runtime(&validated.enclave, validated.engine_mode)
            .await?;
        let live_driver = runtime.driver();
        let mut navigated_meta: Option<(Option<String>, Option<String>)> = None;
        if let Some(url) = validated.url.as_deref()
            && let LiveHandDriver::Chromium(ref cdp_driver) = live_driver
        {
            let mut events = cdp_driver.client().subscribe_events();
            let nav_result = match cdp_driver.navigate(url).await {
                Ok(result) => result,
                Err(err) => {
                    runtime.cleanup(self.probe_os_processes).await;
                    return Err(err);
                }
            };
            let ready =
                match wait_for_page_ready(cdp_driver, &mut events, Some("about:blank"), Some(url))
                    .await
                {
                    Ok(meta) => meta,
                    Err(err) => {
                        runtime.cleanup(self.probe_os_processes).await;
                        return Err(err);
                    }
                };
            navigated_meta = Some(merge_initial_navigation_metadata(url, nav_result, ready));
        }
        let (summary_url, summary_title) = match navigated_meta {
            Some((Some(resolved_url), title)) if !resolved_url.is_empty() => {
                (Some(resolved_url), title)
            }
            _ => resolve_initial_page_metadata(&live_driver, validated.url.as_deref()).await,
        };
        let active_on_host = runtime.shared_host_active_hands();
        let rss_mb = distribute_shared_rss_mb(
            estimated_ram_mb_for(validated.engine_mode),
            active_on_host,
            0,
        );
        Ok((runtime, summary_url, summary_title, rss_mb))
    }

    async fn launch_initial_runtime(
        &self,
        hand_id: &HandId,
        validated: &ValidatedCreateHand,
        spawn_guard: &mut InFlightSpawnGuard,
    ) -> SahasraResult<(LiveBrowserRuntime, Option<String>, Option<String>, u64)> {
        let enclave_cfg = self.net_guard.resolve_enclave(&validated.enclave).await;
        let url = validated.url.as_deref();
        match self.resolve_live_browser_target(
            validated.engine_mode,
            validated.engine,
            &enclave_cfg,
            url,
        )? {
            LiveBrowserTarget::Chromium => {}
            LiveBrowserTarget::NativeEco => {
                return launch_initial_native_eco(url, &enclave_cfg).await;
            }
            LiveBrowserTarget::ExternalEco(engine, binary) => {
                return self
                    .launch_initial_external_eco(hand_id, validated, engine, binary, spawn_guard)
                    .await;
            }
        }

        if self.probe_os_processes {
            match self.try_launch_pooled_initial_runtime(validated).await {
                Ok(launched) => return Ok(launched),
                Err(err) if self.shutting_down.load(Ordering::SeqCst) => return Err(err),
                Err(err) => {
                    tracing::debug!(
                        enclave = %validated.enclave,
                        error = %err,
                        "pooled Chromium BrowserContext unavailable; falling back to dedicated process"
                    );
                }
            }
        }

        self.launch_initial_dedicated_chromium(hand_id, validated, spawn_guard)
            .await
    }

    async fn launch_initial_dedicated_chromium(
        &self,
        hand_id: &HandId,
        validated: &ValidatedCreateHand,
        spawn_guard: &mut InFlightSpawnGuard,
    ) -> SahasraResult<(LiveBrowserRuntime, Option<String>, Option<String>, u64)> {
        let chromium_bin = self.current_config_snapshot().chromium_bin;
        let discovered = discover_chromium(chromium_bin.as_deref())?;
        let profile_dir = self.allocate_profile_dir(&validated.enclave, hand_id);
        tokio::fs::create_dir_all(&profile_dir)
            .await
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create isolated profile directory `{}`: {err}",
                    profile_dir.display()
                ))
            })?;
        spawn_guard.set_profile_dir(profile_dir.clone());

        let debug_port = allocate_ephemeral_port()?;
        let spec = build_chromium_launch_spec(
            hand_id,
            discovered.path,
            profile_dir.clone(),
            debug_port,
            validated.engine_mode,
            ChromiumStartup::Dedicated,
        );

        let process: Arc<dyn ManagedBrowserProcess> = Arc::from(self.launcher.launch(&spec).await?);
        let pid = process.pid();
        spawn_guard.set_pid(pid);

        let (driver, navigated_meta) = match self
            .attach_and_load_initial_page(
                debug_port,
                &process,
                validated.engine_mode,
                validated.url.as_deref(),
            )
            .await
        {
            Ok(attached) => attached,
            Err(err) => {
                let _ = process.terminate(GRACE_SHUTDOWN_TIMEOUT).await;
                if self.probe_os_processes {
                    sweep_profile_helper_processes(&profile_dir).await;
                }
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                spawn_guard.disarm();
                return Err(err);
            }
        };

        let live_driver = LiveHandDriver::Chromium(Arc::clone(&driver));
        let (summary_url, summary_title) = match navigated_meta {
            Some((Some(resolved_url), title)) if !resolved_url.is_empty() => {
                (Some(resolved_url), title)
            }
            _ => resolve_initial_page_metadata(&live_driver, validated.url.as_deref()).await,
        };
        let rss_mb = estimated_ram_mb_for(validated.engine_mode).max(1);

        Ok((
            LiveBrowserRuntime::chromium(profile_dir, debug_port, driver, process),
            summary_url,
            summary_title,
            rss_mb,
        ))
    }

    async fn create_hand_inner(&self, req: CreateHandRequest) -> SahasraResult<HandSummary> {
        let AdmittedCreateHand {
            validated,
            req_auth,
            estimated_ram_mb,
            target,
            mut spawn_guard,
        } = self.admit_create_hand(req).await?;

        let hand_id = {
            let mut store = self.store.write().await;
            store.next_hand_seq = store
                .next_hand_seq
                .checked_add(1)
                .ok_or_else(|| SahasraError::Internal("hand ID sequence exhausted".to_owned()))?;
            HandId::new(format!("h{}", store.next_hand_seq))
        };

        let (runtime, summary_url, summary_title, rss_mb) = self
            .launch_initial_runtime(&hand_id, &validated, &mut spawn_guard)
            .await?;

        let (summary, ram_warning) = self
            .register_launched_hand(
                &req_auth,
                LaunchedHandRegistration {
                    hand_id,
                    validated,
                    estimated_ram_mb,
                    target,
                    runtime,
                    summary_url,
                    summary_title,
                    rss_mb,
                },
                &mut spawn_guard,
            )
            .await?;

        if let Err(err) = self
            .finalize_created_hand(&summary, ram_warning, &req_auth.auth.principal)
            .await
        {
            let removed = {
                let mut store = self.store.write().await;
                store.hands.remove(&summary.hand_id)
            };
            if let Some(entry) = removed {
                entry.cancel.cancel();
                terminate_live_hand(
                    entry,
                    Arc::clone(&self.cleanup_registry),
                    self.probe_os_processes,
                )
                .await;
            }
            return Err(err);
        }
        Ok(summary)
    }

    async fn recheck_create(
        &self,
        store: &LiveStore,
        req_auth: &RequestAuthContext,
        registration: &LaunchedHandRegistration,
    ) -> SahasraResult<(usize, u64)> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon shut down while hand was launching".to_owned(),
            ));
        }
        let existing: Vec<_> = store.hands.values().cloned().collect();
        Self::ensure_unique_hand_name(
            &existing,
            &registration.validated.name,
            &registration.validated.enclave,
            req_auth,
        )
        .await?;
        let (active, used_mb) = active_hands_and_ram(store).await;
        self.check_capacity_limits(
            active,
            used_mb,
            registration.estimated_ram_mb,
            registration.target == OverflowTarget::Local,
        )?;
        Ok((active, used_mb))
    }

    async fn register_launched_hand(
        &self,
        req_auth: &RequestAuthContext,
        reg_input: LaunchedHandRegistration,
        spawn_guard: &mut InFlightSpawnGuard,
    ) -> SahasraResult<(HandSummary, Option<DaemonEvent>)> {
        let now = Utc::now();
        let pid = reg_input.runtime.pid();
        let engine = reg_input.runtime.engine();
        let cleanup_entry = reg_input.runtime.cleanup_entry();
        let (state, agent_queue_frozen, previous_interaction_mode) =
            if reg_input.validated.interaction_mode == InteractionMode::Takeover {
                (HandState::Paused, true, InteractionMode::Headless)
            } else {
                (
                    HandState::Running,
                    false,
                    reg_input.validated.interaction_mode,
                )
            };

        let commit = self.launch_commit.lock().await;
        let mut store = self.store.write().await;
        let (active_hands, current_ram_mb) =
            match self.recheck_create(&store, req_auth, &reg_input).await {
                Ok(usage) => usage,
                Err(err) => {
                    drop(store);
                    drop(commit);
                    return Err(self.abort_launch(reg_input, spawn_guard, err).await);
                }
            };

        let takeover_token = (reg_input.validated.interaction_mode == InteractionMode::Takeover)
            .then(|| self.next_takeover_token());

        let summary = HandSummary {
            hand_id: reg_input.hand_id.clone(),
            name: reg_input.validated.name,
            enclave: reg_input.validated.enclave,
            kind: HandKind::Browser,
            engine_mode: reg_input.validated.engine_mode,
            engine,
            interaction_mode: reg_input.validated.interaction_mode,
            state,
            url: reg_input.summary_url,
            title: reg_input.summary_title,
            rss_mb: reg_input.rss_mb,
            pid,
            snapshot_rev: 0,
            created_at: now,
            updated_at: now,
        };

        let entry = Arc::new(LiveHandEntry {
            hand_id: reg_input.hand_id.clone(),
            runtime: RwLock::new(Some(reg_input.runtime)),
            op_lock: TokioMutex::new(()),
            cancel: CancellationToken::new(),
            meta: RwLock::new(LiveHandMeta {
                runtime_id: memory::next_runtime_id(),
                summary: summary.clone(),
                agent_queue_frozen,
                previous_interaction_mode,
                takeover_token,
                human_note: None,
                hibernated_checkpoint: None,
            }),
        });

        if let Some(cleanup) = cleanup_entry {
            let mut reg = self
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            reg.insert(reg_input.hand_id.clone(), cleanup);
        }
        store.hands.insert(reg_input.hand_id, entry);
        spawn_guard.disarm();

        let total_rss_mb = current_ram_mb.saturating_add(reg_input.rss_mb);
        let affected_hands: Vec<HandId> = store.hands.keys().cloned().collect();
        let warning = self.build_ram_pressure_warning(
            total_rss_mb,
            active_hands.saturating_add(1),
            affected_hands,
            now,
        );
        Ok((summary, warning))
    }

    async fn abort_launch(
        &self,
        reg_input: LaunchedHandRegistration,
        spawn_guard: &mut InFlightSpawnGuard,
        err: SahasraError,
    ) -> SahasraError {
        reg_input.runtime.cleanup(self.probe_os_processes).await;
        spawn_guard.disarm();
        err
    }

    async fn finalize_created_hand(
        &self,
        summary: &HandSummary,
        ram_warning: Option<DaemonEvent>,
        principal: &str,
    ) -> SahasraResult<()> {
        let pid = summary.pid.unwrap_or(0);
        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: summary.hand_id.clone(),
            from: HandState::Starting,
            to: summary.state,
            interaction_mode: summary.interaction_mode,
            url: summary.url.clone(),
            rss_mb: summary.rss_mb,
            reason: Some("hand created".to_owned()),
            timestamp: summary.created_at,
        });
        if let Some(warning) = ram_warning {
            self.emit_event(warning);
        }

        let effective_url = summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned());
        self.persist_hand_and_checkpoint(
            summary,
            &effective_url,
            json!({
                "event": "create",
                "driver": summary.engine.as_str(),
                "pid": pid,
                "state": summary.state,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &summary.enclave,
            Some(summary.hand_id.clone()),
            principal,
            "hand.create",
            "ok",
            json!({
                "name": summary.name,
                "engine_mode": summary.engine_mode,
                "engine": summary.engine,
                "interaction_mode": summary.interaction_mode,
                "pid": pid,
                "rss_mb": summary.rss_mb,
                "url": summary.url,
            }),
        ))
        .await?;

        tracing::debug!(
            hand_id = %summary.hand_id,
            enclave = %summary.enclave,
            pid,
            rss_mb = summary.rss_mb,
            engine = %summary.engine,
            "created live browser hand"
        );
        Ok(())
    }

    async fn attach_and_load_initial_page(
        &self,
        debug_port: u16,
        process: &Arc<dyn ManagedBrowserProcess>,
        engine_mode: EngineMode,
        initial_url: Option<&str>,
    ) -> SahasraResult<(
        Arc<ChromiumCdpDriver>,
        Option<(Option<String>, Option<String>)>,
    )> {
        let _ = self;
        let driver = connect_cdp_driver(debug_port, process, engine_mode).await?;
        let mut navigated_meta = None;

        if let Some(url) = initial_url {
            let mut events = driver.client().subscribe_events();
            let nav_result = match driver.navigate(url).await {
                Ok(result) => result,
                Err(err) => {
                    let _ = driver.close().await;
                    return Err(err);
                }
            };
            let ready =
                match wait_for_page_ready(&driver, &mut events, Some("about:blank"), Some(url))
                    .await
                {
                    Ok(meta) => meta,
                    Err(err) => {
                        let _ = driver.close().await;
                        return Err(err);
                    }
                };
            navigated_meta = Some(merge_initial_navigation_metadata(url, nav_result, ready));
        }

        Ok((driver, navigated_meta))
    }

    async fn navigate_inner(
        &self,
        hand_id: HandId,
        req: NavigateRequest,
    ) -> SahasraResult<NavigateResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let goto_url = resolve_goto_url(&req)?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();

        let enclave_name = {
            let meta = entry.meta.read().await;
            require_running_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };

        if let Some(ref url) = goto_url {
            let _ = self
                .check_enclave_access(
                    &req_auth,
                    &enclave_name,
                    Some(&PolicyAction::Navigate { url: url.clone() }),
                )
                .await?;
            self.enforce_network_url(&enclave_name, url, Some(hand_id.clone()), &auth.principal)
                .await?;
        }

        let (nav_outcome, deferred_net_audit) = self
            .perform_locked_navigation(&entry, &enclave_name, &req_auth, req.action, goto_url)
            .await;

        if let Some(net_audit) = deferred_net_audit {
            self.record_audit(net_audit).await?;
        }
        let (actual_url, title, summary) = nav_outcome?;
        let snapshot_rev = summary.snapshot_rev;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: HandState::Running,
            to: HandState::Running,
            interaction_mode: summary.interaction_mode,
            url: Some(actual_url.clone()),
            rss_mb: summary.rss_mb,
            reason: Some(format!("navigate:{}", navigate_action_label(req.action))),
            timestamp: summary.updated_at,
        });

        self.persist_hand_and_checkpoint(
            &summary,
            &actual_url,
            json!({
                "event": "navigate",
                "action": req.action,
                "state": summary.state,
                "snapshot_rev": snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.navigate",
            "ok",
            json!({
                "action": req.action,
                "url": actual_url,
                "title": title,
                "snapshot_rev": snapshot_rev,
            }),
        ))
        .await?;

        Ok(NavigateResponse {
            hand_id,
            url: actual_url,
            title,
            snapshot_rev,
        })
    }

    async fn perform_locked_navigation(
        &self,
        entry: &LiveHandEntry,
        enclave_name: &str,
        auth: &RequestAuthContext,
        action: NavigateAction,
        goto_url: Option<String>,
    ) -> (
        SahasraResult<(String, String, HandSummary)>,
        Option<AuditRecord>,
    ) {
        let _op_guard = entry.op_lock.lock().await;
        if entry.cancel.is_cancelled() {
            return (
                Err(SahasraError::HandNotFound(format!(
                    "hand `{}` closed during navigation",
                    entry.hand_id
                ))),
                None,
            );
        }
        let current_url = {
            let meta = entry.meta.read().await;
            if let Err(err) = require_running_state(meta.summary.state) {
                return (Err(err), None);
            }
            meta.summary.url.clone()
        };

        if goto_url.is_none()
            && let Err(err) = self
                .check_enclave_access(
                    auth,
                    enclave_name,
                    Some(&PolicyAction::ExecuteAction {
                        action_name: format!("navigate:{}", navigate_action_label(action)),
                        url: current_url.clone(),
                    }),
                )
                .await
        {
            return (Err(err), None);
        }

        let driver = match entry.current_driver().await {
            Ok(driver) => driver,
            Err(err) => return (Err(err), None),
        };
        let previous_url = current_url.unwrap_or_else(|| "about:blank".to_owned());

        let BrowserNavOutcome { result, net_audit } = tokio::select! {
            biased;
            () = entry.cancel.cancelled() => {
                return (
                    Err(SahasraError::HandNotFound(format!(
                        "hand `{}` closed during navigation",
                        entry.hand_id
                    ))),
                    None,
                );
            }
            outcome = self.execute_browser_navigation(
                &entry.hand_id,
                &driver,
                enclave_name,
                &auth.auth.principal,
                action,
                goto_url.as_deref(),
                &previous_url,
            ) => outcome,
        };

        let outcome = match result {
            Ok(ready_meta) => {
                let ready_url = ready_meta
                    .as_ref()
                    .map(|meta| meta.url.clone())
                    .filter(|u| !u.is_empty());
                let ready_title = ready_meta.and_then(|meta| meta.title);
                let actual_url = match ready_url {
                    Some(url) => url,
                    None => driver
                        .current_url()
                        .await
                        .ok()
                        .filter(|u| !u.is_empty())
                        .or(goto_url)
                        .unwrap_or(previous_url),
                };
                let title = match ready_title {
                    Some(title) => title,
                    None => driver.title().await.unwrap_or_default(),
                };

                let summary = {
                    let mut meta = entry.meta.write().await;
                    meta.summary.url = Some(actual_url.clone());
                    meta.summary.title = Some(title.clone());
                    meta.summary.updated_at = Utc::now();
                    meta.summary.clone()
                };
                Ok((actual_url, title, summary))
            }
            Err(err) => Err(err),
        };
        (outcome, net_audit)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_browser_navigation(
        &self,
        hand_id: &HandId,
        driver: &LiveHandDriver,
        enclave_name: &str,
        principal: &str,
        action: NavigateAction,
        goto_url: Option<&str>,
        previous_url: &str,
    ) -> BrowserNavOutcome {
        match driver {
            LiveHandDriver::NativeEco(eco) => {
                let result = match action {
                    NavigateAction::Goto => {
                        let target_url = goto_url.unwrap_or("about:blank");
                        eco.navigate(target_url).await.map(|_| None)
                    }
                    NavigateAction::Reload => eco.reload().await.map(|_| None),
                    NavigateAction::Back => eco.go_back().await.map(|_| None),
                    NavigateAction::Forward => eco.go_forward().await.map(|_| None),
                };
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
            LiveHandDriver::ExternalEco(eco) => {
                self.execute_external_eco_navigation(
                    hand_id,
                    eco,
                    enclave_name,
                    principal,
                    action,
                    goto_url,
                )
                .await
            }
            LiveHandDriver::Chromium(cdp) => {
                self.execute_chromium_navigation(
                    hand_id,
                    cdp,
                    enclave_name,
                    principal,
                    action,
                    goto_url,
                    previous_url,
                )
                .await
            }
            #[cfg(test)]
            LiveHandDriver::Stub(stub) => {
                let result = match action {
                    NavigateAction::Goto => {
                        let target_url = goto_url.unwrap_or("about:blank");
                        stub.navigate(target_url).await.map(|_| None)
                    }
                    NavigateAction::Reload | NavigateAction::Back | NavigateAction::Forward => {
                        Ok(None)
                    }
                };
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
        }
    }

    async fn execute_external_eco_navigation(
        &self,
        hand_id: &HandId,
        eco: &EcoCdpDriver,
        enclave_name: &str,
        principal: &str,
        action: NavigateAction,
        goto_url: Option<&str>,
    ) -> BrowserNavOutcome {
        match action {
            NavigateAction::Goto => {
                let target_url = goto_url.unwrap_or("about:blank");
                let result = eco.navigate(target_url).await.map(|_| None);
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
            NavigateAction::Reload => {
                let result = eco
                    .client()
                    .call("Page.reload", json!({}))
                    .await
                    .map(|_| None);
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
            NavigateAction::Back => {
                self.navigate_eco_history_step(hand_id, eco, enclave_name, principal, -1)
                    .await
            }
            NavigateAction::Forward => {
                self.navigate_eco_history_step(hand_id, eco, enclave_name, principal, 1)
                    .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_chromium_navigation(
        &self,
        hand_id: &HandId,
        cdp: &ChromiumCdpDriver,
        enclave_name: &str,
        principal: &str,
        action: NavigateAction,
        goto_url: Option<&str>,
        previous_url: &str,
    ) -> BrowserNavOutcome {
        match action {
            NavigateAction::Goto => {
                let target_url = goto_url.unwrap_or("about:blank");
                let mut events = cdp.client().subscribe_events();
                let result = match cdp.navigate(target_url).await {
                    Ok(nav_result) => {
                        wait_for_page_ready(cdp, &mut events, Some(previous_url), Some(target_url))
                            .await
                            .map(|mut ready| {
                                if ready.url.is_empty() && !nav_result.url.is_empty() {
                                    ready.url = nav_result.url;
                                }
                                if ready.title.is_none() {
                                    ready.title = Some(nav_result.title);
                                }
                                Some(ready)
                            })
                    }
                    Err(err) => Err(err),
                };
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
            NavigateAction::Reload => {
                let mut events = cdp.client().subscribe_events();
                let result = match cdp.client().call("Page.reload", json!({})).await {
                    Ok(_) => {
                        cdp.invalidate_snapshots().await;
                        wait_for_page_ready(cdp, &mut events, Some(previous_url), None)
                            .await
                            .map(Some)
                    }
                    Err(err) => Err(err),
                };
                BrowserNavOutcome {
                    result,
                    net_audit: None,
                }
            }
            NavigateAction::Back => {
                let outcome = self
                    .navigate_history_step(hand_id, cdp, enclave_name, principal, previous_url, -1)
                    .await;
                if outcome.result.is_ok() {
                    cdp.invalidate_snapshots().await;
                }
                outcome
            }
            NavigateAction::Forward => {
                let outcome = self
                    .navigate_history_step(hand_id, cdp, enclave_name, principal, previous_url, 1)
                    .await;
                if outcome.result.is_ok() {
                    cdp.invalidate_snapshots().await;
                }
                outcome
            }
        }
    }

    async fn navigate_history_step(
        &self,
        hand_id: &HandId,
        driver: &ChromiumCdpDriver,
        enclave_name: &str,
        principal: &str,
        previous_url: &str,
        delta: isize,
    ) -> BrowserNavOutcome {
        let (entry_id, target_url, net_audit) = match self
            .prepare_history_navigation_step(
                hand_id,
                driver.client(),
                enclave_name,
                principal,
                delta,
            )
            .await
        {
            Ok(Some(step)) => step,
            Ok(None) => {
                return BrowserNavOutcome {
                    result: Ok(None),
                    net_audit: None,
                };
            }
            Err(early) => return early,
        };

        let mut events = driver.client().subscribe_events();
        let result = match driver
            .client()
            .call(
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await
        {
            Ok(_) => {
                driver.invalidate_snapshots().await;
                wait_for_page_ready(
                    driver,
                    &mut events,
                    Some(previous_url),
                    target_url.as_deref(),
                )
                .await
                .map(Some)
            }
            Err(err) => Err(err),
        };
        BrowserNavOutcome { result, net_audit }
    }

    async fn navigate_eco_history_step(
        &self,
        hand_id: &HandId,
        driver: &EcoCdpDriver,
        enclave_name: &str,
        principal: &str,
        delta: isize,
    ) -> BrowserNavOutcome {
        let (entry_id, _target_url, net_audit) = match self
            .prepare_history_navigation_step(
                hand_id,
                driver.client(),
                enclave_name,
                principal,
                delta,
            )
            .await
        {
            Ok(Some(step)) => step,
            Ok(None) => {
                return BrowserNavOutcome {
                    result: Ok(None),
                    net_audit: None,
                };
            }
            Err(early) => return early,
        };

        let result = driver
            .client()
            .call(
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await
            .map(|_| None);
        BrowserNavOutcome { result, net_audit }
    }

    async fn prepare_history_navigation_step(
        &self,
        hand_id: &HandId,
        client: &CdpClient,
        enclave_name: &str,
        principal: &str,
        delta: isize,
    ) -> Result<Option<(i64, Option<String>, Option<AuditRecord>)>, BrowserNavOutcome> {
        let history = client
            .call("Page.getNavigationHistory", json!({}))
            .await
            .map_err(|err| BrowserNavOutcome {
                result: Err(err),
                net_audit: None,
            })?;

        let Some(current_idx) = history.get("currentIndex").and_then(Value::as_i64) else {
            return Ok(None);
        };
        let Some(entries) = history.get("entries").and_then(Value::as_array) else {
            return Ok(None);
        };

        let target_idx = current_idx + (delta as i64);
        if target_idx < 0 {
            return Ok(None);
        }
        let Ok(idx) = usize::try_from(target_idx) else {
            return Ok(None);
        };
        let Some(target_entry) = entries.get(idx) else {
            return Ok(None);
        };

        let Some(entry_id) = target_entry.get("id").and_then(Value::as_i64) else {
            return Ok(None);
        };
        let target_url = target_entry
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(ToOwned::to_owned);

        let mut net_audit = None;
        if let Some(url) = target_url.as_deref() {
            match self
                .net_guard
                .check_url(enclave_name, url, Some(hand_id.clone()), principal)
                .await
            {
                Ok((_, audit_record)) => {
                    net_audit = Some(audit_record);
                }
                Err((blocked, audit_record)) => {
                    return Err(BrowserNavOutcome {
                        result: Err(blocked),
                        net_audit: Some(audit_record),
                    });
                }
            }
        }

        Ok(Some((entry_id, target_url, net_audit)))
    }

    async fn snapshot_inner(
        &self,
        hand_id: HandId,
        mut req: SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        let req_auth = self.resolve_request_auth().await?;
        req.selector = normalize_optional_selector(req.selector.as_deref(), "snapshot")?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let enclave_name = {
            let meta = entry.meta.read().await;
            require_running_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let _op_guard = entry.op_lock.lock().await;
        Self::snapshot_locked(&entry, &req).await
    }

    async fn snapshot_locked(
        entry: &LiveHandEntry,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        let canonical_id = entry.hand_id.clone();
        if entry.cancel.is_cancelled() {
            return Err(SahasraError::HandNotFound(format!(
                "hand `{canonical_id}` closed during snapshot"
            )));
        }
        {
            let meta = entry.meta.read().await;
            require_running_state(meta.summary.state)?;
        }

        let driver = entry.current_driver().await?;
        let response = tokio::select! {
            biased;
            () = entry.cancel.cancelled() => {
                return Err(SahasraError::HandNotFound(format!(
                    "hand `{canonical_id}` closed during snapshot"
                )));
            }
            res = driver.snapshot(&canonical_id, req) => res?,
        };
        {
            let mut meta = entry.meta.write().await;
            meta.summary.snapshot_rev = response.rev;
            if !response.url.is_empty() {
                meta.summary.url = Some(response.url.clone());
            }
            meta.summary.title = Some(response.title.clone());
            meta.summary.updated_at = Utc::now();
        }
        Ok(response)
    }

    async fn console_logs_inner(
        &self,
        hand_id: HandId,
        query: ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let canonical_id = entry.hand_id.clone();
        let enclave_name = {
            let meta = entry.meta.read().await;
            require_inspectable_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let driver = entry.current_driver().await?;
        let response = driver.console_logs(&canonical_id, &query).await?;
        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            actor = %auth.principal,
            returned = response.entries.len(),
            total_captured = response.total_captured,
            clear = query.clear,
            "read live hand console logs"
        );
        Ok(response)
    }

    async fn network_logs_inner(
        &self,
        hand_id: HandId,
        query: NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let canonical_id = entry.hand_id.clone();
        let enclave_name = {
            let meta = entry.meta.read().await;
            require_inspectable_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let driver = entry.current_driver().await?;
        let response = driver.network_logs(&canonical_id, &query).await?;
        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            actor = %auth.principal,
            returned = response.entries.len(),
            total_captured = response.total_captured,
            clear = query.clear,
            "read live hand network logs"
        );
        Ok(response)
    }

    async fn capture_screenshot_inner(
        &self,
        hand_id: HandId,
        req: ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let normalized = normalize_live_screenshot_request(req)?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let canonical_id = entry.hand_id.clone();
        let enclave_name = {
            let meta = entry.meta.read().await;
            require_inspectable_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let response = {
            let _op_guard = entry.op_lock.lock().await;
            if entry.cancel.is_cancelled() {
                return Err(SahasraError::HandNotFound(format!(
                    "hand `{canonical_id}` closed during screenshot"
                )));
            }
            {
                let meta = entry.meta.read().await;
                require_inspectable_state(meta.summary.state)?;
            }
            let driver = entry.current_driver().await?;
            driver
                .capture_screenshot(&canonical_id, &normalized)
                .await?
        };

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.screenshot",
            "ok",
            json!({
                "format": response.format,
                "mime_type": response.mime_type,
                "width": response.width,
                "height": response.height,
                "byte_len": response.byte_len,
                "full_page": normalized.full_page,
                "selector": normalized.selector,
            }),
        ))
        .await?;

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            actor = %auth.principal,
            format = %response.format,
            byte_len = response.byte_len,
            "captured live hand screenshot"
        );
        Ok(response)
    }

    async fn capture_pdf_inner(
        &self,
        hand_id: HandId,
        req: PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let normalized = validate_pdf_export_request(req)?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let canonical_id = entry.hand_id.clone();
        let enclave_name = {
            let meta = entry.meta.read().await;
            require_inspectable_state(meta.summary.state)?;
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let response = {
            let _op_guard = entry.op_lock.lock().await;
            if entry.cancel.is_cancelled() {
                return Err(SahasraError::HandNotFound(format!(
                    "hand `{canonical_id}` closed during pdf export"
                )));
            }
            {
                let meta = entry.meta.read().await;
                require_inspectable_state(meta.summary.state)?;
            }
            let driver = entry.current_driver().await?;
            driver.capture_pdf(&canonical_id, &normalized).await?
        };

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(canonical_id.clone()),
            &auth.principal,
            "hand.pdf",
            "ok",
            json!({
                "mime_type": response.mime_type,
                "byte_len": response.byte_len,
                "landscape": normalized.landscape,
                "print_background": normalized.print_background,
                "scale": normalized.scale,
                "page_ranges": normalized.page_ranges,
                "prefer_css_page_size": normalized.prefer_css_page_size,
            }),
        ))
        .await?;

        tracing::debug!(
            hand_id = %canonical_id,
            enclave = %enclave_name,
            actor = %auth.principal,
            mime_type = %response.mime_type,
            byte_len = response.byte_len,
            "captured live hand pdf"
        );
        Ok(response)
    }

    async fn act_inner(&self, hand_id: HandId, req: ActRequest) -> SahasraResult<ActResponse> {
        self.execute_inner(hand_id, req.into())
            .await
            .map(|response| response.act)
    }

    async fn execute_act_batch(
        &self,
        driver: &LiveHandDriver,
        hand_id: &HandId,
        principal: &str,
        actions: &[ActKind],
        attempt: &mut execution::Attempt<'_>,
        cancel: &CancellationToken,
    ) -> SahasraResult<(usize, u64, Vec<Value>)> {
        let mut applied = 0usize;
        let mut last_snapshot_rev = attempt.initial_rev;
        let mut eval_results = Vec::new();

        for (idx, action) in actions.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(SahasraError::HandNotFound(format!(
                    "hand `{hand_id}` closed during act"
                )));
            }
            attempt.begin_step(idx + 1);
            match action {
                ActKind::Navigate { url } => {
                    let trimmed = url.trim();
                    let nav_fut = async {
                        match driver {
                            LiveHandDriver::Chromium(cdp) => {
                                let prev_url = cdp.current_url().await.ok();
                                let mut events = cdp.client().subscribe_events();
                                cdp.navigate(trimmed).await?;
                                wait_for_page_ready(
                                    cdp,
                                    &mut events,
                                    prev_url.as_deref(),
                                    Some(trimmed),
                                )
                                .await?;
                            }
                            LiveHandDriver::NativeEco(eco) => {
                                eco.navigate(trimmed).await?;
                            }
                            LiveHandDriver::ExternalEco(eco) => {
                                eco.navigate(trimmed).await?;
                            }
                            #[cfg(test)]
                            LiveHandDriver::Stub(stub) => {
                                stub.navigate(trimmed).await?;
                            }
                        }
                        Ok::<(), SahasraError>(())
                    };
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            return Err(SahasraError::HandNotFound(format!(
                                "hand `{hand_id}` closed during navigate action"
                            )));
                        }
                        res = nav_fut => res?,
                    }
                    applied += 1;
                }
                ActKind::WaitMs { ms } => {
                    if *ms > 0 {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                return Err(SahasraError::HandNotFound(format!(
                                    "hand `{hand_id}` closed during wait"
                                )));
                            }
                            () = tokio::time::sleep(Duration::from_millis(*ms)) => {}
                        }
                    }
                    applied += 1;
                }
                other => {
                    let sanitized = sanitize_act_action(other);
                    let (count, rev) = tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            return Err(SahasraError::HandNotFound(format!(
                                "hand `{hand_id}` closed during action"
                            )));
                        }
                        res = driver.apply_action_step(hand_id, sanitized, &mut eval_results) => res?,
                    };
                    applied += count;
                    last_snapshot_rev = rev;
                    if let Some(cursor) = cursor_event_for_action(hand_id, principal, idx, other) {
                        self.emit_event(cursor);
                    }
                }
            }
            attempt.finish_step(applied).await?;
        }

        Ok((applied, last_snapshot_rev, eval_results))
    }

    async fn apply_takeover_state(
        &self,
        entry: &LiveHandEntry,
    ) -> SahasraResult<(HandState, String, HandSummary, String)> {
        let mut meta = entry.meta.write().await;
        if meta.summary.engine_mode == EngineMode::Eco {
            return Err(SahasraError::PolicyDenied(
                "eco engine hands do not support zero-restart takeover".to_owned(),
            ));
        }
        let previous_state = meta.summary.state;
        let next_state = previous_state.transition_to(HandState::Paused)?;
        let takeover_token = self.next_takeover_token();

        if meta.summary.interaction_mode != InteractionMode::Takeover {
            meta.previous_interaction_mode = meta.summary.interaction_mode;
        }
        meta.summary.state = next_state;
        meta.summary.interaction_mode = InteractionMode::Takeover;
        meta.agent_queue_frozen = true;
        meta.takeover_token = Some(takeover_token.clone());
        meta.summary.updated_at = Utc::now();

        let eff_url = meta
            .summary
            .url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned());
        let summary = meta.summary.clone();
        drop(meta);
        if let Some(runtime) = entry.runtime.read().await.as_ref()
            && let Ok(Some(downloads)) = runtime.downloads()
        {
            downloads.cancel_active("hand_paused").await;
        }
        Ok((previous_state, takeover_token, summary, eff_url))
    }

    async fn takeover_inner(
        &self,
        hand_id: HandId,
        req: TakeoverRequest,
    ) -> SahasraResult<TakeoverResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();

        let (enclave_name, engine_mode) = {
            let meta = entry.meta.read().await;
            (meta.summary.enclave.clone(), meta.summary.engine_mode)
        };

        if engine_mode == EngineMode::Eco {
            return Err(SahasraError::PolicyDenied(
                "eco engine hands do not support zero-restart takeover".to_owned(),
            ));
        }

        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, Some(&PolicyAction::Takeover))
            .await?;

        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("human takeover requested")
            .to_owned();

        let (previous_state, takeover_token, summary, effective_url) = {
            let _op_guard = entry.op_lock.lock().await;
            entry.ensure_open()?;
            self.apply_takeover_state(&entry).await?
        };

        let url = summary.url.clone();
        self.emit_event(DaemonEvent::TakeoverRequested {
            hand_id: hand_id.clone(),
            requested_by: auth.principal.clone(),
            reason: reason.clone(),
            url: url.clone(),
            timestamp: summary.updated_at,
        });
        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Paused,
            interaction_mode: InteractionMode::Takeover,
            url: url.clone(),
            rss_mb: summary.rss_mb,
            reason: Some(reason.clone()),
            timestamp: summary.updated_at,
        });

        self.persist_hand_and_checkpoint(
            &summary,
            &effective_url,
            json!({
                "event": "takeover",
                "state": summary.state,
                "reason": reason,
                "takeover_token": takeover_token,
                "snapshot_rev": summary.snapshot_rev,
            }),
        )
        .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.takeover",
            "ok",
            json!({
                "takeover_token": takeover_token,
                "reason": reason,
                "zero_restart": true,
            }),
        ))
        .await?;

        Ok(TakeoverResponse {
            hand_id,
            state: HandState::Paused,
            interaction_mode: InteractionMode::Takeover,
            takeover_token,
            agent_queue_frozen: true,
            zero_restart: true,
            reason,
            url,
        })
    }

    async fn apply_paused_resume(
        entry: &LiveHandEntry,
        hand_id: &HandId,
        req: &ResumeRequest,
    ) -> SahasraResult<(HandState, HandSummary, String)> {
        let previous_state = {
            let meta = entry.meta.read().await;
            let from = meta.summary.state;
            let _ = from.transition_to(HandState::Running)?;
            from
        };
        let driver = entry.current_driver().await?;

        let refreshed_snapshot = if req.snapshot {
            Some(
                driver
                    .snapshot(hand_id, &SnapshotRequest::default())
                    .await?,
            )
        } else {
            None
        };

        let (summary, effective_url) = {
            let mut meta = entry.meta.write().await;
            let next_state = meta.summary.state.transition_to(HandState::Running)?;
            let restored_mode = match meta.previous_interaction_mode {
                InteractionMode::Takeover => InteractionMode::Headless,
                other => other,
            };

            meta.summary.state = next_state;
            meta.summary.interaction_mode = restored_mode;
            meta.agent_queue_frozen = false;
            meta.takeover_token = None;
            meta.human_note.clone_from(&req.human_note);
            meta.summary.updated_at = Utc::now();

            if let Some(snap) = refreshed_snapshot {
                meta.summary.snapshot_rev = snap.rev;
                if !snap.url.is_empty() {
                    meta.summary.url = Some(snap.url);
                }
                meta.summary.title = Some(snap.title);
            }

            let eff_url = meta
                .summary
                .url
                .clone()
                .unwrap_or_else(|| "about:blank".to_owned());
            (meta.summary.clone(), eff_url)
        };
        Ok((previous_state, summary, effective_url))
    }

    async fn admit_hibernated_wake(
        &self,
        engine_mode: EngineMode,
    ) -> SahasraResult<InFlightSpawnGuard> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon is shutting down; cannot wake hibernated hand".to_owned(),
            ));
        }

        let estimated_ram_mb = estimated_ram_mb_for(engine_mode);
        let (active_hands, current_ram_mb) = self.admission_usage().await?;
        let in_flight = self.in_flight_creates.load(Ordering::SeqCst);
        self.check_capacity_limits(
            active_hands.saturating_add(in_flight),
            current_ram_mb,
            estimated_ram_mb,
            true,
        )?;

        let store = self.store.write().await;
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon is shutting down; cannot wake hibernated hand".to_owned(),
            ));
        }
        let (live_active_hands, live_ram_mb) = active_hands_and_ram(&store).await;
        let live_in_flight = self.in_flight_creates.load(Ordering::SeqCst);
        self.check_capacity_limits(
            live_active_hands.saturating_add(live_in_flight),
            live_ram_mb,
            estimated_ram_mb,
            true,
        )?;
        Ok(InFlightSpawnGuard::new(
            Arc::clone(&self.in_flight_creates),
            self.probe_os_processes,
        ))
    }

    async fn load_hibernated_storage(
        &self,
        meta: &LiveHandMeta,
    ) -> SahasraResult<(StorageSnapshot, SnapshotSequence)> {
        let hand_id = &meta.summary.hand_id;
        if let Some(vault) = &self.vault {
            let checkpoint = vault.load_hand_checkpoint(hand_id).await?.ok_or_else(|| {
                SahasraError::VaultError(format!("missing session checkpoint for hand `{hand_id}`"))
            })?;
            if checkpoint.enclave != meta.summary.enclave {
                return Err(SahasraError::VaultError(format!(
                    "session checkpoint enclave does not match hand `{hand_id}`"
                )));
            }
            let sequence = checkpoint_sequence(&checkpoint.metadata, meta.summary.snapshot_rev)?;
            return Ok((decode_checkpoint_storage(&checkpoint)?, sequence));
        }
        meta.hibernated_checkpoint.clone().ok_or_else(|| {
            SahasraError::Internal(format!(
                "missing in-memory session checkpoint for hand `{hand_id}`"
            ))
        })
    }

    async fn try_spawn_pooled_with_storage(
        &self,
        enclave: &str,
        engine_mode: EngineMode,
        storage: &StorageSnapshot,
    ) -> SahasraResult<(LiveBrowserRuntime, RestoredStorageCounts, u64)> {
        let runtime = self
            .acquire_pooled_chromium_runtime(enclave, engine_mode)
            .await?;
        let restored = match runtime.driver() {
            LiveHandDriver::Chromium(ref cdp_driver) => {
                match restore_storage_to_driver(cdp_driver, storage).await {
                    Ok(counts) => counts,
                    Err(err) => {
                        runtime.cleanup(self.probe_os_processes).await;
                        return Err(err);
                    }
                }
            }
            LiveHandDriver::NativeEco(_) | LiveHandDriver::ExternalEco(_) => {
                runtime.cleanup(self.probe_os_processes).await;
                return Err(SahasraError::Internal(
                    "pooled Chromium runtime unexpectedly yielded Eco driver".to_owned(),
                ));
            }
            #[cfg(test)]
            LiveHandDriver::Stub(_) => {
                runtime.cleanup(self.probe_os_processes).await;
                return Err(SahasraError::Internal(
                    "pooled Chromium runtime unexpectedly yielded test stub driver".to_owned(),
                ));
            }
        };
        let pid = runtime.pid().unwrap_or(0);
        let sampled = self.sample_rss_for_pids(&[pid]).await;
        let host_rss_mb = sampled.get(&pid).copied().unwrap_or(0).max(1);
        let active_on_host = runtime.shared_host_active_hands();
        let rss_mb = distribute_shared_rss_mb(host_rss_mb, active_on_host, 0);
        Ok((runtime, restored, rss_mb))
    }

    async fn spawn_runtime_with_storage<G: SpawnGuardHooks>(
        &self,
        hand_id: &HandId,
        enclave: &str,
        engine_mode: EngineMode,
        target_engine: Option<BrowserEngine>,
        storage: &StorageSnapshot,
        guard: &mut G,
    ) -> SahasraResult<(LiveBrowserRuntime, RestoredStorageCounts, u64)> {
        let enclave_cfg = self.net_guard.resolve_enclave(enclave).await;
        match self.resolve_live_browser_target(
            engine_mode,
            target_engine,
            &enclave_cfg,
            Some(&storage.url),
        )? {
            LiveBrowserTarget::Chromium => {}
            LiveBrowserTarget::NativeEco => {
                let driver = Arc::new(build_native_eco_driver_for_enclave(&enclave_cfg));
                let restored = restore_storage_to_native_eco(&driver, storage).await?;
                let rss_mb = driver
                    .memory_rss_mb()
                    .unwrap_or(ECO_ENGINE_ESTIMATED_RAM_MB)
                    .max(1);
                return Ok((LiveBrowserRuntime::NativeEco { driver }, restored, rss_mb));
            }
            LiveBrowserTarget::ExternalEco(engine, binary) => {
                return self
                    .spawn_external_eco_with_storage(
                        hand_id, enclave, engine, binary, storage, guard,
                    )
                    .await;
            }
        }

        if self.probe_os_processes {
            match self
                .try_spawn_pooled_with_storage(enclave, engine_mode, storage)
                .await
            {
                Ok(spawned) => return Ok(spawned),
                Err(err) if self.shutting_down.load(Ordering::SeqCst) => return Err(err),
                Err(err) => {
                    tracing::debug!(
                        enclave = %enclave,
                        error = %err,
                        "pooled Chromium BrowserContext unavailable on restore; falling back to dedicated process"
                    );
                }
            }
        }

        let chromium_bin = self.current_config_snapshot().chromium_bin;
        let discovered = discover_chromium(chromium_bin.as_deref())?;
        let profile_dir = self.allocate_profile_dir(enclave, hand_id);
        tokio::fs::create_dir_all(&profile_dir)
            .await
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create isolated profile directory `{}`: {err}",
                    profile_dir.display()
                ))
            })?;
        guard.record_profile_dir(profile_dir.clone());

        let debug_port = allocate_ephemeral_port()?;
        let spec = build_chromium_launch_spec(
            hand_id,
            discovered.path,
            profile_dir.clone(),
            debug_port,
            engine_mode,
            ChromiumStartup::Dedicated,
        );

        let process: Arc<dyn ManagedBrowserProcess> = Arc::from(self.launcher.launch(&spec).await?);
        let pid = process.pid();
        guard.record_pid(pid);

        let driver = match connect_cdp_driver(debug_port, &process, engine_mode).await {
            Ok(driver) => driver,
            Err(err) => {
                let _ = process.terminate(GRACE_SHUTDOWN_TIMEOUT).await;
                if self.probe_os_processes {
                    sweep_profile_helper_processes(&profile_dir).await;
                }
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err(err);
            }
        };

        let restored = match restore_storage_to_driver(&driver, storage).await {
            Ok(counts) => counts,
            Err(err) => {
                cleanup_unregistered_hand(&driver, &process, &profile_dir, self.probe_os_processes)
                    .await;
                return Err(err);
            }
        };

        let sampled = self.sample_rss_for_pids(&[pid]).await;
        let rss_mb = sampled.get(&pid).copied().unwrap_or(0).max(1);
        Ok((
            LiveBrowserRuntime::chromium(profile_dir, debug_port, driver, process),
            restored,
            rss_mb,
        ))
    }

    async fn recheck_wake(&self, entry: &LiveHandEntry, mode: EngineMode) -> SahasraResult<()> {
        let store = self.store.read().await;
        entry.ensure_open()?;
        if self.shutting_down.load(Ordering::SeqCst)
            || !store
                .hands
                .get(&entry.hand_id)
                .is_some_and(|current| std::ptr::eq(current.as_ref(), entry))
        {
            return Err(SahasraError::HandNotFound(entry.hand_id.to_string()));
        }
        let (active, used_mb) = active_hands_and_ram(&store).await;
        self.check_capacity_limits(active, used_mb, estimated_ram_mb_for(mode), true)
    }

    async fn commit_woken_runtime(
        &self,
        entry: &LiveHandEntry,
        hand_id: &HandId,
        runtime: LiveBrowserRuntime,
        rss_mb: u64,
        req: &ResumeRequest,
        refreshed_snapshot: Option<SnapshotResponse>,
    ) -> SahasraResult<HandSummary> {
        let (mut summary, restored_mode) = {
            let meta = entry.meta.read().await;
            let mut summary = meta.summary.clone();
            let starting = summary.state.transition_to(HandState::Starting)?;
            summary.state = starting.transition_to(HandState::Running)?;
            let restored_mode = match meta.previous_interaction_mode {
                InteractionMode::Takeover => InteractionMode::Headless,
                other => other,
            };
            (summary, restored_mode)
        };
        let pid = runtime.pid();
        let engine = runtime.engine();
        let cleanup_entry = runtime.cleanup_entry();
        let live_driver = runtime.driver();
        let resolved_url = live_driver
            .current_url()
            .await
            .ok()
            .filter(|u| !u.is_empty());
        let resolved_title = live_driver.title().await.ok();

        summary.engine = engine;
        summary.interaction_mode = restored_mode;
        summary.pid = pid;
        summary.rss_mb = rss_mb;
        summary.updated_at = Utc::now();

        if let Some(snap) = refreshed_snapshot {
            summary.snapshot_rev = snap.rev;
            if !snap.url.is_empty() {
                summary.url = Some(snap.url);
            }
            summary.title = Some(snap.title);
        } else {
            summary.snapshot_rev = 0;
            if let Some(url) = resolved_url
                && (url != "about:blank" || summary.url.is_some())
            {
                summary.url = Some(url);
            }
            if let Some(title) = resolved_title {
                summary.title = Some(title);
            }
        }
        // A parallel launch may have consumed the original headroom during
        // restoration. Check before writing the vault or consuming the checkpoint.
        let commit = self.launch_commit.lock().await;
        if let Err(err) = self.recheck_wake(entry, summary.engine_mode).await {
            drop(commit);
            runtime.cleanup(self.probe_os_processes).await;
            return Err(err);
        }
        if let Some(vault) = &self.vault
            && let Err(err) = vault.store().commit_hand_session(&summary, None).await
        {
            drop(commit);
            runtime.cleanup(self.probe_os_processes).await;
            return Err(err);
        }

        *entry.runtime.write().await = Some(runtime);
        if let Some(cleanup) = cleanup_entry {
            self.cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(hand_id.clone(), cleanup);
        }
        let mut meta = entry.meta.write().await;
        meta.runtime_id = memory::next_runtime_id();
        meta.summary = summary.clone();
        meta.agent_queue_frozen = false;
        meta.takeover_token = None;
        meta.human_note.clone_from(&req.human_note);
        meta.hibernated_checkpoint = None;
        Ok(summary)
    }

    async fn resume_hibernated_locked(
        &self,
        entry: &LiveHandEntry,
        hand_id: &HandId,
        req: &ResumeRequest,
        principal: &str,
    ) -> SahasraResult<(HandSummary, RestoredStorageCounts)> {
        let meta = entry.meta.read().await.clone();
        let enclave_name = &meta.summary.enclave;
        let engine_mode = meta.summary.engine_mode;
        let previous_engine = meta.summary.engine;

        let mut spawn_guard = self.admit_hibernated_wake(engine_mode).await?;
        let (mut storage, sequence) = self.load_hibernated_storage(&meta).await?;
        if NetPolicyGuard::parse_url_host_port(&storage.url).is_some() {
            self.enforce_network_url(enclave_name, &storage.url, Some(hand_id.clone()), principal)
                .await?;
        }
        let now = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_secs_f64();
        storage
            .cookies
            .retain(|cookie| cookie.expires.is_none_or(|expires| expires > now));

        let (runtime, restored, rss_mb) = match self
            .spawn_runtime_with_storage(
                hand_id,
                enclave_name,
                engine_mode,
                Some(previous_engine),
                &storage,
                &mut spawn_guard,
            )
            .await
        {
            Ok(ok) => ok,
            Err(err) => return Err(err),
        };

        if let Err(err) = validate_session_restore(previous_engine, &runtime, &storage, &restored) {
            runtime.cleanup(self.probe_os_processes).await;
            spawn_guard.disarm();
            return Err(err);
        }
        runtime
            .driver()
            .continue_snapshot_sequence(hand_id, sequence)
            .await;
        let refreshed_snapshot = if req.snapshot {
            match runtime
                .driver()
                .snapshot(hand_id, &SnapshotRequest::default())
                .await
            {
                Ok(snap) => Some(snap),
                Err(err) => {
                    runtime.cleanup(self.probe_os_processes).await;
                    spawn_guard.disarm();
                    return Err(err);
                }
            }
        } else {
            None
        };

        let result = self
            .commit_woken_runtime(entry, hand_id, runtime, rss_mb, req, refreshed_snapshot)
            .await;
        spawn_guard.disarm();
        Ok((result?, restored))
    }

    async fn resume_inner(
        &self,
        hand_id: HandId,
        req: ResumeRequest,
    ) -> SahasraResult<ResumeResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();
        let enclave_name = entry.meta.read().await.summary.enclave.clone();
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let (previous_state, summary, restored_from_checkpoint, restored_counts) = {
            let _op_guard = entry.op_lock.lock().await;
            entry.ensure_open()?;
            let current_state = entry.meta.read().await.summary.state;
            if current_state == HandState::Hibernated {
                let (summary, counts) = self
                    .resume_hibernated_locked(&entry, &hand_id, &req, &auth.principal)
                    .await?;
                (HandState::Hibernated, summary, true, counts)
            } else {
                let (prev, summary, effective_url) =
                    Self::apply_paused_resume(&entry, &hand_id, &req).await?;
                self.persist_hand_and_checkpoint(
                    &summary,
                    &effective_url,
                    json!({
                        "event": "resume",
                        "driver": summary.engine,
                        "previous_state": prev,
                        "state": summary.state,
                        "human_note": req.human_note,
                        "snapshot_rev": summary.snapshot_rev,
                    }),
                )
                .await?;
                (
                    prev,
                    summary,
                    false,
                    RestoredStorageCounts {
                        url_preserved: true,
                        cookies_restored: 0,
                        local_storage_restored: 0,
                    },
                )
            }
        };

        let interaction_mode = summary.interaction_mode;
        let url = summary.url.clone();
        let snapshot_rev = summary.snapshot_rev;

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Running,
            interaction_mode,
            url: url.clone(),
            rss_mb: summary.rss_mb,
            reason: req
                .human_note
                .clone()
                .or_else(|| restored_from_checkpoint.then(|| "woken from hibernation".to_owned())),
            timestamp: summary.updated_at,
        });

        self.record_audit(AuditRecord::new(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.resume",
            "ok",
            json!({
                "previous_state": previous_state,
                "engine": summary.engine,
                "interaction_mode": interaction_mode,
                "snapshot_rev": snapshot_rev,
                "restored_from_checkpoint": restored_from_checkpoint,
                "cookies_restored": restored_counts.cookies_restored,
                "local_storage_restored": restored_counts.local_storage_restored,
                "human_note": req.human_note,
            }),
        ))
        .await?;

        Ok(ResumeResponse {
            hand_id,
            engine: Some(summary.engine),
            previous_state,
            state: HandState::Running,
            interaction_mode,
            url,
            snapshot_rev,
            human_note: req.human_note,
            agent_queue_frozen: false,
            restored_from_checkpoint,
            cookies_restored: restored_counts.cookies_restored,
            local_storage_restored: restored_counts.local_storage_restored,
        })
    }

    async fn hibernate_hand_locked(
        &self,
        entry: &LiveHandEntry,
        hand_id: &HandId,
        reason: Option<&str>,
    ) -> SahasraResult<(HandState, HandSummary, StorageSnapshot)> {
        let (mut summary, previous_interaction_mode) = {
            let meta = entry.meta.read().await;
            (meta.summary.clone(), meta.previous_interaction_mode)
        };
        let previous_state = summary.state;
        summary.state = previous_state.transition_to(HandState::Hibernated)?;
        summary.pid = None;
        summary.rss_mb = 0;
        if summary.interaction_mode == InteractionMode::Takeover {
            summary.interaction_mode = previous_interaction_mode;
        }

        entry.ensure_open()?;
        let driver = entry.current_driver().await?;
        let storage = capture_session_storage(&driver).await?;
        let sequence = driver
            .snapshot_sequence(hand_id, summary.snapshot_rev)
            .await;
        summary.snapshot_rev = sequence.rev;
        if storage.url.is_empty() {
            return Err(SahasraError::ProtocolError(
                "browser returned an empty URL while capturing the session checkpoint".to_owned(),
            ));
        }
        if storage.url != "about:blank" || summary.url.is_some() {
            summary.url = Some(storage.url.clone());
        }
        summary.title = driver.title().await.ok().or(summary.title);
        summary.updated_at = Utc::now();

        if let Some(vault) = &self.vault {
            persist_hand_storage(
                vault,
                &summary,
                &storage,
                json!({
                    "event": "hibernate",
                    "driver": summary.engine,
                    "previous_state": previous_state,
                    "state": HandState::Hibernated,
                    "reason": reason,
                    "cookies_saved": storage.cookies.len(),
                    "local_storage_keys": storage.local_storage.len(),
                    "snapshot_rev": summary.snapshot_rev,
                    "next_elem_seq": sequence.next_elem_seq,
                }),
            )
            .await?;
        }

        if let Some(rt) = entry.runtime.write().await.take() {
            rt.cleanup(self.probe_os_processes).await;
        }
        {
            let mut reg = self
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            reg.remove(hand_id);
        }

        {
            let mut meta = entry.meta.write().await;
            meta.summary = summary.clone();
            meta.agent_queue_frozen = false;
            meta.takeover_token = None;
            meta.hibernated_checkpoint = Some((storage.clone(), sequence));
        }

        Ok((previous_state, summary, storage))
    }

    async fn hibernate_hand_inner(
        &self,
        hand_id: HandId,
        req: HibernateRequest,
        governor: Option<&memory::Usage>,
    ) -> SahasraResult<HibernateResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();
        let enclave_name = entry.meta.read().await.summary.enclave.clone();
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(ToOwned::to_owned);

        let (previous_state, summary, storage) = {
            let _op_guard = entry.op_lock.lock().await;
            if let Some(decision) = governor
                && !decision.can_still_evict(&*entry.meta.read().await)
            {
                return Err(SahasraError::TargetNotActionable(
                    "hand changed after the memory governor selected it".to_owned(),
                ));
            }
            self.hibernate_hand_locked(&entry, &hand_id, reason.as_deref())
                .await?
        };

        let cookies_saved = storage.cookies.len();
        let local_storage_keys = storage.local_storage.len();

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: hand_id.clone(),
            from: previous_state,
            to: HandState::Hibernated,
            interaction_mode: summary.interaction_mode,
            url: summary.url.clone(),
            rss_mb: 0,
            reason: reason
                .clone()
                .or_else(|| Some("hand hibernated".to_owned())),
            timestamp: summary.updated_at,
        });

        self.record_audit(AuditRecord::new(
            &summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.hibernate",
            "ok",
            json!({
                "previous_state": previous_state,
                "reason": reason,
                "cookies_saved": cookies_saved,
                "local_storage_keys": local_storage_keys,
                "checkpoint_saved": true,
            }),
        ))
        .await?;

        Ok(HibernateResponse {
            hand_id,
            previous_state,
            state: HandState::Hibernated,
            child_processes: 0,
            rss_mb: 0,
            checkpoint_saved: true,
            url: summary.url,
            cookies_saved,
            local_storage_keys,
        })
    }

    async fn commit_migrated_runtime(
        &self,
        entry: &LiveHandEntry,
        hand_id: &HandId,
        to_mode: EngineMode,
        new_runtime: LiveBrowserRuntime,
        new_rss_mb: u64,
    ) -> HandSummary {
        let new_pid = new_runtime.pid();
        let new_engine = new_runtime.engine();
        let cleanup_entry = new_runtime.cleanup_entry();
        let live_driver = new_runtime.driver();
        let new_url = live_driver
            .current_url()
            .await
            .ok()
            .filter(|u| !u.is_empty());
        let new_title = live_driver.title().await.ok();

        let old_runtime = {
            let mut rt_guard = entry.runtime.write().await;
            rt_guard.replace(new_runtime)
        };
        {
            let mut reg = self
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(cleanup) = cleanup_entry {
                reg.insert(hand_id.clone(), cleanup);
            } else {
                reg.remove(hand_id);
            }
        }

        let summary = {
            let mut meta = entry.meta.write().await;
            meta.summary.engine_mode = to_mode;
            meta.summary.engine = new_engine;
            meta.runtime_id = memory::next_runtime_id();
            meta.summary.pid = new_pid;
            meta.summary.rss_mb = new_rss_mb;
            if let Some(url) = new_url
                && (url != "about:blank" || meta.summary.url.is_some())
            {
                meta.summary.url = Some(url);
            }
            if let Some(title) = new_title {
                meta.summary.title = Some(title);
            }
            if to_mode == EngineMode::Eco
                && meta.summary.interaction_mode == InteractionMode::Takeover
            {
                meta.summary.interaction_mode = InteractionMode::Headless;
                meta.summary.state = HandState::Running;
                meta.agent_queue_frozen = false;
                meta.takeover_token = None;
            }
            meta.summary.updated_at = Utc::now();
            meta.summary.clone()
        };

        if let Some(old_rt) = old_runtime {
            old_rt.cleanup(self.probe_os_processes).await;
        }
        summary
    }

    async fn migrate_hand_locked(
        &self,
        entry: &LiveHandEntry,
        hand_id: &HandId,
        req: &MigrateRequest,
    ) -> SahasraResult<LiveMigrationOutcome> {
        entry.ensure_open()?;
        let (current_state, enclave_name, from_mode, from_engine, current_url) = {
            let meta = entry.meta.read().await;
            (
                meta.summary.state,
                meta.summary.enclave.clone(),
                meta.summary.engine_mode,
                meta.summary.engine,
                meta.summary.url.clone(),
            )
        };

        if !matches!(current_state, HandState::Running | HandState::Paused) {
            return Err(SahasraError::InvalidStateTransition {
                from: current_state,
                to: HandState::Running,
            });
        }

        let to_mode = req.target_mode;
        let fallback_url = current_url
            .clone()
            .unwrap_or_else(|| "about:blank".to_owned());
        let old_driver = entry.current_driver().await?;
        let exported = export_storage_best_effort(hand_id, Some(&old_driver), &fallback_url).await;

        if from_mode == to_mode && req.target_engine.is_none_or(|eng| eng == from_engine) {
            let cookies_total = exported.cookies.len();
            let local_storage_total = exported.local_storage.len();
            let summary = entry.meta.read().await.summary.clone();
            return Ok(LiveMigrationOutcome {
                noop: true,
                previous_state: current_state,
                from_mode,
                to_mode,
                from_engine,
                summary,
                storage: exported,
                restored: RestoredStorageCounts {
                    url_preserved: true,
                    cookies_restored: cookies_total,
                    local_storage_restored: local_storage_total,
                },
            });
        }

        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(SahasraError::Internal(
                "daemon is shutting down; cannot migrate hand".to_owned(),
            ));
        }

        let mut spawn_guard = MigrationSpawnGuard::new(self.probe_os_processes);
        let (new_runtime, restored, new_rss_mb) = match self
            .spawn_runtime_with_storage(
                hand_id,
                &enclave_name,
                to_mode,
                req.target_engine,
                &exported,
                &mut spawn_guard,
            )
            .await
        {
            Ok(ok) => ok,
            Err(err) => {
                spawn_guard.disarm();
                return Err(err);
            }
        };

        let last_rev = entry.meta.read().await.summary.snapshot_rev;
        let sequence = old_driver.snapshot_sequence(hand_id, last_rev).await;
        new_runtime
            .driver()
            .continue_snapshot_sequence(hand_id, sequence)
            .await;
        let summary = self
            .commit_migrated_runtime(entry, hand_id, to_mode, new_runtime, new_rss_mb)
            .await;
        spawn_guard.disarm();

        Ok(LiveMigrationOutcome {
            noop: false,
            previous_state: current_state,
            from_mode,
            to_mode,
            from_engine,
            summary,
            storage: exported,
            restored,
        })
    }

    async fn migrate_hand_inner(
        &self,
        hand_id: HandId,
        req: MigrateRequest,
    ) -> SahasraResult<MigrationReport> {
        let started = Instant::now();
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();
        let enclave_name = entry.meta.read().await.summary.enclave.clone();
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(ToOwned::to_owned);

        let outcome = {
            let _op_guard = entry.op_lock.lock().await;
            self.migrate_hand_locked(&entry, &hand_id, &req).await?
        };

        let cookies_total = outcome.storage.cookies.len();
        let local_storage_total = outcome.storage.local_storage.len();
        let to_engine = outcome.summary.engine;

        if !outcome.noop {
            self.persist_and_emit_migration(&hand_id, &outcome, reason.as_deref())
                .await?;
        }

        self.record_audit(AuditRecord::new(
            &outcome.summary.enclave,
            Some(hand_id.clone()),
            &auth.principal,
            "hand.migrate",
            "ok",
            json!({
                "from_mode": outcome.from_mode,
                "to_mode": outcome.to_mode,
                "from_engine": outcome.from_engine,
                "to_engine": to_engine,
                "cookies_migrated": outcome.restored.cookies_restored,
                "cookies_total": cookies_total,
                "local_storage_migrated": outcome.restored.local_storage_restored,
                "local_storage_total": local_storage_total,
                "noop": outcome.noop,
                "reason": reason,
            }),
        ))
        .await?;

        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let fallback_reason = (!outcome.noop
            && outcome.to_mode == EngineMode::Eco
            && to_engine == BrowserEngine::Chromium)
            .then(|| "lite_chromium_profile".to_owned());

        let (warnings, non_migratable_items) =
            MigrationReport::default_non_migratable(outcome.noop);
        Ok(MigrationReport {
            hand_id,
            from_mode: outcome.from_mode,
            to_mode: outcome.to_mode,
            from_engine: outcome.from_engine,
            to_engine,
            url: outcome.summary.url,
            url_preserved: outcome.restored.url_preserved,
            cookies_migrated: outcome.restored.cookies_restored,
            cookies_total,
            local_storage_migrated: outcome.restored.local_storage_restored,
            local_storage_total,
            dom_state_preserved: outcome.noop,
            duration_ms,
            fallback_reason,
            warnings,
            non_migratable_items,
        })
    }

    async fn delete_hand_inner(&self, hand_id: HandId) -> SahasraResult<HandSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let resolved = self.get_hand_entry(&hand_id).await?;
        let canonical_id = resolved.hand_id.clone();
        let enclave_name = resolved.meta.read().await.summary.enclave.clone();
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let entry = {
            let mut store = self.store.write().await;
            let entry = store
                .hands
                .get(&canonical_id)
                .cloned()
                .ok_or_else(|| SahasraError::HandNotFound(hand_id.to_string()))?;
            let from = entry.meta.read().await.summary.state;
            let _ = from.transition_to(HandState::Closed)?;
            store.hands.remove(&canonical_id);
            entry
        };

        // Cancel any in-flight wait/navigation immediately so `delete_hand` does not block
        // behind long operations holding `entry.op_lock`.
        entry.cancel.cancel();

        if let Some(session) = self.recordings.lock().await.remove(&canonical_id) {
            session.abort();
        }

        let (previous_state, closed_summary) = {
            let _op_guard = entry.op_lock.lock().await;
            terminate_live_hand(
                Arc::clone(&entry),
                Arc::clone(&self.cleanup_registry),
                self.probe_os_processes,
            )
            .await;

            close_live_hand_meta(&entry).await
        };

        self.emit_event(DaemonEvent::HandStateChanged {
            hand_id: closed_summary.hand_id.clone(),
            from: previous_state,
            to: HandState::Closed,
            interaction_mode: closed_summary.interaction_mode,
            url: closed_summary.url.clone(),
            rss_mb: 0,
            reason: Some("hand deleted".to_owned()),
            timestamp: closed_summary.updated_at,
        });

        if let Some(vault) = &self.vault {
            vault
                .store()
                .commit_hand_session(&closed_summary, None)
                .await?;
        }

        self.record_audit(AuditRecord::new(
            &closed_summary.enclave,
            Some(closed_summary.hand_id.clone()),
            &auth.principal,
            "hand.delete",
            "ok",
            json!({
                "previous_state": previous_state,
            }),
        ))
        .await?;

        Ok(closed_summary)
    }

    async fn start_swarm_run_inner(
        &self,
        req: SwarmRunRequest,
    ) -> SahasraResult<SwarmRunStatusResponse> {
        validate_swarm_request(&req)?;
        self.phase7
            .license()
            .current_gate()
            .require(CommercialFeature::LocalEnclaveAndSwarm)?;
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let participating_enclaves = collect_swarm_enclaves(&req);
        for enclave_name in &participating_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave_name, Some(&PolicyAction::CreateHand))
                .await?;
        }
        for task in &req.tasks {
            let task_enclave = task
                .enclave
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(&req.enclave);
            let enclave_cfg = self.net_guard.resolve_enclave(task_enclave).await;
            enforce_policy_or_deny(
                &*self.policy_hook,
                auth,
                req_auth.caller_source,
                &enclave_cfg,
                &PolicyAction::Navigate {
                    url: task.url.clone(),
                },
            )
            .await?;
            self.enforce_action_policies(
                &req_auth,
                &enclave_cfg,
                Some(task.url.clone()),
                &task.actions,
            )
            .await?;
        }

        let enclave = req.enclave.clone();
        let concurrency = req.concurrency;
        let bridge = self
            .swarm_bridge
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let status = bridge
            .run_with_caller(req, auth.clone(), req_auth.caller_source)
            .await?;

        {
            let mut store = self.store.write().await;
            store.swarms.insert(status.swarm_id.clone(), status.clone());
            store
                .swarm_enclaves
                .insert(status.swarm_id.clone(), participating_enclaves.clone());
        }

        if let Some(vault) = &self.vault {
            vault.persist_swarm_status(&status).await?;
        }

        self.record_audit(AuditRecord::new(
            &enclave,
            None,
            &auth.principal,
            "swarm.run",
            "ok",
            json!({
                "swarm_id": status.swarm_id,
                "total": status.total,
                "completed": status.completed,
                "failed": status.failed,
                "concurrency": concurrency,
                "enclaves": participating_enclaves,
            }),
        ))
        .await?;

        Ok(SwarmRunStatusResponse {
            status,
            enclaves: participating_enclaves,
        })
    }

    async fn start_dag_run_inner(&self, req: DagRunRequest) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let default_enclave = self.current_config_snapshot().default_enclave;
        let audit_enclave = req
            .enclave
            .clone()
            .unwrap_or_else(|| default_enclave.clone());
        let summary = self
            .phase456
            .start_dag_run_with_caller(req, &default_enclave, Some(req_auth))
            .await?;

        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.run",
            "ok",
            json!({
                "run_id": summary.run_id,
                "workflow_name": summary.workflow_name,
                "state": summary.state,
                "total_nodes": summary.total_nodes,
                "completed_nodes": summary.completed_nodes,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn approve_dag_node_inner(
        &self,
        run_id: String,
        req: DagApproveRequest,
    ) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let node_id = req.node_id.clone();
        let approved = req.approved;
        let summary = self
            .phase456
            .approve_dag_node_with_caller(&run_id, req, &auth.principal, Some(req_auth))
            .await?;

        let audit_enclave = summary
            .enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.approve",
            "ok",
            json!({
                "run_id": summary.run_id,
                "node_id": node_id,
                "approved": approved,
                "state": summary.state,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn resume_dag_run_inner(
        &self,
        run_id: String,
        req: DagResumeRequest,
    ) -> SahasraResult<DagRunSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = req_auth.auth.clone();
        let summary = self
            .phase456
            .resume_dag_run_with_caller(&run_id, req, Some(req_auth))
            .await?;

        let audit_enclave = summary
            .enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "dag.resume",
            "ok",
            json!({
                "run_id": summary.run_id,
                "state": summary.state,
                "total_nodes": summary.total_nodes,
                "completed_nodes": summary.completed_nodes,
            }),
        ))
        .await?;
        Ok(summary)
    }

    fn resolve_enclave_name(&self, requested: Option<&str>) -> SahasraResult<String> {
        let default_enclave = self.current_config_snapshot().default_enclave;
        let enclave_name = requested
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&default_enclave)
            .to_owned();
        EnclaveConfig::default_for(&enclave_name).validate()?;
        Ok(enclave_name)
    }

    async fn enclave_isolation_inner(
        &self,
        enclave: String,
    ) -> SahasraResult<EnclaveIsolationReport> {
        let req_auth = self.resolve_request_auth().await?;
        EnclaveConfig::default_for(&enclave).validate()?;
        let enclave_cfg = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let proxy_status = self.phase456.enclave_proxy_status(&enclave).await?;
        let live_proxy_addr = proxy_status
            .listen_addr
            .as_deref()
            .and_then(|raw| raw.parse::<SocketAddr>().ok());
        self.phase7.enclave_isolation(&enclave_cfg, live_proxy_addr)
    }

    async fn export_audit_inner(
        &self,
        query: AuditExportQuery,
    ) -> SahasraResult<AuditExportResponse> {
        let req_auth = self.resolve_request_auth().await?;
        if let Some(vault) = &self.vault
            && self.vault_owns_audit_sink
        {
            let entries = vault.list_signed_audit_entries().await?;
            return self.phase7.export_audit_signed(
                &entries,
                &query,
                req_auth.allowed_enclaves.as_deref(),
                true,
            );
        }

        let entries: Vec<SignedAuditEntry> = {
            let store = self.store.read().await;
            store.audit_chain.iter().cloned().collect()
        };
        let require_genesis = entries.first().is_none_or(|entry| entry.sequence == 0);
        self.phase7.export_audit_signed(
            &entries,
            &query,
            req_auth.allowed_enclaves.as_deref(),
            require_genesis,
        )
    }

    async fn invoke_api_hand_inner(
        &self,
        req: ApiHandInvokeRequest,
    ) -> SahasraResult<ApiResponseResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &enclave_name,
                Some(&PolicyAction::Navigate {
                    url: req.request.url.clone(),
                }),
            )
            .await?;
        let response = self.phase7.invoke_api_hand(enclave_cfg, req).await?;

        let target_host = NetPolicyGuard::parse_url_host_port(&response.url)
            .map(|(host, port)| format!("{host}:{port}"));
        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(response.hand_id.clone()),
            &auth.principal,
            "hand.api.invoke",
            "ok",
            json!({
                "method": response.method.as_str(),
                "target_host": target_host,
                "status_code": response.status_code,
                "truncated": response.truncated,
                "latency_ms": response.latency_ms,
            }),
        ))
        .await?;
        Ok(response)
    }

    async fn call_mcp_hand_inner(
        &self,
        req: McpHandCallRequest,
    ) -> SahasraResult<McpToolCallResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        let enclave_cfg = self
            .check_enclave_access(
                &req_auth,
                &enclave_name,
                Some(&PolicyAction::ExecuteAction {
                    action_name: format!("mcp:{}", req.tool_name),
                    url: None,
                }),
            )
            .await?;
        let mock = req.mock;
        let result = self.phase7.call_mcp_hand(enclave_cfg, req).await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(result.hand_id.clone()),
            &auth.principal,
            "hand.mcp.call",
            if result.is_error { "error" } else { "ok" },
            json!({
                "tool_name": result.tool_name,
                "mock": mock,
                "is_error": result.is_error,
                "latency_ms": result.latency_ms,
            }),
        ))
        .await?;
        Ok(result)
    }

    async fn execute_desktop_action_inner(
        &self,
        req: DesktopHandActionRequest,
    ) -> SahasraResult<DesktopActionResult> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let enclave_name = self.resolve_enclave_name(req.enclave.as_deref())?;
        req_auth.require_enclave(&enclave_name)?;
        let enclave_cfg = self.net_guard.resolve_enclave(&enclave_name).await;
        let approved = req.approved;
        let use_mock = req.use_mock;
        let result = self
            .phase7
            .execute_desktop_action_with_source(enclave_cfg, req, req_auth.caller_source)
            .await?;

        self.record_audit(AuditRecord::new(
            &enclave_name,
            Some(result.hand_id.clone()),
            &auth.principal,
            "hand.desktop.action",
            if result.ok { "ok" } else { "error" },
            json!({
                "action_kind": result.action_kind,
                "approved": approved,
                "use_mock": use_mock,
                "ok": result.ok,
                "latency_ms": result.latency_ms,
            }),
        ))
        .await?;
        Ok(result)
    }

    async fn activate_license_inner(
        &self,
        req: LicenseKeyRequest,
    ) -> SahasraResult<LicenseStatusResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let status = self.phase7.license().activate_license(&req.license_key)?;
        self.refresh_swarm_bridge_gate();

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "license.activate",
            "ok",
            json!({
                "edition": status.edition,
                "license_id": status.license_id,
                "seats": status.seats,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn verify_license_inner(
        &self,
        req: LicenseKeyRequest,
    ) -> SahasraResult<LicenseVerifyResponse> {
        let _auth = self.resolve_request_auth().await?;
        Ok(self.phase7.license().verify_license(&req.license_key))
    }

    async fn rbac_status_inner(
        &self,
        auth_header: Option<String>,
    ) -> SahasraResult<RbacStatusResponse> {
        let auth = match auth_header
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(cred) => self.phase7.rbac().authenticate(Some(cred))?,
            None => self.resolve_request_auth().await?.auth,
        };
        Ok(self.phase7.rbac().status(&auth))
    }

    async fn mint_rbac_token_inner(
        &self,
        req: MintTokenRequest,
    ) -> SahasraResult<MintTokenResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let caller_scope = req_auth.token_caller_scope();
        let (minted, record) = self
            .phase7
            .rbac()
            .mint_token_with_record_for_caller(req, Some(&caller_scope))?;
        if let Some(vault) = &self.vault {
            vault.upsert_rbac_token(&record).await?;
        }

        let audit_enclave = record
            .allowed_enclaves
            .first()
            .filter(|name| name.as_str() != "*")
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            None,
            &auth.principal,
            "rbac.token.mint",
            "ok",
            json!({
                "token_id": minted.token_id,
                "principal": minted.principal,
                "role": minted.role,
            }),
        ))
        .await?;
        Ok(minted)
    }

    async fn revoke_rbac_token_inner(
        &self,
        token_id: String,
    ) -> SahasraResult<RevokeTokenResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let caller_scope = req_auth.token_caller_scope();
        let trimmed = token_id.trim();
        let mut revoked = self
            .phase7
            .rbac()
            .revoke_token_for_caller(trimmed, Some(&caller_scope))?;
        if let Some(vault) = &self.vault
            && (revoked || !caller_scope.is_enclave_scoped())
        {
            revoked = vault.revoke_rbac_token(trimmed).await? || revoked;
        }

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "rbac.token.revoke",
            "ok",
            json!({
                "token_id": trimmed,
                "revoked": revoked,
            }),
        ))
        .await?;

        Ok(RevokeTokenResponse {
            token_id: trimmed.to_owned(),
            revoked,
        })
    }

    async fn list_fleet_nodes_inner(&self) -> SahasraResult<FleetSnapshot> {
        let _auth = self.resolve_request_auth().await?;
        let overflow_mode = self.current_config_snapshot().overflow_mode;
        Ok(self.phase7.fleet().snapshot(overflow_mode))
    }

    async fn register_fleet_node_inner(
        &self,
        req: RegisterFleetNodeRequest,
    ) -> SahasraResult<CloudNodeSpec> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let spec = self.phase7.fleet().register_node(req)?;
        if let Some(vault) = &self.vault {
            vault.upsert_fleet_node(&spec).await?;
        }
        let default_enclave = self.current_config_snapshot().default_enclave;

        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "fleet.node.register",
            "ok",
            json!({
                "node_id": spec.node_id,
                "region": spec.region,
                "total_ram_mb": spec.total_ram_mb,
                "max_hands": spec.max_hands,
            }),
        ))
        .await?;
        Ok(spec)
    }

    async fn delete_fleet_node_inner(
        &self,
        node_id: String,
    ) -> SahasraResult<DeleteFleetNodeResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let mut response = self.phase7.fleet().remove_node(&node_id);
        if let Some(vault) = &self.vault {
            response.removed =
                vault.delete_fleet_node(&response.node_id).await? || response.removed;
        }

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "fleet.node.delete",
            "ok",
            json!({
                "node_id": response.node_id,
                "removed": response.removed,
            }),
        ))
        .await?;
        Ok(response)
    }

    async fn plan_fleet_placement_inner(
        &self,
        req: FleetPlanRequest,
    ) -> SahasraResult<FleetPlacementDecision> {
        let req_auth = self.resolve_request_auth().await?;
        let cfg = self.current_config_snapshot();
        let target_enclave = req
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&cfg.default_enclave);
        req_auth.require_enclave(target_enclave)?;
        let (_active_hands, current_ram_mb) = self.admission_usage().await?;
        let gate = self.phase7.license().current_gate();
        self.phase7.fleet().plan_placement(
            &gate,
            &req,
            &cfg.default_enclave,
            cfg.overflow_mode,
            current_ram_mb,
            cfg.max_ram_mb,
        )
    }

    async fn create_multicursor_group_inner(
        &self,
        mut req: CreateMultiCursorGroupRequest,
    ) -> SahasraResult<MultiCursorGroupInfo> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let default_enclave = self.current_config_snapshot().default_enclave;

        let mut participating = BTreeSet::new();
        if let Ok(leader_entry) = self.get_hand_entry(&req.leader).await {
            req.leader = leader_entry.hand_id.clone();
            let leader_enclave = leader_entry.meta.read().await.summary.enclave.clone();
            participating.insert(leader_enclave);
        }
        for follower in &mut req.followers {
            if let Ok(follower_entry) = self.get_hand_entry(&follower.hand_id).await {
                let canonical_follower = follower_entry.hand_id.clone();
                let actual_enclave = follower_entry.meta.read().await.summary.enclave.clone();
                if let Some(ref declared) = follower.enclave {
                    let trimmed = declared.trim();
                    if !trimmed.is_empty() && trimmed != actual_enclave {
                        return Err(SahasraError::PolicyDenied(format!(
                            "follower hand `{canonical_follower}` belongs to enclave `{actual_enclave}`, not `{trimmed}`"
                        )));
                    }
                }
                follower.hand_id = canonical_follower;
                follower.enclave = Some(actual_enclave.clone());
                participating.insert(actual_enclave);
            } else if let Some(ref declared) = follower.enclave {
                let trimmed = declared.trim();
                if !trimmed.is_empty() {
                    validate_enclave_name(trimmed)?;
                    participating.insert(trimmed.to_owned());
                }
            }
        }
        if participating.is_empty() {
            participating.insert(default_enclave.clone());
        }
        let extra_enclaves: Vec<String> = participating.into_iter().collect();
        for enclave in &extra_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave, Some(&PolicyAction::CreateHand))
                .await?;
        }

        let audit_enclave = extra_enclaves.first().cloned().unwrap_or(default_enclave);
        let info = self
            .phase456
            .create_multicursor_group_with_enclaves(req, extra_enclaves)
            .await?;

        self.record_audit(AuditRecord::new(
            &audit_enclave,
            Some(info.leader.clone()),
            &auth.principal,
            "multicursor.group.create",
            "ok",
            json!({
                "group_id": info.group_id,
                "leader": info.leader,
                "follower_count": info.followers.len(),
            }),
        ))
        .await?;
        Ok(info)
    }

    async fn broadcast_multicursor_inner(
        &self,
        group_id: String,
        req: MultiCursorBroadcastRequest,
    ) -> SahasraResult<MultiCursorBroadcastSummary> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let group_enclaves = self.phase456.multicursor_group_enclaves(&group_id).await?;
        if !req_auth.allows_all_enclaves(&group_enclaves) {
            return Err(SahasraError::PolicyDenied(format!(
                "principal `{}` is not permitted to broadcast to multi-cursor group `{group_id}`",
                auth.principal
            )));
        }
        for enclave in &group_enclaves {
            let _ = self
                .check_enclave_access(&req_auth, enclave, Some(&PolicyAction::CreateHand))
                .await?;
        }
        let summary = self
            .phase456
            .broadcast_multicursor_with_executor(&group_id, req, Some(self))
            .await?;

        let audit_enclave = group_enclaves
            .first()
            .cloned()
            .unwrap_or_else(|| self.current_config_snapshot().default_enclave);
        self.record_audit(AuditRecord::new(
            &audit_enclave,
            Some(summary.leader.clone()),
            &auth.principal,
            "multicursor.broadcast",
            "ok",
            json!({
                "group_id": summary.group_id,
                "seq": summary.seq,
                "total_followers": summary.total_followers,
                "delivered": summary.delivered,
                "skipped": summary.skipped,
                "failed": summary.failed,
            }),
        ))
        .await?;
        Ok(summary)
    }

    async fn execute_live_follower_click(
        &self,
        hand_id: HandId,
        target: sahasra_swarm::SemanticTarget,
    ) -> SahasraResult<()> {
        let snap = self
            .snapshot_inner(hand_id.clone(), SnapshotRequest::default())
            .await?;
        if let Some(handle) = resolve_semantic_target_handle(&hand_id, &snap.nodes, &target) {
            let _ = self
                .act_inner(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Click { handle }],
                    },
                )
                .await?;
            return Ok(());
        }

        if let Some(selector) = target
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let selector_json = serde_json::to_string(selector).map_err(|err| {
                SahasraError::Internal(format!("failed to serialize click CSS selector: {err}"))
            })?;
            let expression = format!(
                "(() => {{ const el = document.querySelector({selector_json}); if (!el) throw new Error('selector not found'); el.click(); return true; }})()"
            );
            let _ = self
                .act_inner(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Eval { expression }],
                    },
                )
                .await?;
            return Ok(());
        }

        Err(SahasraError::ProtocolError(format!(
            "multicursor follower `{hand_id}` could not resolve click target `{target:?}`"
        )))
    }

    async fn execute_live_follower_type(
        &self,
        hand_id: HandId,
        target: sahasra_swarm::SemanticTarget,
        text_template: String,
        submit: bool,
    ) -> SahasraResult<()> {
        let snap = self
            .snapshot_inner(hand_id.clone(), SnapshotRequest::default())
            .await?;
        if let Some(handle) = resolve_semantic_target_handle(&hand_id, &snap.nodes, &target) {
            let _ = self
                .act_inner(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Type {
                            handle,
                            text: text_template,
                            submit,
                        }],
                    },
                )
                .await?;
            return Ok(());
        }

        if let Some(selector) = target
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let selector_json = serde_json::to_string(selector).map_err(|err| {
                SahasraError::Internal(format!("failed to serialize type CSS selector: {err}"))
            })?;
            let text_json = serde_json::to_string(&text_template).map_err(|err| {
                SahasraError::Internal(format!("failed to serialize type text: {err}"))
            })?;
            let submit_js = if submit {
                "if (el.form && typeof el.form.requestSubmit === 'function') { el.form.requestSubmit(); } else if (el.form) { el.form.submit(); }"
            } else {
                ""
            };
            let expression = format!(
                "(() => {{ const el = document.querySelector({selector_json}); if (!el) throw new Error('selector not found'); el.focus(); el.value = {text_json}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); {submit_js} return true; }})()"
            );
            let _ = self
                .act_inner(
                    hand_id,
                    ActRequest {
                        actions: vec![ActKind::Eval { expression }],
                    },
                )
                .await?;
            return Ok(());
        }

        Err(SahasraError::ProtocolError(format!(
            "multicursor follower `{hand_id}` could not resolve type target `{target:?}`"
        )))
    }

    async fn execute_follower_action_inner(
        &self,
        hand_id: HandId,
        action: SemanticAction,
        jitter_ms: u64,
    ) -> SahasraResult<MultiCursorFollowerOutcome> {
        let entry = {
            let store = self.store.read().await;
            store.hands.get(&hand_id).cloned()
        };
        let Some(entry) = entry else {
            return Ok(MultiCursorFollowerOutcome::BusOnly);
        };
        let is_live = entry.meta.read().await.summary.state.is_live();
        if !is_live {
            return Ok(MultiCursorFollowerOutcome::BusOnly);
        }

        if jitter_ms > 0 {
            tokio::time::sleep(Duration::from_millis(jitter_ms.min(5_000))).await;
        }

        match action {
            SemanticAction::Navigate { url_template } => {
                let _ = self
                    .navigate_inner(
                        hand_id,
                        NavigateRequest {
                            url: Some(url_template),
                            action: NavigateAction::Goto,
                        },
                    )
                    .await?;
            }
            SemanticAction::Click { target } => {
                self.execute_live_follower_click(hand_id, target).await?;
            }
            SemanticAction::Type {
                target,
                text_template,
                submit,
            } => {
                self.execute_live_follower_type(hand_id, target, text_template, submit)
                    .await?;
            }
            SemanticAction::Scroll {
                delta_x, delta_y, ..
            } => {
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Eval {
                                expression: format!("window.scrollBy({delta_x}, {delta_y})"),
                            }],
                        },
                    )
                    .await?;
            }
            SemanticAction::Key { key } => {
                let _ = self
                    .act_inner(
                        hand_id,
                        ActRequest {
                            actions: vec![ActKind::Key { key }],
                        },
                    )
                    .await?;
            }
        }

        Ok(MultiCursorFollowerOutcome::Executed {
            redacted_summary: None,
        })
    }

    async fn start_enclave_proxy_inner(
        &self,
        enclave: String,
        req: StartProxyRequest,
    ) -> SahasraResult<EnclaveProxyStatus> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let status = self.phase456.start_enclave_proxy(&enclave, req).await?;

        self.record_audit(AuditRecord::new(
            &status.enclave,
            None,
            &auth.principal,
            "enclave.proxy.start",
            "ok",
            json!({
                "listen_addr": status.listen_addr,
                "routing_mode": status.routing_mode,
                "fail_closed": status.fail_closed,
                "upstream_configured": status.upstream_configured,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn stop_enclave_proxy_inner(&self, enclave: String) -> SahasraResult<EnclaveProxyStatus> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
        let status = self.phase456.stop_enclave_proxy(&enclave).await?;

        self.record_audit(AuditRecord::new(
            &status.enclave,
            None,
            &auth.principal,
            "enclave.proxy.stop",
            "ok",
            json!({
                "requests_allowed": status.requests_allowed,
                "requests_blocked": status.requests_blocked,
                "fail_closed_blocks": status.fail_closed_blocks,
            }),
        ))
        .await?;
        Ok(status)
    }

    async fn request_shutdown_inner(
        &self,
        req: ShutdownRequest,
    ) -> SahasraResult<ShutdownResponse> {
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let closed_hands = self.shutdown_and_count().await;

        let default_enclave = self.current_config_snapshot().default_enclave;
        self.record_audit(AuditRecord::new(
            &default_enclave,
            None,
            &auth.principal,
            "daemon.shutdown",
            "ok",
            json!({
                "closed_hands": closed_hands,
                "force": req.force,
                "reason": req.reason,
            }),
        ))
        .await?;

        Ok(ShutdownResponse {
            shutting_down: true,
            closed_hands,
        })
    }

    async fn start_hand_screencast_inner(
        &self,
        hand_id: HandId,
        config: ScreencastConfig,
    ) -> SahasraResult<mpsc::Receiver<ScreencastWireFrame>> {
        let req_auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();

        let enclave_name = {
            let meta = entry.meta.read().await;
            if !matches!(meta.summary.state, HandState::Running | HandState::Paused) {
                return Err(SahasraError::InvalidStateTransition {
                    from: meta.summary.state,
                    to: HandState::Running,
                });
            }
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let driver = match entry.current_driver().await? {
            LiveHandDriver::Chromium(cdp) => cdp,
            LiveHandDriver::NativeEco(_) => {
                return Err(SahasraError::PolicyDenied(
                    "native Eco engine hands do not support visual screencast; migrate hand to `full` mode first"
                        .to_owned(),
                ));
            }
            LiveHandDriver::ExternalEco(_) => {
                return Err(SahasraError::PolicyDenied(
                    "external Eco engine hands do not support visual screencast; migrate hand to `full` mode first"
                        .to_owned(),
                ));
            }
            #[cfg(test)]
            LiveHandDriver::Stub(_) => {
                return Err(SahasraError::PolicyDenied(
                    "stub driver does not support visual screencast".to_owned(),
                ));
            }
        };
        let sanitized = sanitize_screencast_config(&config);
        let fps_target = every_nth_frame_to_fps(sanitized.every_nth_frame);
        let cdp_rx = driver.start_screencast(sanitized.clone()).await?;
        let (tx, rx) = mpsc::channel(8);

        tokio::spawn(run_live_screencast_forwarder(
            hand_id, driver, cdp_rx, tx, sanitized, fps_target,
        ));

        Ok(rx)
    }

    async fn send_human_input_inner(
        &self,
        hand_id: HandId,
        req: HumanInputRequest,
    ) -> SahasraResult<HumanInputResponse> {
        let started = Instant::now();
        let req_auth = self.resolve_request_auth().await?;
        let auth = &req_auth.auth;
        let validated = req.to_proto_event()?;
        let kind = req.kind_str().to_owned();
        let entry = self.get_hand_entry(&hand_id).await?;
        let hand_id = entry.hand_id.clone();

        let enclave_name = {
            let meta = entry.meta.read().await;
            if !matches!(meta.summary.state, HandState::Running | HandState::Paused) {
                return Err(SahasraError::InvalidStateTransition {
                    from: meta.summary.state,
                    to: HandState::Paused,
                });
            }
            meta.summary.enclave.clone()
        };
        let _ = self
            .check_enclave_access(&req_auth, &enclave_name, None)
            .await?;

        let driver = entry.current_driver().await?;

        let audit_detail = match validated {
            ValidatedHumanInput::Pointer(ptr) => {
                let detail = json!({
                    "kind": kind,
                    "event": ptr.kind.as_cdp_type(),
                    "x": ptr.x,
                    "y": ptr.y,
                    "button": ptr.button.as_cdp_button(),
                    "click_count": ptr.click_count,
                });
                driver.dispatch_pointer_input(ptr.clone()).await?;
                self.emit_event(DaemonEvent::CursorMoved {
                    hand_id: hand_id.clone(),
                    actor: "human".to_owned(),
                    color_token: "amber".to_owned(),
                    x: ptr.x,
                    y: ptr.y,
                    viewport_width: DEFAULT_VIEWPORT_WIDTH,
                    viewport_height: DEFAULT_VIEWPORT_HEIGHT,
                    target_handle: None,
                    label: Some(format!("human:{}", ptr.kind.as_cdp_type())),
                    timestamp: Utc::now(),
                });
                detail
            }
            ValidatedHumanInput::Key(key) => {
                let detail = json!({
                    "kind": kind,
                    "event": key.kind.as_cdp_type(),
                    "key": key.key,
                    "modifiers": key.modifiers,
                });
                driver.dispatch_key_input(key).await?;
                detail
            }
        };

        {
            let mut meta = entry.meta.write().await;
            meta.summary.updated_at = Utc::now();
        }

        if let Err(err) = self
            .record_audit(AuditRecord::new(
                &enclave_name,
                Some(hand_id.clone()),
                &auth.principal,
                "hand.input",
                "ok",
                audit_detail,
            ))
            .await
        {
            tracing::warn!(
                hand_id = %hand_id,
                error = %err,
                "failed to record hand.input audit"
            );
        }

        let rtt_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(HumanInputResponse {
            hand_id: hand_id.to_string(),
            accepted: true,
            kind,
            rtt_ms,
        })
    }

    async fn governor_status_inner(&self) -> SahasraResult<RamGovernorStatus> {
        let _auth = self.auth_provider.authenticate(None).await?;
        let limit_mb = self.current_config_snapshot().max_ram_mb;
        let snapshot = self.collect_governor_snapshot().await?;
        let used_mb = snapshot.used_mb;

        let utilization_pct = compute_utilization_pct(used_mb, limit_mb);
        let overshoot_pct = compute_overshoot_pct(used_mb, limit_mb);
        let watermark = watermark_for_usage(used_mb, limit_mb);
        let recommended_evictions = if watermark == "critical" {
            let target_reclaim_mb = used_mb.saturating_sub(target_mb_below_warn(limit_mb));
            RamGovernor::select_lru_evictions(&snapshot.candidates, target_reclaim_mb)
                .into_iter()
                .map(|id| id.to_string())
                .collect()
        } else {
            Vec::new()
        };

        Ok(RamGovernorStatus {
            watermark: watermark.to_owned(),
            used_mb,
            limit_mb,
            utilization_pct,
            overshoot_pct,
            active_hands: snapshot.active,
            hibernated_hands: snapshot.hibernated,
            recommended_evictions,
        })
    }

    async fn enforce_governor_inner(
        &self,
        req: RamGovernorEnforceRequest,
    ) -> SahasraResult<RamGovernorEnforceResponse> {
        let started = Instant::now();
        let _auth = self.auth_provider.authenticate(None).await?;
        let dry_run = req.dry_run.unwrap_or(false);
        let limit_mb = self.current_config_snapshot().max_ram_mb;

        let snapshot = self.collect_governor_snapshot().await?;
        let used_mb_before = snapshot.used_mb;
        let watermark_before = watermark_for_usage(used_mb_before, limit_mb);

        let target_reclaim_mb = if let Some(force_target) = req.force_target_mb {
            used_mb_before.saturating_sub(force_target)
        } else if watermark_before == "critical" {
            used_mb_before.saturating_sub(target_mb_below_warn(limit_mb))
        } else {
            0
        };

        let selected = RamGovernor::select_lru_evictions(&snapshot.candidates, target_reclaim_mb);

        if dry_run {
            let enforcement_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(RamGovernorEnforceResponse {
                watermark_before: watermark_before.to_owned(),
                watermark_after: watermark_before.to_owned(),
                used_mb_before,
                used_mb_after: used_mb_before,
                limit_mb,
                overshoot_pct: compute_overshoot_pct(used_mb_before, limit_mb),
                evicted_hands: selected.into_iter().map(|id| id.to_string()).collect(),
                enforcement_ms,
                dry_run: true,
            });
        }

        let mut evicted_hands = Vec::with_capacity(selected.len());
        let mut affected_ids = Vec::with_capacity(selected.len());
        for hand_id in selected {
            match self
                .hibernate_hand_inner(
                    hand_id.clone(),
                    HibernateRequest {
                        reason: Some("ram governor lru auto-eviction".to_owned()),
                    },
                    Some(&snapshot),
                )
                .await
            {
                Ok(_) => {
                    evicted_hands.push(hand_id.to_string());
                    affected_ids.push(hand_id);
                }
                Err(err) => {
                    tracing::warn!(
                        hand_id = %hand_id,
                        error = %err,
                        "RAM governor failed to hibernate candidate live hand"
                    );
                }
            }
        }

        let (active_hands_after, used_mb_after) = self.refresh_entries_rss(None).await;
        let watermark_after = watermark_for_usage(used_mb_after, limit_mb);
        let overshoot_pct = compute_overshoot_pct(used_mb_after, limit_mb);

        if !evicted_hands.is_empty() || watermark_before != "normal" {
            self.emit_event(DaemonEvent::RamPressureWarning {
                used_mb: used_mb_after,
                limit_mb,
                active_hands: active_hands_after,
                watermark: watermark_after.to_owned(),
                affected_hands: affected_ids,
                timestamp: Utc::now(),
            });
        }

        let enforcement_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(RamGovernorEnforceResponse {
            watermark_before: watermark_before.to_owned(),
            watermark_after: watermark_after.to_owned(),
            used_mb_before,
            used_mb_after,
            limit_mb,
            overshoot_pct,
            evicted_hands,
            enforcement_ms,
            dry_run: false,
        })
    }

    fn is_external_eco_disabled(&self) -> bool {
        self.disable_external_eco
            .unwrap_or_else(external_eco_disabled)
    }

    fn probe_external_eco_override(
        &self,
        engine: BrowserEngine,
    ) -> Option<(BrowserEngine, PathBuf)> {
        let path = self.eco_binary_overrides.get(&engine)?;
        match discover_eco_binary_with(engine, Some(path.as_os_str()), None) {
            Ok(discovered) => Some((engine, discovered.path)),
            Err(err) => {
                tracing::warn!(
                    engine = %engine,
                    path = %path.display(),
                    error = %err,
                    "configured external Eco binary override is invalid or non-executable"
                );
                None
            }
        }
    }

    fn probe_external_eco_env_or_path(
        &self,
        engine: BrowserEngine,
    ) -> Option<(BrowserEngine, PathBuf)> {
        if !self.probe_os_processes {
            return None;
        }
        discover_eco_binary(engine)
            .ok()
            .map(|discovered| (engine, discovered.path))
    }

    fn resolve_external_eco_binary(
        &self,
        engine: BrowserEngine,
    ) -> Option<(BrowserEngine, PathBuf)> {
        if self.is_external_eco_disabled() {
            return None;
        }
        self.probe_external_eco_override(engine)
            .or_else(|| self.probe_external_eco_env_or_path(engine))
    }

    fn resolve_live_browser_target(
        &self,
        mode: EngineMode,
        explicit: Option<BrowserEngine>,
        enclave: &EnclaveConfig,
        url: Option<&str>,
    ) -> SahasraResult<LiveBrowserTarget> {
        let requested = explicit.or_else(|| {
            (mode == EngineMode::Eco && enclave.engine.driver.engine_mode() == EngineMode::Eco)
                .then_some(enclave.engine.driver)
        });
        if let Some(engine) = requested {
            if !engine.supports_mode(mode) {
                return Err(SahasraError::InvalidConfig(format!(
                    "engine `{engine}` does not support mode `{mode}`"
                )));
            }
            match engine {
                BrowserEngine::Chromium => return Ok(LiveBrowserTarget::Chromium),
                BrowserEngine::NativeHttpEco => return native_eco_target(enclave, url),
                BrowserEngine::Camoufox => {
                    return Err(SahasraError::BrowserNotFound(
                        "camoufox is unsupported by the live daemon".to_owned(),
                    ));
                }
                engine => {
                    let (_, binary) =
                        self.resolve_external_eco_binary(engine).ok_or_else(|| {
                            SahasraError::BrowserNotFound(format!(
                                "requested Eco engine `{engine}` is unavailable"
                            ))
                        })?;
                    return Ok(LiveBrowserTarget::ExternalEco(engine, binary));
                }
            }
        }
        if mode == EngineMode::Eco {
            if let Some((engine, binary)) = EXTERNAL_ECO_ENGINES
                .into_iter()
                .find_map(|engine| self.resolve_external_eco_binary(engine))
            {
                return Ok(LiveBrowserTarget::ExternalEco(engine, binary));
            }
            if is_native_eco_compatible_url(url) {
                return native_eco_target(enclave, url);
            }
        }
        Ok(LiveBrowserTarget::Chromium)
    }

    async fn sample_external_eco_rss_mb(&self, pid: u32) -> u64 {
        let sampled = self.sample_rss_for_pids(&[pid]).await;
        sampled
            .get(&pid)
            .copied()
            .filter(|&mb| mb > 0)
            .unwrap_or(ECO_ENGINE_ESTIMATED_RAM_MB)
            .max(1)
    }

    async fn spawn_external_eco_runtime<G: SpawnGuardHooks>(
        &self,
        hand_id: &HandId,
        enclave: &str,
        engine: BrowserEngine,
        binary: PathBuf,
        guard: &mut G,
    ) -> SahasraResult<(LiveBrowserRuntime, u32)> {
        let debug_port = allocate_ephemeral_port()?;
        let profile_dir = if engine == BrowserEngine::Lightpanda {
            None
        } else {
            let dir = self.allocate_profile_dir(enclave, hand_id);
            tokio::fs::create_dir_all(&dir).await.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create external Eco profile directory `{}`: {err}",
                    dir.display()
                ))
            })?;
            guard.record_profile_dir(dir.clone());
            Some(dir)
        };

        let args = build_external_eco_launch_args(
            hand_id,
            engine,
            binary.clone(),
            profile_dir.as_deref(),
            debug_port,
        );

        let mut child = tokio::process::Command::new(&binary)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    SahasraError::BrowserNotFound(format!(
                        "external Eco binary `{}` not found while launching `{engine}` for hand `{hand_id}`: {err}",
                        binary.display()
                    ))
                } else {
                    SahasraError::Internal(format!(
                        "failed to spawn `{}` ({engine}) for hand `{hand_id}`: {err}",
                        binary.display()
                    ))
                }
            })?;

        let Some(pid) = child.id() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            remove_optional_profile_dir(profile_dir.as_deref()).await;
            return Err(SahasraError::Internal(format!(
                "spawned external Eco process `{}` ({engine}) exited before PID could be recorded",
                binary.display()
            )));
        };
        guard.record_pid(pid);

        let driver = match poll_and_connect_external_eco_driver(
            engine,
            debug_port,
            &mut child,
            EXTERNAL_ECO_CONNECT_TIMEOUT,
        )
        .await
        {
            Ok(driver) => driver,
            Err(err) => {
                kill_and_reap_child(&mut child, pid).await;
                remove_optional_profile_dir(profile_dir.as_deref()).await;
                return Err(err);
            }
        };

        Ok((
            LiveBrowserRuntime::ExternalEco {
                engine,
                driver,
                child: Arc::new(TokioMutex::new(Some(child))),
                pid,
                profile_dir,
            },
            pid,
        ))
    }

    async fn launch_initial_external_eco(
        &self,
        hand_id: &HandId,
        validated: &ValidatedCreateHand,
        engine: BrowserEngine,
        binary: PathBuf,
        spawn_guard: &mut InFlightSpawnGuard,
    ) -> SahasraResult<(LiveBrowserRuntime, Option<String>, Option<String>, u64)> {
        let (runtime, pid) = match self
            .spawn_external_eco_runtime(hand_id, &validated.enclave, engine, binary, spawn_guard)
            .await
        {
            Ok(launched) => launched,
            Err(err) => {
                spawn_guard.disarm();
                return Err(err);
            }
        };

        let live_driver = runtime.driver();
        if let Some(url) = validated
            .url
            .as_deref()
            .filter(|raw| !raw.eq_ignore_ascii_case("about:blank"))
            && let LiveHandDriver::ExternalEco(ref eco_driver) = live_driver
            && let Err(err) = eco_driver.navigate(url).await
        {
            runtime.cleanup(self.probe_os_processes).await;
            spawn_guard.disarm();
            return Err(err);
        }

        let (summary_url, summary_title) =
            resolve_initial_page_metadata(&live_driver, validated.url.as_deref()).await;
        let rss_mb = self.sample_external_eco_rss_mb(pid).await;
        Ok((runtime, summary_url, summary_title, rss_mb))
    }

    async fn spawn_external_eco_with_storage<G: SpawnGuardHooks>(
        &self,
        hand_id: &HandId,
        enclave: &str,
        engine: BrowserEngine,
        binary: PathBuf,
        storage: &StorageSnapshot,
        guard: &mut G,
    ) -> SahasraResult<(LiveBrowserRuntime, RestoredStorageCounts, u64)> {
        let (runtime, pid) = self
            .spawn_external_eco_runtime(hand_id, enclave, engine, binary, guard)
            .await?;

        let restored = match runtime.driver() {
            LiveHandDriver::ExternalEco(ref eco_driver) => {
                match restore_storage_to_external_eco(eco_driver, storage).await {
                    Ok(counts) => counts,
                    Err(err) => {
                        runtime.cleanup(self.probe_os_processes).await;
                        return Err(err);
                    }
                }
            }
            LiveHandDriver::Chromium(_) | LiveHandDriver::NativeEco(_) => {
                runtime.cleanup(self.probe_os_processes).await;
                return Err(SahasraError::Internal(
                    "external Eco runtime unexpectedly yielded non-ExternalEco driver".to_owned(),
                ));
            }
            #[cfg(test)]
            LiveHandDriver::Stub(_) => {
                runtime.cleanup(self.probe_os_processes).await;
                return Err(SahasraError::Internal(
                    "external Eco runtime unexpectedly yielded test stub driver".to_owned(),
                ));
            }
        };

        let rss_mb = self.sample_external_eco_rss_mb(pid).await;
        Ok((runtime, restored, rss_mb))
    }
}

impl ControlPlaneBackend for LiveChromiumBackend {
    fn health(&self) -> BoxFuture<'_, SahasraResult<HealthResponse>> {
        Box::pin(async move {
            let (active_hands, total_rss_mb) = self.refresh_entries_rss(None).await;

            let max_ram_mb = self.current_config_snapshot().max_ram_mb;
            Ok(HealthResponse {
                status: "ok".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                pid: std::process::id(),
                uptime_secs: self.started_at.elapsed().as_secs(),
                edition: self.phase7.license().edition(),
                active_hands,
                total_rss_mb,
                max_ram_mb,
                socket_path: self.socket_path.clone(),
                driver: Some("chromium".to_owned()),
            })
        })
    }

    fn license_status(&self) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>> {
        Box::pin(async move { Ok(self.phase7.license().status()) })
    }

    fn list_enclaves(&self) -> BoxFuture<'_, SahasraResult<Vec<EnclaveConfig>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let default_enclave = self.current_config_snapshot().default_enclave;
            let mut enclaves = self.net_guard.list_enclaves().await;
            if !enclaves
                .iter()
                .any(|cfg| cfg.enclave.name == default_enclave)
            {
                enclaves.push(EnclaveConfig::default_for(&default_enclave));
                enclaves.sort_by(|left, right| left.enclave.name.cmp(&right.enclave.name));
            }
            enclaves.retain(|cfg| {
                req_auth.allows_enclave(&cfg.enclave.name)
                    && self
                        .policy_hook
                        .is_enclave_visible(req_auth.caller_source, cfg)
            });
            Ok(enclaves)
        })
    }

    fn list_hands(&self, filter: HandListFilter) -> BoxFuture<'_, SahasraResult<Vec<HandSummary>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let include_hibernated = filter.include_hibernated.unwrap_or(true);
            if filter.refresh_usage.unwrap_or(true) {
                let _ = self.refresh_entries_rss(None).await;
            }
            let entries = self.snapshot_live_entries().await;

            let mut hands = Vec::with_capacity(entries.len());
            for entry in entries {
                let summary = entry.meta.read().await.summary.clone();
                if !req_auth.allows_enclave(&summary.enclave) {
                    continue;
                }
                let state_ok = filter
                    .state
                    .is_none_or(|expected| summary.state == expected);
                let hibernated_ok = include_hibernated
                    || filter.state == Some(HandState::Hibernated)
                    || summary.state != HandState::Hibernated;
                let enclave_ok = filter
                    .enclave
                    .as_deref()
                    .is_none_or(|expected| summary.enclave == expected);
                if state_ok && hibernated_ok && enclave_ok {
                    let enclave_cfg = self.net_guard.resolve_enclave(&summary.enclave).await;
                    if self
                        .policy_hook
                        .is_enclave_visible(req_auth.caller_source, &enclave_cfg)
                    {
                        hands.push(summary);
                    }
                }
            }
            Ok(hands)
        })
    }

    fn create_hand(&self, req: CreateHandRequest) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        Box::pin(self.create_hand_inner(req))
    }

    fn get_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move { self.hand_summary(&hand_id, false).await })
    }

    fn get_hand_with_usage(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(async move { self.hand_summary(&hand_id, true).await })
    }

    fn delete_hand(&self, hand_id: &HandId) -> BoxFuture<'_, SahasraResult<HandSummary>> {
        let hand_id = hand_id.clone();
        Box::pin(self.delete_hand_inner(hand_id))
    }

    fn navigate(
        &self,
        hand_id: &HandId,
        req: NavigateRequest,
    ) -> BoxFuture<'_, SahasraResult<NavigateResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.navigate_inner(hand_id, req))
    }

    fn hand_tabs(
        &self,
        hand_id: &HandId,
        request: Option<sahasra_core::tabs::TabRequest>,
    ) -> BoxFuture<'_, SahasraResult<sahasra_core::tabs::HandTabs>> {
        Box::pin(self.hand_tabs_inner(hand_id.clone(), request))
    }

    fn snapshot(
        &self,
        hand_id: &HandId,
        req: SnapshotRequest,
    ) -> BoxFuture<'_, SahasraResult<SnapshotResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.snapshot_inner(hand_id, req))
    }

    fn console_logs(
        &self,
        hand_id: &HandId,
        query: ConsoleQuery,
    ) -> BoxFuture<'_, SahasraResult<ConsoleLogResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.console_logs_inner(hand_id, query))
    }

    fn network_logs(
        &self,
        hand_id: &HandId,
        query: NetworkQuery,
    ) -> BoxFuture<'_, SahasraResult<NetworkLogResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.network_logs_inner(hand_id, query))
    }

    fn browser_dialog(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<BrowserDialogStatus>> {
        Box::pin(self.browser_dialog_inner(hand_id.clone()))
    }

    fn resolve_browser_dialog(
        &self,
        hand_id: &HandId,
        req: ResolveBrowserDialog,
    ) -> BoxFuture<'_, SahasraResult<BrowserDialogResolution>> {
        Box::pin(self.resolve_browser_dialog_inner(hand_id.clone(), req))
    }

    fn network_detail(
        &self,
        hand_id: &HandId,
        query: NetworkDetailQuery,
    ) -> BoxFuture<'_, SahasraResult<NetworkDetailResponse>> {
        Box::pin(self.network_detail_inner(hand_id.clone(), query))
    }

    fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: ScreenshotRequest,
    ) -> BoxFuture<'_, SahasraResult<ScreenshotResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.capture_screenshot_inner(hand_id, req))
    }

    fn browser_downloads(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownloadList>> {
        Box::pin(self.downloads_list_inner(hand_id.clone()))
    }

    fn browser_download_status(
        &self,
        hand_id: &HandId,
        id: String,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownload>> {
        Box::pin(self.download_status_inner(hand_id.clone(), id))
    }

    fn browser_download_content(
        &self,
        hand_id: &HandId,
        id: String,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownloadContent>> {
        Box::pin(self.download_content_inner(hand_id.clone(), id))
    }

    fn control_browser_download(
        &self,
        hand_id: &HandId,
        command: BrowserDownloadCommand,
    ) -> BoxFuture<'_, SahasraResult<BrowserDownload>> {
        Box::pin(self.download_control_inner(hand_id.clone(), command))
    }

    fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: PdfExportRequest,
    ) -> BoxFuture<'_, SahasraResult<PdfExportResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.capture_pdf_inner(hand_id, req))
    }

    fn act(&self, hand_id: &HandId, req: ActRequest) -> BoxFuture<'_, SahasraResult<ActResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.act_inner(hand_id, req))
    }

    fn execute(
        &self,
        hand_id: &HandId,
        req: ExecuteRequest,
    ) -> BoxFuture<'_, SahasraResult<ExecuteResponse>> {
        Box::pin(self.execute_inner(hand_id.clone(), req))
    }

    fn operation_progress(
        &self,
        hand_id: &HandId,
        id: String,
    ) -> BoxFuture<'_, SahasraResult<ExecutionProgress>> {
        Box::pin(self.operation_progress_inner(hand_id.clone(), id))
    }

    fn takeover(
        &self,
        hand_id: &HandId,
        req: TakeoverRequest,
    ) -> BoxFuture<'_, SahasraResult<TakeoverResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.takeover_inner(hand_id, req))
    }

    fn resume(
        &self,
        hand_id: &HandId,
        req: ResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<ResumeResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.resume_inner(hand_id, req))
    }

    fn hibernate_hand(
        &self,
        hand_id: &HandId,
        req: HibernateRequest,
    ) -> BoxFuture<'_, SahasraResult<HibernateResponse>> {
        let hand_id = hand_id.clone();
        Box::pin(self.hibernate_hand_inner(hand_id, req, None))
    }

    fn migrate_hand(
        &self,
        hand_id: &HandId,
        req: MigrateRequest,
    ) -> BoxFuture<'_, SahasraResult<MigrationReport>> {
        let hand_id = hand_id.clone();
        Box::pin(self.migrate_hand_inner(hand_id, req))
    }

    fn start_swarm_run(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        Box::pin(async move {
            self.start_swarm_run_inner(req)
                .await
                .map(|resp| resp.status)
        })
    }

    fn start_swarm_run_with_enclaves(
        &self,
        req: SwarmRunRequest,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>> {
        Box::pin(self.start_swarm_run_inner(req))
    }

    fn list_swarm_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatus>>> {
        Box::pin(async move {
            self.list_swarm_runs_with_enclaves()
                .await
                .map(|runs| runs.into_iter().map(|resp| resp.status).collect())
        })
    }

    fn list_swarm_runs_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<SwarmRunStatusResponse>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let runs: Vec<SwarmRunStatusResponse> = {
                let store = self.store.read().await;
                store
                    .swarms
                    .values()
                    .map(|status| SwarmRunStatusResponse {
                        enclaves: store
                            .swarm_enclaves
                            .get(&status.swarm_id)
                            .cloned()
                            .unwrap_or_default(),
                        status: status.clone(),
                    })
                    .collect()
            };
            let all = if runs.is_empty() {
                if let Some(vault) = &self.vault {
                    vault
                        .list_swarm_statuses(1_000)
                        .await?
                        .into_iter()
                        .map(|status| SwarmRunStatusResponse {
                            status,
                            enclaves: Vec::new(),
                        })
                        .collect()
                } else {
                    runs
                }
            } else {
                runs
            };
            Ok(all
                .into_iter()
                .filter(|run| req_auth.allows_all_enclaves(&run.enclaves))
                .collect())
        })
    }

    fn get_swarm_run(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<SwarmRunStatus>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            self.get_swarm_run_with_enclaves(&swarm_id)
                .await
                .map(|resp| resp.status)
        })
    }

    fn get_swarm_run_with_enclaves(
        &self,
        swarm_id: &str,
    ) -> BoxFuture<'_, SahasraResult<SwarmRunStatusResponse>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let found = {
                let store = self.store.read().await;
                store
                    .swarms
                    .get(&swarm_id)
                    .map(|status| SwarmRunStatusResponse {
                        enclaves: store
                            .swarm_enclaves
                            .get(&swarm_id)
                            .cloned()
                            .unwrap_or_default(),
                        status: status.clone(),
                    })
            };
            let resp = if let Some(resp) = found {
                resp
            } else if let Some(vault) = &self.vault
                && let Some(status) = vault.get_swarm_status(&swarm_id).await?
            {
                SwarmRunStatusResponse {
                    status,
                    enclaves: Vec::new(),
                }
            } else {
                return Err(SahasraError::HandNotFound(format!(
                    "swarm run `{swarm_id}`"
                )));
            };
            if !req_auth.allows_all_enclaves(&resp.enclaves) {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to access swarm run `{swarm_id}`",
                    req_auth.auth.principal
                )));
            }
            Ok(resp)
        })
    }

    fn swarm_run_enclaves(&self, swarm_id: &str) -> BoxFuture<'_, SahasraResult<Vec<String>>> {
        let swarm_id = swarm_id.to_owned();
        Box::pin(async move {
            {
                let store = self.store.read().await;
                if let Some(enclaves) = store.swarm_enclaves.get(&swarm_id) {
                    return Ok(enclaves.clone());
                }
                if store.swarms.contains_key(&swarm_id) {
                    return Ok(Vec::new());
                }
            }
            if let Some(vault) = &self.vault
                && vault.get_swarm_status(&swarm_id).await?.is_some()
            {
                return Ok(Vec::new());
            }
            Err(SahasraError::HandNotFound(format!(
                "swarm run `{swarm_id}`"
            )))
        })
    }

    fn start_dag_run(&self, req: DagRunRequest) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        Box::pin(self.start_dag_run_inner(req))
    }

    fn list_dag_runs(&self) -> BoxFuture<'_, SahasraResult<Vec<DagRunSummary>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_dag_runs()
                .await
                .into_iter()
                .filter(|run| req_auth.allows_all_enclaves(&run.enclaves))
                .collect())
        })
    }

    fn get_dag_run(&self, run_id: &str) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let summary = self.phase456.get_dag_run(&run_id).await?;
            if !req_auth.allows_all_enclaves(&summary.enclaves) {
                return Err(SahasraError::PolicyDenied(format!(
                    "principal `{}` is not permitted to access DAG run `{run_id}`",
                    req_auth.auth.principal
                )));
            }
            Ok(summary)
        })
    }

    fn approve_dag_node(
        &self,
        run_id: &str,
        req: DagApproveRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(self.approve_dag_node_inner(run_id, req))
    }

    fn resume_dag_run(
        &self,
        run_id: &str,
        req: DagResumeRequest,
    ) -> BoxFuture<'_, SahasraResult<DagRunSummary>> {
        let run_id = run_id.to_owned();
        Box::pin(self.resume_dag_run_inner(run_id, req))
    }

    fn engine_matrix(&self) -> BoxFuture<'_, SahasraResult<EngineMatrixReport>> {
        Box::pin(async move {
            let _auth = self.auth_provider.authenticate(None).await?;
            let chromium_bin = self.current_config_snapshot().chromium_bin;
            let mut report = self.phase7.engine_matrix(chromium_bin.as_deref());
            for entry in &mut report.entries {
                let Some(engine) = entry.engine.filter(|e| EXTERNAL_ECO_ENGINES.contains(e)) else {
                    continue;
                };
                if self.is_external_eco_disabled() || !self.probe_os_processes {
                    entry.available = false;
                    entry.binary_path = None;
                    entry.discovery_source = None;
                }
                if !self.is_external_eco_disabled()
                    && let Some((_, path)) = self.probe_external_eco_override(engine)
                {
                    entry.available = true;
                    entry.binary_path = Some(path);
                    entry.discovery_source = Some(DiscoverySource::ConfigOverride);
                }
            }
            let default_eco_engine = EXTERNAL_ECO_ENGINES
                .into_iter()
                .find(|engine| {
                    report
                        .entry(engine.as_str())
                        .is_some_and(|entry| entry.available)
                })
                .unwrap_or(BrowserEngine::NativeHttpEco)
                .as_str();
            default_eco_engine.clone_into(&mut report.default_eco_engine);
            Ok(report)
        })
    }

    fn enclave_isolation(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveIsolationReport>> {
        let enclave = enclave.to_owned();
        Box::pin(self.enclave_isolation_inner(enclave))
    }

    fn export_audit(
        &self,
        query: AuditExportQuery,
    ) -> BoxFuture<'_, SahasraResult<AuditExportResponse>> {
        Box::pin(self.export_audit_inner(query))
    }

    fn invoke_api_hand(
        &self,
        req: ApiHandInvokeRequest,
    ) -> BoxFuture<'_, SahasraResult<ApiResponseResult>> {
        Box::pin(self.invoke_api_hand_inner(req))
    }

    fn call_mcp_hand(
        &self,
        req: McpHandCallRequest,
    ) -> BoxFuture<'_, SahasraResult<McpToolCallResult>> {
        Box::pin(self.call_mcp_hand_inner(req))
    }

    fn execute_desktop_action(
        &self,
        req: DesktopHandActionRequest,
    ) -> BoxFuture<'_, SahasraResult<DesktopActionResult>> {
        Box::pin(self.execute_desktop_action_inner(req))
    }

    fn activate_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseStatusResponse>> {
        Box::pin(self.activate_license_inner(req))
    }

    fn verify_license(
        &self,
        req: LicenseKeyRequest,
    ) -> BoxFuture<'_, SahasraResult<LicenseVerifyResponse>> {
        Box::pin(self.verify_license_inner(req))
    }

    fn rbac_status(
        &self,
        auth_header: Option<String>,
    ) -> BoxFuture<'_, SahasraResult<RbacStatusResponse>> {
        Box::pin(self.rbac_status_inner(auth_header))
    }

    fn mint_rbac_token(
        &self,
        req: MintTokenRequest,
    ) -> BoxFuture<'_, SahasraResult<MintTokenResponse>> {
        Box::pin(self.mint_rbac_token_inner(req))
    }

    fn revoke_rbac_token(
        &self,
        token_id: &str,
    ) -> BoxFuture<'_, SahasraResult<RevokeTokenResponse>> {
        let token_id = token_id.to_owned();
        Box::pin(self.revoke_rbac_token_inner(token_id))
    }

    fn rbac_authorize_request(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclave: Option<&str>,
    ) -> SahasraResult<AuthContext> {
        self.phase7
            .rbac()
            .authorize_request(credential, permission, target_enclave)
    }

    fn rbac_authorize_request_with_context(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclaves: &[String],
        caller_source: CallerSource,
    ) -> SahasraResult<RequestAuthContext> {
        self.phase7.rbac().authorize_request_with_context(
            credential,
            permission,
            target_enclaves,
            caller_source,
        )
    }

    fn list_fleet_nodes(&self) -> BoxFuture<'_, SahasraResult<FleetSnapshot>> {
        Box::pin(self.list_fleet_nodes_inner())
    }

    fn register_fleet_node(
        &self,
        req: RegisterFleetNodeRequest,
    ) -> BoxFuture<'_, SahasraResult<CloudNodeSpec>> {
        Box::pin(self.register_fleet_node_inner(req))
    }

    fn delete_fleet_node(
        &self,
        node_id: &str,
    ) -> BoxFuture<'_, SahasraResult<DeleteFleetNodeResponse>> {
        let node_id = node_id.to_owned();
        Box::pin(self.delete_fleet_node_inner(node_id))
    }

    fn plan_fleet_placement(
        &self,
        req: FleetPlanRequest,
    ) -> BoxFuture<'_, SahasraResult<FleetPlacementDecision>> {
        Box::pin(self.plan_fleet_placement_inner(req))
    }

    fn create_multicursor_group(
        &self,
        req: CreateMultiCursorGroupRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorGroupInfo>> {
        Box::pin(self.create_multicursor_group_inner(req))
    }

    fn list_multicursor_groups(&self) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupInfo>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_multicursor_groups_with_enclaves()
                .await
                .into_iter()
                .filter(|(_, enclaves)| req_auth.allows_all_enclaves(enclaves))
                .map(|(info, _)| info)
                .collect())
        })
    }

    fn list_multicursor_groups_with_enclaves(
        &self,
    ) -> BoxFuture<'_, SahasraResult<Vec<MultiCursorGroupWithEnclaves>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            Ok(self
                .phase456
                .list_multicursor_groups_with_enclaves()
                .await
                .into_iter()
                .filter(|(_, enclaves)| req_auth.allows_all_enclaves(enclaves))
                .collect())
        })
    }

    fn multicursor_group_enclaves(
        &self,
        group_id: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<String>>> {
        let group_id = group_id.to_owned();
        Box::pin(async move { self.phase456.multicursor_group_enclaves(&group_id).await })
    }

    fn broadcast_multicursor(
        &self,
        group_id: &str,
        req: MultiCursorBroadcastRequest,
    ) -> BoxFuture<'_, SahasraResult<MultiCursorBroadcastSummary>> {
        let group_id = group_id.to_owned();
        Box::pin(self.broadcast_multicursor_inner(group_id, req))
    }

    fn start_enclave_proxy(
        &self,
        enclave: &str,
        req: StartProxyRequest,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(self.start_enclave_proxy_inner(enclave, req))
    }

    fn stop_enclave_proxy(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(self.stop_enclave_proxy_inner(enclave))
    }

    fn enclave_proxy_status(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<EnclaveProxyStatus>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            self.phase456.enclave_proxy_status(&enclave).await
        })
    }

    fn list_audit_records(
        &self,
        query: AuditQuery,
    ) -> BoxFuture<'_, SahasraResult<Vec<AuditRecord>>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            if let Some(vault) = &self.vault
                && self.vault_owns_audit_sink
            {
                let needs_post_filter = req_auth.is_enclave_scoped()
                    || query.hand_id.is_some()
                    || query.actor.is_some()
                    || query.action.is_some()
                    || query.outcome.is_some()
                    || query.since.is_some();
                let fetch_limit = if needs_post_filter {
                    usize::MAX
                } else {
                    query.limit.unwrap_or(usize::MAX)
                };
                let mut records = vault
                    .list_audit_records(query.enclave.as_deref(), fetch_limit)
                    .await?;
                records.reverse();
                return filter_audit_records(records, &query, &req_auth);
            }

            let records: Vec<AuditRecord> = {
                let store = self.store.read().await;
                store
                    .audit_chain
                    .iter()
                    .map(|entry| entry.record.clone())
                    .collect()
            };
            filter_audit_records(records, &query, &req_auth)
        })
    }

    fn request_shutdown(
        &self,
        req: ShutdownRequest,
    ) -> BoxFuture<'_, SahasraResult<ShutdownResponse>> {
        Box::pin(self.request_shutdown_inner(req))
    }

    fn start_hand_screencast(
        &self,
        hand_id: HandId,
        config: ScreencastConfig,
    ) -> BoxFuture<'_, SahasraResult<mpsc::Receiver<ScreencastWireFrame>>> {
        Box::pin(self.start_hand_screencast_inner(hand_id, config))
    }

    fn send_human_input(
        &self,
        hand_id: HandId,
        req: HumanInputRequest,
    ) -> BoxFuture<'_, SahasraResult<HumanInputResponse>> {
        Box::pin(self.send_human_input_inner(hand_id, req))
    }

    fn governor_status(&self) -> BoxFuture<'_, SahasraResult<RamGovernorStatus>> {
        Box::pin(self.governor_status_inner())
    }

    fn enforce_governor(
        &self,
        req: RamGovernorEnforceRequest,
    ) -> BoxFuture<'_, SahasraResult<RamGovernorEnforceResponse>> {
        Box::pin(self.enforce_governor_inner(req))
    }

    fn check_enclave_url_policy(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        let enclave = enclave.to_owned();
        let url = url.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self
                .check_enclave_access(
                    &req_auth,
                    &enclave,
                    Some(&PolicyAction::Navigate { url: url.clone() }),
                )
                .await?;
            self.enforce_network_url(&enclave, &url, hand_id, &req_auth.auth.principal)
                .await
        })
    }

    fn check_enclave_policy(
        &self,
        enclave: &str,
        action: PolicyAction,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self
                .check_enclave_access(&req_auth, &enclave, Some(&action))
                .await?;
            Ok(())
        })
    }

    fn inject_hand_cookies(
        &self,
        hand_id: &HandId,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let entry = self.get_hand_entry(&hand_id).await?;
            let enclave_name = entry.meta.read().await.summary.enclave.clone();
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;
            if cookies.is_empty() {
                return Ok(0);
            }
            let _op_guard = entry.op_lock.lock().await;
            entry.ensure_open()?;
            let driver = entry
                .runtime
                .read()
                .await
                .as_ref()
                .map(LiveBrowserRuntime::driver);
            let injected = match driver {
                Some(LiveHandDriver::Chromium(driver)) => {
                    restore_cookies_to_driver(driver.as_ref(), &cookies).await
                }
                Some(LiveHandDriver::ExternalEco(driver)) => {
                    restore_cookies_to_driver(driver.as_ref(), &cookies).await
                }
                Some(LiveHandDriver::NativeEco(driver)) => {
                    let batch = StorageSnapshot {
                        url: String::new(),
                        cookies: cookies.clone(),
                        local_storage: BTreeMap::new(),
                    };
                    if driver.import_storage(&batch).await.is_ok() {
                        cookies.len()
                    } else {
                        0
                    }
                }
                #[cfg(test)]
                Some(LiveHandDriver::Stub(driver)) => {
                    let batch = StorageSnapshot {
                        url: String::new(),
                        cookies: cookies.clone(),
                        local_storage: BTreeMap::new(),
                    };
                    if driver.import_storage(&batch).await.is_ok() {
                        cookies.len()
                    } else {
                        0
                    }
                }
                None => {
                    let meta = entry.meta.read().await.clone();
                    let (mut storage, sequence) = self.load_hibernated_storage(&meta).await?;
                    let mut summary = meta.summary;
                    summary.updated_at = Utc::now();
                    let count = cookies.len();
                    merge_cookies(&mut storage.cookies, cookies);
                    if let Some(vault) = &self.vault {
                        persist_hand_storage(
                            vault,
                            &summary,
                            &storage,
                            json!({
                                "event": "hibernate",
                                "cookies_saved": storage.cookies.len(),
                                "snapshot_rev": sequence.rev,
                                "next_elem_seq": sequence.next_elem_seq,
                            }),
                        )
                        .await?;
                    }
                    let mut meta = entry.meta.write().await;
                    meta.summary.updated_at = summary.updated_at;
                    meta.hibernated_checkpoint = Some((storage, sequence));
                    return Ok(count);
                }
            };
            entry.meta.write().await.summary.updated_at = Utc::now();
            Ok(injected)
        })
    }

    fn export_hand_cookies(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let entry = self.get_hand_entry(&hand_id).await?;
            let canonical_id = entry.hand_id.clone();
            let (enclave_name, fallback_url) = {
                let meta = entry.meta.read().await;
                (
                    meta.summary.enclave.clone(),
                    meta.summary
                        .url
                        .clone()
                        .unwrap_or_else(|| "about:blank".to_owned()),
                )
            };
            let _ = self
                .check_enclave_access(&req_auth, &enclave_name, None)
                .await?;
            let _op_guard = entry.op_lock.lock().await;
            entry.ensure_open()?;
            let runtime = entry.runtime.read().await;
            if let Some(rt) = runtime.as_ref() {
                let driver = rt.driver();
                let storage =
                    export_storage_best_effort(&canonical_id, Some(&driver), &fallback_url).await;
                if !storage.cookies.is_empty() {
                    return Ok(storage.cookies);
                }
            }
            drop(runtime);
            let meta = entry.meta.read().await.clone();
            if meta.summary.state == HandState::Hibernated {
                let (storage, _) = self.load_hibernated_storage(&meta).await?;
                return Ok(storage.cookies);
            }
            Ok(Vec::new())
        })
    }

    fn export_enclave_cookies(
        &self,
        enclave: &str,
    ) -> BoxFuture<'_, SahasraResult<Vec<CookieRecord>>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let mut merged: Vec<CookieRecord> = if let Some(vault) = &self.vault {
                load_vault_enclave_cookies(vault, &enclave).await
            } else {
                Vec::new()
            };
            let hand_ids: Vec<HandId> = {
                let store = self.store.read().await;
                if let Some(saved) = store.enclave_cookies.get(&enclave) {
                    merge_cookies(&mut merged, saved.clone());
                }
                let mut ids = Vec::new();
                for (id, entry) in &store.hands {
                    let meta = entry.meta.read().await;
                    if meta.summary.enclave == enclave && !meta.summary.state.is_terminal() {
                        ids.push(id.clone());
                    }
                }
                ids
            };
            for hand_id in hand_ids {
                if let Ok(cookies) = self.export_hand_cookies(&hand_id).await {
                    merge_cookies(&mut merged, cookies);
                }
            }
            Ok(merged)
        })
    }

    fn save_enclave_cookies(
        &self,
        enclave: &str,
        cookies: Vec<CookieRecord>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        let enclave = enclave.to_owned();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let target_enclave = if enclave.trim().is_empty() {
                self.current_config_snapshot().default_enclave
            } else {
                enclave
            };
            let _ = self
                .check_enclave_access(&req_auth, &target_enclave, None)
                .await?;
            let saved_count = cookies.len();
            let merged_snapshot = {
                let mut store = self.store.write().await;
                let entry = store
                    .enclave_cookies
                    .entry(target_enclave.clone())
                    .or_default();
                merge_cookies(entry, cookies);
                entry.clone()
            };
            if let Some(vault) = &self.vault {
                save_vault_enclave_cookies(vault, &target_enclave, &merged_snapshot).await?;
            }
            Ok(saved_count)
        })
    }

    fn start_hand_recording(
        &self,
        hand_id: &HandId,
        req: StartScriptRecordingRequest,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            let entry = self.get_hand_entry(&hand_id).await?;
            let canonical_id = entry.hand_id.clone();
            let enclave = entry.meta.read().await.summary.enclave.clone();
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let driver = match entry.current_driver().await? {
                LiveHandDriver::Chromium(driver) => driver,
                LiveHandDriver::NativeEco(_) | LiveHandDriver::ExternalEco(_) => {
                    return Err(SahasraError::ProtocolError(format!(
                        "hand `{canonical_id}` is running in Eco mode; script recording requires a live Full Chromium Hand with CDP Network support"
                    )));
                }
                #[cfg(test)]
                LiveHandDriver::Stub(_) => {
                    return Err(SahasraError::ProtocolError(format!(
                        "hand `{canonical_id}` uses a test stub driver without CDP Network support"
                    )));
                }
            };

            let session =
                LiveCdpRecorderSession::start(canonical_id.clone(), enclave.clone(), driver, req)
                    .await?;
            let status = session.status().await;

            if let Some(prev) = self
                .recordings
                .lock()
                .await
                .insert(canonical_id.clone(), session)
            {
                prev.abort();
            }

            self.record_audit(AuditRecord::new(
                &enclave,
                Some(canonical_id),
                &auth.principal,
                "hand.record.start",
                "ok",
                json!({
                    "ignore_static_assets": status.ignore_static_assets,
                    "max_entries": status.max_entries,
                    "include_hosts": status.include_hosts,
                }),
            ))
            .await?;

            Ok(status)
        })
    }

    fn hand_recording_status(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<ScriptRecordingStatus>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let entry = self.get_hand_entry(&hand_id).await?;
            let canonical_id = entry.hand_id.clone();
            let enclave = entry.meta.read().await.summary.enclave.clone();
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let recordings = self.recordings.lock().await;
            if let Some(session) = recordings.get(&canonical_id) {
                Ok(session.status().await)
            } else {
                Ok(ScriptRecordingStatus::idle(canonical_id))
            }
        })
    }

    fn stop_hand_recording(
        &self,
        hand_id: &HandId,
    ) -> BoxFuture<'_, SahasraResult<StoppedRecordingCapture>> {
        let hand_id = hand_id.clone();
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let entry = self.get_hand_entry(&hand_id).await?;
            let canonical_id = entry.hand_id.clone();
            let enclave = entry.meta.read().await.summary.enclave.clone();
            let _ = self.check_enclave_access(&req_auth, &enclave, None).await?;
            let Some(session) = self.recordings.lock().await.remove(&canonical_id) else {
                return Err(SahasraError::InvalidConfig(format!(
                    "hand `{canonical_id}` is not currently recording"
                )));
            };
            Ok(session.stop().await)
        })
    }

    fn reload_config(
        &self,
        config: GlobalConfig,
        enclaves: Vec<EnclaveConfig>,
    ) -> BoxFuture<'_, SahasraResult<usize>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            config.validate()?;
            for enclave in &enclaves {
                enclave.validate()?;
            }
            let loaded_count = enclaves.len();
            *self.config.write().unwrap_or_else(PoisonError::into_inner) = config.clone();
            self.phase7
                .set_allow_live_desktop_mutations(config.allow_live_desktop_mutations);
            self.phase7.set_require_rbac(config.require_rbac);
            for enclave in enclaves {
                self.register_enclave(enclave).await?;
            }
            self.record_audit(AuditRecord::new(
                &config.default_enclave,
                None,
                &auth.principal,
                "system.config.reload",
                "ok",
                json!({
                    "max_ram_mb": config.max_ram_mb,
                    "max_concurrent_hands": config.max_concurrent_hands,
                    "default_enclave": config.default_enclave,
                    "overflow_mode": config.overflow_mode,
                    "allow_live_desktop_mutations": config.allow_live_desktop_mutations,
                    "require_rbac": config.require_rbac,
                    "enclaves_loaded": loaded_count,
                }),
            ))
            .await?;
            Ok(loaded_count)
        })
    }

    fn current_config(&self) -> GlobalConfig {
        self.current_config_snapshot()
    }

    fn record_system_audit(
        &self,
        action: String,
        enclave: String,
        metadata: serde_json::Value,
    ) -> BoxFuture<'_, SahasraResult<()>> {
        Box::pin(async move {
            let req_auth = self.resolve_request_auth().await?;
            let auth = &req_auth.auth;
            let target_enclave = if enclave.trim().is_empty() {
                self.current_config_snapshot().default_enclave
            } else {
                enclave
            };
            self.record_audit(AuditRecord::new(
                &target_enclave,
                None,
                &auth.principal,
                &action,
                "ok",
                metadata,
            ))
            .await
        })
    }

    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }
}

impl MultiCursorActionExecutor for LiveChromiumBackend {
    fn execute_follower_action<'a>(
        &'a self,
        hand_id: &'a HandId,
        action: &'a SemanticAction,
        jitter_ms: u64,
    ) -> BoxFuture<'a, SahasraResult<MultiCursorFollowerOutcome>> {
        let hand_id = hand_id.clone();
        let action = action.clone();
        Box::pin(self.execute_follower_action_inner(hand_id, action, jitter_ms))
    }
}

fn now_timestamp_ms() -> u64 {
    u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0)
}

// Stream dimensions map input into the page's viewport. The configured
// maximum controls the encoded preview and may be much smaller than the page.
fn screencast_clip(metrics: &Value, cfg: &ScreencastConfig) -> Option<(u32, u32, Value)> {
    let viewport = metrics
        .get("cssVisualViewport")
        .or_else(|| metrics.get("visualViewport"))?;
    let width = u32::try_from(viewport.get("clientWidth")?.as_u64()?).ok()?;
    let height = u32::try_from(viewport.get("clientHeight")?.as_u64()?).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let scale = (f64::from(cfg.max_width) / f64::from(width))
        .min(f64::from(cfg.max_height) / f64::from(height))
        .min(1.0);
    let clip = json!({
        "x": viewport.get("pageX")?.as_f64()?,
        "y": viewport.get("pageY")?.as_f64()?,
        "width": width,
        "height": height,
        "scale": scale,
    });
    Some((width, height, clip))
}

async fn capture_idle_viewport(
    hand_id: &HandId,
    driver: &ChromiumCdpDriver,
    cfg: &ScreencastConfig,
) -> Option<(u32, u32, String)> {
    let geometry = driver
        .client()
        .call("Page.getLayoutMetrics", json!({}))
        .await
        .ok()
        .and_then(|value| screencast_clip(&value, cfg));
    let Some((width, height, clip)) = geometry else {
        // Older endpoints can omit metrics. Use the original unscaled image
        // dimensions instead of inventing coordinates from the request.
        let shot = driver
            .capture_screenshot(
                hand_id,
                &ScreenshotRequest {
                    format: cfg.format.clone(),
                    quality: Some(cfg.quality),
                    ..ScreenshotRequest::default()
                },
            )
            .await
            .ok()?;
        return (shot.width > 0 && shot.height > 0 && !shot.data_b64.is_empty()).then_some((
            shot.width,
            shot.height,
            shot.data_b64,
        ));
    };
    let mut params = json!({
        "format": cfg.format,
        "clip": clip,
        "captureBeyondViewport": false,
        "optimizeForSpeed": true,
    });
    if cfg.format != "png" {
        params["quality"] = json!(cfg.quality);
    }
    let mut result = driver
        .client()
        .call("Page.captureScreenshot", params)
        .await
        .ok()?;
    let Value::String(data) = result.get_mut("data")?.take() else {
        return None;
    };
    (!data.is_empty()).then_some((width, height, data))
}

async fn capture_screencast_fallback_frame(
    hand_id: &HandId,
    driver: &ChromiumCdpDriver,
    tx: &mpsc::Sender<ScreencastWireFrame>,
    sanitized: &ScreencastConfig,
    fps_target: u8,
    seq: &mut u64,
) -> Option<ScreencastWireFrame> {
    let (width, height, data_base64) = tokio::select! {
        biased;
        () = tx.closed() => return None,
        res = tokio::time::timeout(
            Duration::from_secs(3),
            capture_idle_viewport(hand_id, driver, sanitized),
        ) => res.ok()??,
    };
    *seq = seq.saturating_add(1);
    Some(ScreencastWireFrame {
        hand_id: hand_id.to_string(),
        seq: *seq,
        format: sanitized.format.clone(),
        data_base64,
        width,
        height,
        timestamp_ms: now_timestamp_ms(),
        fps_target,
    })
}

const IDLE_SCREENSHOT_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

struct ScreencastCadenceState {
    seq: u64,
    last_cdp_frame_at: Option<Instant>,
    last_real_capture_at: Option<Instant>,
    last_real_frame: Option<ScreencastWireFrame>,
}

async fn emit_idle_or_fallback_frame(
    hand_id: &HandId,
    driver: &ChromiumCdpDriver,
    tx: &mpsc::Sender<ScreencastWireFrame>,
    sanitized: &ScreencastConfig,
    fps_target: u8,
    frame_interval: Duration,
    state: &mut ScreencastCadenceState,
) -> bool {
    if state
        .last_cdp_frame_at
        .is_some_and(|t| t.elapsed() < frame_interval)
    {
        return true;
    }

    let needs_fresh_screenshot = state.last_real_frame.is_none()
        || state
            .last_real_capture_at
            .is_none_or(|t| t.elapsed() >= IDLE_SCREENSHOT_REFRESH_INTERVAL);

    if needs_fresh_screenshot {
        if let Some(wire) = capture_screencast_fallback_frame(
            hand_id,
            driver,
            tx,
            sanitized,
            fps_target,
            &mut state.seq,
        )
        .await
        {
            state.last_real_capture_at = Some(Instant::now());
            state.last_real_frame = Some(wire.clone());
            return tx.send(wire).await.is_ok();
        }
        return !(tx.is_closed() || driver.client().is_closed());
    }

    if let Some(cached) = state.last_real_frame.as_ref() {
        // Reuse the latest real Chromium framebuffer between idle refresh probes so static pages
        // maintain steady Focus Takeover cadence without flooding CDP with redundant screenshots.
        state.seq = state.seq.saturating_add(1);
        let mut paced = cached.clone();
        paced.seq = state.seq;
        paced.timestamp_ms = now_timestamp_ms();
        return tx.send(paced).await.is_ok();
    }

    true
}

async fn run_live_screencast_forwarder(
    hand_id: HandId,
    driver: Arc<ChromiumCdpDriver>,
    mut cdp_rx: broadcast::Receiver<ScreencastFrameData>,
    tx: mpsc::Sender<ScreencastWireFrame>,
    sanitized: ScreencastConfig,
    fps_target: u8,
) {
    let frame_interval = Duration::from_millis((1_000 / u64::from(fps_target.max(1))).max(16));
    let mut next_fallback_at = Instant::now();
    let mut state = ScreencastCadenceState {
        seq: 0,
        last_cdp_frame_at: None,
        last_real_capture_at: None,
        last_real_frame: None,
    };
    let mut cdp_open = true;

    loop {
        tokio::select! {
            biased;
            () = tx.closed() => break,
            recv = cdp_rx.recv(), if cdp_open => {
                match recv {
                    Ok(frame) => {
                        if frame.data_b64.is_empty() {
                            continue;
                        }
                        state.seq = state.seq.saturating_add(1);
                        let now = Instant::now();
                        state.last_cdp_frame_at = Some(now);
                        state.last_real_capture_at = Some(now);
                        next_fallback_at = now + frame_interval;
                        let wire = ScreencastWireFrame {
                            hand_id: hand_id.to_string(),
                            seq: state.seq,
                            format: frame.format,
                            data_base64: frame.data_b64,
                            width: frame.width.max(1),
                            height: frame.height.max(1),
                            timestamp_ms: frame
                                .timestamp_ms
                                .filter(|&ms| ms > 0)
                                .unwrap_or_else(now_timestamp_ms),
                            fps_target,
                        };
                        state.last_real_frame = Some(wire.clone());
                        if tx.send(wire).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        cdp_open = false;
                        if driver.client().is_closed() {
                            break;
                        }
                    }
                }
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(next_fallback_at)) => {
                if driver.client().is_closed() {
                    break;
                }
                let tick_now = Instant::now();
                if !emit_idle_or_fallback_frame(
                    &hand_id,
                    &driver,
                    &tx,
                    &sanitized,
                    fps_target,
                    frame_interval,
                    &mut state,
                )
                .await
                {
                    break;
                }
                let now = Instant::now();
                let scheduled_next = next_fallback_at
                    .checked_add(frame_interval)
                    .unwrap_or(now);
                next_fallback_at = if now.saturating_duration_since(tick_now) > frame_interval {
                    now + frame_interval
                } else {
                    scheduled_next.max(now)
                };
            }
        }
    }

    let _ = tokio::time::timeout(Duration::from_secs(2), driver.release_screencast(cdp_rx)).await;
}

mod network_detail;

// -----------------------------------------------------------------------------
// Launch, CDP /json/list HTTP/1.1 polling, Load Readiness, Cleanup & RSS Helpers
// -----------------------------------------------------------------------------

async fn connect_cdp_driver(
    debug_port: u16,
    process: &Arc<dyn ManagedBrowserProcess>,
    engine_mode: EngineMode,
) -> SahasraResult<Arc<ChromiumCdpDriver>> {
    let ws_url = poll_page_ws_url(debug_port, process.as_ref(), CDP_DISCOVERY_TIMEOUT).await?;
    let driver = Arc::new(ChromiumCdpDriver::connect(&ws_url).await?);
    if engine_mode == EngineMode::Eco {
        apply_eco_network_blocking(&driver).await;
    }
    Ok(driver)
}

async fn apply_eco_network_blocking(driver: &ChromiumCdpDriver) {
    if let Err(err) = driver.client().call("Network.enable", json!({})).await {
        tracing::debug!("Eco Network.enable unavailable before setBlockedURLs: {err}");
    }
    let patterns: Vec<&str> = DEFAULT_LITE_BLOCKED_URL_PATTERNS.to_vec();
    if let Err(err) = driver
        .client()
        .call("Network.setBlockedURLs", json!({ "urls": patterns }))
        .await
    {
        tracing::debug!("optional Eco Network.setBlockedURLs unavailable: {err}");
    }
}

fn is_native_eco_compatible_url(url: Option<&str>) -> bool {
    let Some(raw) = url.map(str::trim).filter(|u| !u.is_empty()) else {
        return true;
    };
    raw.eq_ignore_ascii_case("about:blank")
        || ["data:", "http://", "https://"].iter().any(|prefix| {
            raw.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
}

fn native_eco_target(
    enclave: &EnclaveConfig,
    url: Option<&str>,
) -> SahasraResult<LiveBrowserTarget> {
    if enclave.network.routing_mode == RoutingMode::Proxy {
        return Err(SahasraError::InvalidConfig(format!(
            "native_http_eco does not support the managed upstream proxy for enclave `{}`",
            enclave.enclave.name
        )));
    }
    if !is_native_eco_compatible_url(url) {
        return Err(SahasraError::InvalidConfig(
            "native_http_eco requires an HTTP(S), data, or about:blank URL".to_owned(),
        ));
    }
    Ok(LiveBrowserTarget::NativeEco)
}

async fn restore_storage_to_native_eco(
    driver: &NativeHttpEcoDriver,
    storage: &StorageSnapshot,
) -> SahasraResult<RestoredStorageCounts> {
    driver.import_storage(storage).await?;

    let target_url = storage.url.trim();
    let has_target_url = !target_url.is_empty() && !target_url.eq_ignore_ascii_case("about:blank");
    let url_preserved = if has_target_url {
        driver
            .current_url()
            .await
            .ok()
            .is_some_and(|actual| urls_roughly_match(&actual, target_url))
    } else {
        true
    };

    Ok(RestoredStorageCounts {
        url_preserved,
        cookies_restored: storage.cookies.len(),
        local_storage_restored: storage.local_storage.len(),
    })
}

async fn export_storage_best_effort(
    hand_id: &HandId,
    driver: Option<&LiveHandDriver>,
    fallback_url: &str,
) -> StorageSnapshot {
    let mut storage = if let Some(driver) = driver {
        match driver.export_storage().await {
            Ok(snap) => snap,
            Err(err) => {
                tracing::debug!(
                    hand_id = %hand_id,
                    error = %err,
                    "export_storage fallback to URL-only snapshot"
                );
                StorageSnapshot {
                    url: fallback_url.to_owned(),
                    cookies: Vec::new(),
                    local_storage: BTreeMap::new(),
                }
            }
        }
    } else {
        StorageSnapshot {
            url: fallback_url.to_owned(),
            cookies: Vec::new(),
            local_storage: BTreeMap::new(),
        }
    };
    if storage.url.trim().is_empty() {
        fallback_url.clone_into(&mut storage.url);
    }
    storage
}

async fn capture_session_storage(driver: &LiveHandDriver) -> SahasraResult<StorageSnapshot> {
    let LiveHandDriver::Chromium(cdp) = driver else {
        return driver.export_storage().await;
    };
    let cdp = cdp.client();
    // The page target's cookie jar includes cookies scoped to paths other than
    // the current URL and is isolated to this Hand's browser context.
    let cookies = cdp.call("Network.getAllCookies", json!({})).await?;
    let cookies = decode_session_cookies(cookies)?;
    // Storage's named properties can hide keys such as __proto__. Read the
    // Storage API directly, with the document URL from the same evaluation.
    let result = cdp
        .call(
            "Runtime.evaluate",
            json!({
                "expression": r"(() => {
                    const entries = [];
                    if (location.origin !== 'null' || location.protocol === 'file:') {
                        const storage = window.localStorage;
                        for (let i = 0; i < storage.length; i++) {
                            const key = storage.key(i);
                            entries.push([key, storage.getItem(key)]);
                        }
                    }
                    return [location.href, entries];
                })()",
                "returnByValue": true,
            }),
        )
        .await?;
    let (url, entries): (String, Vec<(String, String)>) =
        serde_json::from_value(result["result"]["value"].clone()).map_err(|_| {
            SahasraError::ProtocolError("failed to capture browser localStorage".to_owned())
        })?;
    Ok(StorageSnapshot {
        url,
        cookies,
        local_storage: entries.into_iter().collect(),
    })
}

fn decode_session_cookies(mut response: Value) -> SahasraResult<Vec<CookieRecord>> {
    #[derive(serde::Deserialize)]
    struct ChromiumCookie {
        #[serde(flatten)]
        record: CookieRecord,
        #[serde(rename = "httpOnly", default)]
        http_only: bool,
        #[serde(rename = "sameSite")]
        same_site: Option<String>,
        #[serde(rename = "partitionKey")]
        partition_key: Option<Value>,
        #[serde(rename = "partitionKeyOpaque", default)]
        partition_key_opaque: bool,
    }
    let cookies: Vec<ChromiumCookie> = serde_json::from_value(response["cookies"].take())
        .map_err(|_| SahasraError::ProtocolError("failed to capture browser cookies".to_owned()))?;
    cookies
        .into_iter()
        .map(|entry| {
            if entry.partition_key.is_some() || entry.partition_key_opaque {
                return Err(SahasraError::ProtocolError(
                    "session checkpoints do not support partitioned browser cookies".to_owned(),
                ));
            }
            let mut cookie = entry.record;
            cookie.http_only = entry.http_only;
            cookie.same_site = entry.same_site;
            cookie.expires = cookie.expires.filter(|expiry| *expiry > 0.0);
            Ok(cookie)
        })
        .collect()
}

async fn restore_cookies_to_driver(driver: &dyn BrowserDriver, cookies: &[CookieRecord]) -> usize {
    if cookies.is_empty() {
        return 0;
    }
    let batch = StorageSnapshot {
        url: String::new(),
        cookies: cookies.to_vec(),
        local_storage: BTreeMap::new(),
    };
    if driver.import_storage(&batch).await.is_ok() {
        return cookies.len();
    }

    let mut restored = 0usize;
    for cookie in cookies {
        let single = StorageSnapshot {
            url: String::new(),
            cookies: vec![cookie.clone()],
            local_storage: BTreeMap::new(),
        };
        if driver.import_storage(&single).await.is_ok() {
            restored += 1;
        }
    }
    restored
}

async fn restore_local_storage_to_driver(
    driver: &dyn BrowserDriver,
    local_storage: &BTreeMap<String, String>,
    has_target_url: bool,
) -> usize {
    if local_storage.is_empty() || !has_target_url {
        return 0;
    }
    let ls_snapshot = StorageSnapshot {
        url: String::new(),
        cookies: Vec::new(),
        local_storage: local_storage.clone(),
    };
    match driver.import_storage(&ls_snapshot).await {
        Ok(()) => local_storage.len(),
        Err(err) => {
            tracing::debug!(error = %err, "failed to restore localStorage entries via CDP");
            0
        }
    }
}

async fn restore_storage_to_driver(
    driver: &ChromiumCdpDriver,
    storage: &StorageSnapshot,
) -> SahasraResult<RestoredStorageCounts> {
    let cookies_restored = restore_cookies_to_driver(driver, &storage.cookies).await;

    let target_url = storage.url.trim();
    let has_target_url = !target_url.is_empty() && !target_url.eq_ignore_ascii_case("about:blank");
    let preload = if !storage.local_storage.is_empty()
        && NetPolicyGuard::parse_url_host_port(target_url).is_some()
    {
        Some(register_local_storage_preload(driver.client(), storage).await?)
    } else {
        None
    };
    let navigation = async {
        if !has_target_url {
            return Ok(true);
        }
        let mut events = driver.client().subscribe_events();
        driver.navigate(target_url).await?;
        let ready =
            wait_for_page_ready(driver, &mut events, Some("about:blank"), Some(target_url)).await?;
        Ok::<_, SahasraError>(urls_roughly_match(&ready.url, target_url))
    }
    .await;
    let removal = if let Some(ref identifier) = preload {
        driver
            .client()
            .call(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": identifier }),
            )
            .await
            .map(|_| ())
    } else {
        Ok(())
    };
    let url_preserved = navigation?;
    removal?;
    let local_storage_restored = if preload.is_some() {
        if url_preserved && local_storage_preload_applied(driver.client()).await? {
            storage.local_storage.len()
        } else {
            0
        }
    } else {
        restore_local_storage_to_driver(
            driver,
            &storage.local_storage,
            has_target_url && url_preserved,
        )
        .await
    };

    Ok(RestoredStorageCounts {
        url_preserved,
        cookies_restored,
        local_storage_restored,
    })
}

const SESSION_RESTORE_WORLD: &str = "sahasra-session-restore";

async fn register_local_storage_preload(
    client: &CdpClient,
    storage: &StorageSnapshot,
) -> SahasraResult<String> {
    let entries = serde_json::to_string(&storage.local_storage)
        .map_err(|_| SahasraError::Internal("failed to encode session localStorage".to_owned()))?;
    let target = json!(storage.url);
    let encoded = json!(entries);
    // Run in the top frame's isolated world before page scripts, and only for
    // the checkpoint origin. A redirect must not receive another site's keys.
    let source = format!(
        r"(() => {{
            if (window !== window.top || location.origin !== new URL({target}).origin) return;
            for (const [key, value] of Object.entries(JSON.parse({encoded}))) {{
                localStorage.setItem(key, value);
            }}
            globalThis.localStorageRestored = true;
        }})()"
    );
    let result = client
        .call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": source, "worldName": SESSION_RESTORE_WORLD }),
        )
        .await?;
    result["identifier"]
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            SahasraError::ProtocolError("missing localStorage preload identifier".to_owned())
        })
}

async fn local_storage_preload_applied(client: &CdpClient) -> SahasraResult<bool> {
    let frames = client.call("Page.getFrameTree", json!({})).await?;
    let frame_id = frames["frameTree"]["frame"]["id"].as_str().ok_or_else(|| {
        SahasraError::ProtocolError("missing session restore frame ID".to_owned())
    })?;
    let world = client
        .call(
            "Page.createIsolatedWorld",
            json!({ "frameId": frame_id, "worldName": SESSION_RESTORE_WORLD }),
        )
        .await?;
    let context_id = world["executionContextId"].as_u64().ok_or_else(|| {
        SahasraError::ProtocolError("missing session restore execution context".to_owned())
    })?;
    let result = client
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "globalThis.localStorageRestored === true",
                "contextId": context_id,
                "returnByValue": true,
            }),
        )
        .await?;
    Ok(result["result"]["value"].as_bool() == Some(true))
}

fn validate_session_restore(
    engine: BrowserEngine,
    runtime: &LiveBrowserRuntime,
    storage: &StorageSnapshot,
    restored: &RestoredStorageCounts,
) -> SahasraResult<()> {
    if runtime.engine() != engine {
        return Err(SahasraError::ProtocolError(format!(
            "session requires `{engine}` but started `{}`",
            runtime.engine()
        )));
    }
    if !restored.url_preserved
        || restored.cookies_restored != storage.cookies.len()
        || restored.local_storage_restored != storage.local_storage.len()
    {
        return Err(SahasraError::ProtocolError(format!(
            "incomplete session restore (URL matched: {}, cookies: {}/{}, localStorage: {}/{})",
            restored.url_preserved,
            restored.cookies_restored,
            storage.cookies.len(),
            restored.local_storage_restored,
            storage.local_storage.len(),
        )));
    }
    Ok(())
}

async fn restore_storage_to_external_eco(
    driver: &EcoCdpDriver,
    storage: &StorageSnapshot,
) -> SahasraResult<RestoredStorageCounts> {
    let cookies_restored = restore_cookies_to_driver(driver, &storage.cookies).await;

    let target_url = storage.url.trim();
    let has_target_url = !target_url.is_empty() && !target_url.eq_ignore_ascii_case("about:blank");
    let url_preserved = if has_target_url {
        driver.navigate(target_url).await?;
        driver
            .current_url()
            .await
            .ok()
            .is_some_and(|actual| urls_roughly_match(&actual, target_url))
    } else {
        true
    };

    let local_storage_restored = restore_local_storage_to_driver(
        driver,
        &storage.local_storage,
        has_target_url && url_preserved,
    )
    .await;

    Ok(RestoredStorageCounts {
        url_preserved,
        cookies_restored,
        local_storage_restored,
    })
}

fn build_native_eco_driver_for_enclave(enclave_cfg: &EnclaveConfig) -> NativeHttpEcoDriver {
    let enclave_name = enclave_cfg.enclave.name.clone();
    let evaluator = sahasra_net::NetworkPolicyEvaluator::new(enclave_cfg.network.clone());
    NativeHttpEcoDriver::new().with_url_policy(Arc::new(move |url: &str| {
        let Some((host, port)) = NetPolicyGuard::parse_url_host_port(url) else {
            return Err(format!(
                "enclave `{enclave_name}` blocked unparseable URL `{url}`"
            ));
        };
        match evaluator.evaluate(&host, port) {
            sahasra_net::NetworkDecision::Allow { .. } => Ok(()),
            sahasra_net::NetworkDecision::Block { reason, .. } => Err(format!(
                "enclave `{enclave_name}` blocked outbound request to `{host}:{port}`: {reason}"
            )),
        }
    }))
}

async fn launch_initial_native_eco(
    initial_url: Option<&str>,
    enclave_cfg: &EnclaveConfig,
) -> SahasraResult<(LiveBrowserRuntime, Option<String>, Option<String>, u64)> {
    let driver = Arc::new(build_native_eco_driver_for_enclave(enclave_cfg));
    if let Some(url) = initial_url {
        driver.navigate(url).await?;
    }
    let live_driver = LiveHandDriver::NativeEco(Arc::clone(&driver));
    let (summary_url, summary_title) =
        resolve_initial_page_metadata(&live_driver, initial_url).await;
    let rss_mb = driver
        .memory_rss_mb()
        .unwrap_or(ECO_ENGINE_ESTIMATED_RAM_MB)
        .max(1);
    Ok((
        LiveBrowserRuntime::NativeEco { driver },
        summary_url,
        summary_title,
        rss_mb,
    ))
}

fn external_eco_disabled() -> bool {
    std::env::var(SAHASRA_ECO_DISABLE_EXTERNAL_ENV)
        .ok()
        .is_some_and(|raw| {
            let trimmed = raw.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
}

fn build_external_eco_launch_args(
    hand_id: &HandId,
    engine: BrowserEngine,
    binary: PathBuf,
    profile_dir: Option<&Path>,
    debug_port: u16,
) -> Vec<String> {
    let mut spec = BrowserLaunchSpec::new(
        hand_id.clone(),
        binary,
        profile_dir.map_or_else(PathBuf::new, Path::to_path_buf),
    )
    .with_engine(engine, false);
    spec.headless = true;
    spec.remote_debugging_port = debug_port;
    spec.build_args_for_engine()
}

async fn poll_and_connect_external_eco_driver(
    engine: BrowserEngine,
    port: u16,
    child: &mut tokio::process::Child,
    timeout: Duration,
) -> SahasraResult<Arc<EcoCdpDriver>> {
    let endpoint = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + timeout;
    let mut last_error = "no response yet".to_owned();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(SahasraError::ProtocolError(format!(
                    "external Eco engine `{engine}` exited before CDP endpoint became ready ({status})"
                )));
            }
            Ok(None) => {}
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed polling external Eco engine `{engine}` child process: {err}"
                )));
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        let attempt_timeout = remaining.min(EXTERNAL_ECO_ATTEMPT_TIMEOUT);
        if !attempt_timeout.is_zero() {
            match tokio::time::timeout(
                attempt_timeout,
                EcoCdpDriver::connect_http(&endpoint, DriverCapabilities::for_engine(engine)),
            )
            .await
            {
                Ok(Ok(driver)) => return Ok(Arc::new(driver)),
                Ok(Err(err)) => {
                    last_error = err.to_string();
                }
                Err(_) => {
                    last_error = format!("timed out probing {endpoint}");
                }
            }
        }

        let remaining_after = deadline.saturating_duration_since(Instant::now());
        if remaining_after.is_zero() {
            return Err(SahasraError::ProtocolError(format!(
                "timed out after {}ms waiting for external Eco `{engine}` CDP endpoint at `{endpoint}`: {last_error}",
                timeout.as_millis()
            )));
        }
        tokio::time::sleep(remaining_after.min(EXTERNAL_ECO_POLL_INTERVAL)).await;
    }
}

async fn kill_and_reap_child(child: &mut tokio::process::Child, pid: u32) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }

    #[cfg(unix)]
    {
        terminate_pid_best_effort(pid);
        if matches!(
            tokio::time::timeout(EXTERNAL_ECO_GRACE_TERM_TIMEOUT, child.wait()).await,
            Ok(Ok(_))
        ) {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = pid;

    let _ = child.kill().await;
    if tokio::time::timeout(GRACE_SHUTDOWN_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        #[cfg(unix)]
        force_kill_pid_best_effort(pid);
        let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
    }
}

async fn remove_optional_profile_dir(profile_dir: Option<&Path>) {
    if let Some(dir) = profile_dir
        && let Err(err) = tokio::fs::remove_dir_all(dir).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %dir.display(),
            error = %err,
            "failed to remove external Eco profile directory"
        );
    }
}

async fn cleanup_external_eco_runtime(
    driver: &EcoCdpDriver,
    child: &Arc<TokioMutex<Option<tokio::process::Child>>>,
    pid: u32,
    profile_dir: Option<&Path>,
    probe_os_processes: bool,
) {
    if !driver.client().is_closed() {
        let _ = driver
            .client()
            .call_with_timeout("Browser.close", json!({}), BROWSER_CLOSE_RPC_TIMEOUT)
            .await;
    }
    if let Err(err) = driver.close().await {
        tracing::debug!(error = %err, "ignoring external Eco CDP close error during teardown");
    }

    let taken_child = child.lock().await.take();
    if let Some(mut proc_child) = taken_child {
        kill_and_reap_child(&mut proc_child, pid).await;
    }

    if let Some(dir) = profile_dir {
        if probe_os_processes {
            sweep_profile_helper_processes(dir).await;
        }
        remove_optional_profile_dir(Some(dir)).await;
    }
}

async fn persist_hand_storage(
    vault: &VaultPersistence,
    summary: &HandSummary,
    storage: &StorageSnapshot,
    metadata: Value,
) -> SahasraResult<()> {
    let cookies_json = serde_json::to_value(&storage.cookies).map_err(|err| {
        SahasraError::Internal(format!("failed to serialize checkpoint cookies: {err}"))
    })?;
    let local_storage_json = serde_json::to_value(&storage.local_storage).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to serialize checkpoint localStorage: {err}"
        ))
    })?;
    let checkpoint = SessionCheckpoint::new(
        summary.hand_id.clone(),
        &summary.enclave,
        &storage.url,
        cookies_json,
        local_storage_json,
        metadata,
    );
    vault
        .store()
        .commit_hand_session(summary, Some(&checkpoint))
        .await
}

fn checkpoint_sequence(metadata: &Value, last_rev: u64) -> SahasraResult<SnapshotSequence> {
    // Legacy checkpoints did not persist the element counter. Reserve the
    // low 32 bits for those old bindings and start a new, JS-safe range.
    const LEGACY_COUNTER_FLOOR: u64 = 1 << 32;
    let invalid =
        || SahasraError::VaultError("invalid snapshot counters in session checkpoint".into());
    let rev = match metadata.get("snapshot_rev") {
        Some(value) => value.as_u64().ok_or_else(invalid)?.max(last_rev),
        None => last_rev,
    };
    let (rev, next_elem_seq) = match metadata.get("next_elem_seq") {
        Some(value) => (rev, value.as_u64().ok_or_else(invalid)?),
        None => (rev.max(LEGACY_COUNTER_FLOOR), LEGACY_COUNTER_FLOOR),
    };
    if next_elem_seq == 0 || next_elem_seq == u64::MAX || rev == u64::MAX {
        return Err(invalid());
    }
    Ok(SnapshotSequence { rev, next_elem_seq })
}

fn decode_checkpoint_storage(checkpoint: &SessionCheckpoint) -> SahasraResult<StorageSnapshot> {
    let cookies = serde_json::from_value(checkpoint.cookies.clone()).map_err(|_| {
        SahasraError::VaultError(format!(
            "invalid cookies in checkpoint for hand `{}`",
            checkpoint.hand_id
        ))
    })?;
    let local_storage = serde_json::from_value(checkpoint.local_storage.clone()).map_err(|_| {
        SahasraError::VaultError(format!(
            "invalid localStorage in checkpoint for hand `{}`",
            checkpoint.hand_id
        ))
    })?;
    if checkpoint.url.trim().is_empty() {
        return Err(SahasraError::VaultError(format!(
            "empty URL in checkpoint for hand `{}`",
            checkpoint.hand_id,
        )));
    }
    Ok(StorageSnapshot {
        url: checkpoint.url.clone(),
        cookies,
        local_storage,
    })
}

async fn active_hands_and_ram(store: &LiveStore) -> (usize, u64) {
    let mut active_hands = 0usize;
    let mut total_ram_mb = 0_u64;
    for entry in store.hands.values() {
        let meta = entry.meta.read().await;
        if meta.summary.state.is_live() {
            active_hands += 1;
            total_ram_mb = total_ram_mb.saturating_add(meta.summary.rss_mb);
        }
    }
    (active_hands, total_ram_mb)
}

fn default_temp_enclaves_dir() -> PathBuf {
    std::env::temp_dir()
        .join("sahasra-live-enclaves")
        .join(format!("p{}", std::process::id()))
}

fn allocate_ephemeral_port() -> SahasraResult<u16> {
    let pid_offset = u64::from(std::process::id()).wrapping_mul(131);
    for _ in 0..64 {
        let step = PORT_PROBE_CURSOR.fetch_add(1, Ordering::Relaxed);
        let offset = u16::try_from(pid_offset.wrapping_add(step) % u64::from(LOCAL_CDP_PORT_SPAN))
            .unwrap_or(0);
        let candidate = LOCAL_CDP_PORT_BASE.saturating_add(offset);
        if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, candidate)) {
            drop(listener);
            return Ok(candidate);
        }
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to allocate ephemeral CDP remote-debugging port: {err}"
        ))
    })?;
    let port = listener
        .local_addr()
        .map_err(|err| {
            SahasraError::Internal(format!(
                "failed to inspect ephemeral CDP listener address: {err}"
            ))
        })?
        .port();
    drop(listener);
    Ok(port)
}

fn should_disable_linux_sandbox() -> bool {
    std::env::var_os("CI").is_some()
        || std::env::var("SAHASRA_CHROMIUM_NO_SANDBOX").ok().as_deref() == Some("1")
}

fn format_chromium_early_exit_error(
    endpoint: &str,
    exit_summary: &str,
    is_linux: bool,
    sandbox_disabled: bool,
) -> String {
    if is_linux && !sandbox_disabled {
        format!(
            "Chromium exited before CDP {endpoint} became ready: {exit_summary} \
             (hint: on Linux hosts with AppArmor or unprivileged userns restrictions such as Ubuntu 24.04, \
             retry with `SAHASRA_CHROMIUM_NO_SANDBOX=1`)"
        )
    } else {
        format!("Chromium exited before CDP {endpoint} became ready: {exit_summary}")
    }
}

fn append_linux_ci_chromium_args(
    extra_args: &mut Vec<String>,
    is_linux: bool,
    disable_sandbox: bool,
) {
    if !is_linux {
        return;
    }
    push_unique_arg(extra_args, "--disable-dev-shm-usage");
    if disable_sandbox {
        push_unique_arg(extra_args, "--no-sandbox");
        push_unique_arg(extra_args, "--disable-setuid-sandbox");
    }
}

fn push_unique_arg(args: &mut Vec<String>, flag: &str) {
    if !args.iter().any(|existing| existing == flag) {
        args.push(flag.to_owned());
    }
}

fn is_builtin_chromium_launch_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--headless=new"
            | "--disable-background-networking"
            | "--disable-backgrounding-occluded-windows"
            | "--no-first-run"
            | "--no-default-browser-check"
    )
}

#[derive(Debug, Clone, Copy)]
enum ChromiumStartup {
    Pooled,
    Dedicated,
}

fn build_chromium_launch_spec(
    hand_id: &HandId,
    binary: PathBuf,
    profile_dir: PathBuf,
    debug_port: u16,
    engine_mode: EngineMode,
    startup: ChromiumStartup,
) -> BrowserLaunchSpec {
    let mut spec = BrowserLaunchSpec::new(hand_id.clone(), binary, profile_dir);
    spec.headless = true;
    spec.remote_debugging_port = debug_port;
    // Dedicated launches attach to the first page. A pooled host attaches to
    // the browser endpoint and creates its first page in an isolated context.
    // Keep the blank URL for builds that ignore the optional switch.
    spec.initial_url = Some("about:blank".to_owned());
    if matches!(startup, ChromiumStartup::Pooled) {
        push_unique_arg(&mut spec.extra_args, "--no-startup-window");
    }
    push_unique_arg(
        &mut spec.extra_args,
        &format!("--window-size={DEFAULT_VIEWPORT_WIDTH},{DEFAULT_VIEWPORT_HEIGHT}"),
    );
    let is_eco = engine_mode == EngineMode::Eco;
    for flag in HEADLESS_HYGIENE_ARGS {
        let skip_for_eco = is_eco && LITE_CHROMIUM_PROFILE_FLAGS.contains(&flag);
        if !is_builtin_chromium_launch_flag(flag) && !skip_for_eco {
            push_unique_arg(&mut spec.extra_args, flag);
        }
    }
    append_linux_ci_chromium_args(
        &mut spec.extra_args,
        cfg!(target_os = "linux"),
        should_disable_linux_sandbox(),
    );
    match engine_mode {
        EngineMode::Full => {
            // Safe memory-trim flag in Full mode while keeping GPU & images enabled.
            push_unique_arg(&mut spec.extra_args, "--disable-extensions");
        }
        EngineMode::Eco => {
            // Enable R-11 Lite Profile flags via BrowserLaunchSpec::build_args_for_engine().
            spec.lite_profile = true;
            for flag in LITE_CHROMIUM_ARGS {
                if !is_builtin_chromium_launch_flag(flag)
                    && !LITE_CHROMIUM_PROFILE_FLAGS.contains(flag)
                {
                    push_unique_arg(&mut spec.extra_args, flag);
                }
            }
        }
    }
    spec
}

fn merge_initial_navigation_metadata(
    requested_url: &str,
    nav: NavigationResult,
    ready: PageReadyMetadata,
) -> (Option<String>, Option<String>) {
    let resolved_url = if !ready.url.is_empty() {
        ready.url
    } else if !nav.url.is_empty() {
        nav.url
    } else {
        requested_url.to_owned()
    };
    let resolved_title = ready.title.unwrap_or(nav.title);
    (Some(resolved_url), Some(resolved_title))
}

async fn resolve_initial_page_metadata(
    driver: &LiveHandDriver,
    requested_url: Option<&str>,
) -> (Option<String>, Option<String>) {
    let Some(url) = requested_url else {
        return (None, None);
    };
    let resolved_url = driver
        .current_url()
        .await
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| url.to_owned());
    let resolved_title = driver.title().await.unwrap_or_default();
    (Some(resolved_url), Some(resolved_title))
}

async fn terminate_live_hand(
    entry: Arc<LiveHandEntry>,
    cleanup_registry: Arc<StdMutex<BTreeMap<HandId, CleanupEntry>>>,
    probe_os_processes: bool,
) {
    let runtime = {
        let mut guard = entry.runtime.write().await;
        guard.take()
    };
    if let Some(rt) = runtime {
        rt.cleanup(probe_os_processes).await;
    }
    let mut reg = cleanup_registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    reg.remove(&entry.hand_id);
}

async fn close_live_hand_meta(entry: &LiveHandEntry) -> (HandState, HandSummary) {
    let mut meta = entry.meta.write().await;
    let previous_state = meta.summary.state;
    meta.summary.state = HandState::Closed;
    meta.summary.pid = None;
    meta.summary.rss_mb = 0;
    meta.summary.updated_at = Utc::now();
    meta.agent_queue_frozen = false;
    meta.takeover_token = None;
    meta.hibernated_checkpoint = None;
    (previous_state, meta.summary.clone())
}

async fn close_unused_default_targets(browser_cdp: &CdpClient, keep_target_id: &str) {
    let Ok(val) = browser_cdp
        .call_with_timeout("Target.getTargets", json!({}), BROWSER_CLOSE_RPC_TIMEOUT)
        .await
    else {
        return;
    };
    let Some(infos) = val["targetInfos"].as_array() else {
        return;
    };
    // Query isolated contexts AFTER getTargets so any concurrently allocated Hand target
    // observed in `infos` is guaranteed to have its context present in `browserContextIds`.
    let contexts_val = browser_cdp
        .call_with_timeout(
            "Target.getBrowserContexts",
            json!({}),
            BROWSER_CLOSE_RPC_TIMEOUT,
        )
        .await
        .ok();
    let default_context_id = contexts_val
        .as_ref()
        .and_then(|v| v["defaultBrowserContextId"].as_str())
        .filter(|id| !id.is_empty());
    let isolated_context_ids: HashSet<&str> = contexts_val
        .as_ref()
        .and_then(|v| v["browserContextIds"].as_array())
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let have_contexts = contexts_val.is_some();

    for info in infos {
        let is_page = info["type"].as_str() == Some("page");
        let target_id = info["targetId"].as_str().unwrap_or_default();
        let url = info["url"].as_str().unwrap_or_default();
        let ctx_id = info["browserContextId"]
            .as_str()
            .filter(|id| !id.is_empty());
        let is_default_context = match (default_context_id, ctx_id) {
            (Some(def), Some(ctx)) => ctx == def,
            (None, Some(ctx)) => have_contexts && !isolated_context_ids.contains(ctx),
            (_, None) => true,
        };
        if is_page
            && is_default_context
            && !target_id.is_empty()
            && target_id != keep_target_id
            && url == "about:blank"
        {
            let _ = browser_cdp
                .call_with_timeout(
                    "Target.closeTarget",
                    json!({ "targetId": target_id }),
                    BROWSER_CLOSE_RPC_TIMEOUT,
                )
                .await;
        }
    }
}

async fn release_pooled_browser_context(
    pool: &ChromiumHostPool,
    host: &Arc<SharedChromiumHost>,
    browser_context_id: &str,
    target_id: &str,
    probe_os_processes: bool,
) {
    let slot = pool.slot(&host.host_key);
    let mut cached = slot.lock().await;
    let active = host.active_hands.load(Ordering::SeqCst);
    if active == 0 {
        return;
    }
    let alive = host.is_alive().await;
    if alive {
        let _ = host
            .browser_cdp
            .call_with_timeout(
                "Target.closeTarget",
                json!({ "targetId": target_id }),
                BROWSER_CLOSE_RPC_TIMEOUT,
            )
            .await;
        let _ = host
            .browser_cdp
            .call_with_timeout(
                "Target.disposeBrowserContext",
                json!({ "browserContextId": browser_context_id }),
                BROWSER_CLOSE_RPC_TIMEOUT,
            )
            .await;
    }

    let dead_after_close = !alive || !host.is_alive().await;

    // Context admission and the last decrement hold the same per-key lock.
    // A previously evicted host still belongs to its remaining Hands.
    let remaining = active - 1;
    host.active_hands.store(remaining, Ordering::SeqCst);
    if remaining == 0 || dead_after_close {
        chromium_pool::evict_if_current(&mut cached, host);
    }
    if remaining == 0 {
        host.shutdown_host(probe_os_processes).await;
    }
}

async fn poll_browser_ws_url(
    port: u16,
    process: &dyn ManagedBrowserProcess,
    timeout: Duration,
) -> SahasraResult<String> {
    let deadline = Instant::now() + timeout;
    let mut last_error = "no response yet".to_owned();

    loop {
        if let Some(exit) = process.try_check_exit().await? {
            return Err(SahasraError::ProtocolError(
                format_chromium_early_exit_error(
                    "browser endpoint",
                    &exit.summary,
                    cfg!(target_os = "linux"),
                    should_disable_linux_sandbox(),
                ),
            ));
        }

        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let attempt_timeout = remaining.min(CDP_HTTP_ATTEMPT_TIMEOUT);

        if !attempt_timeout.is_zero() {
            match fetch_cdp_json_version(port, attempt_timeout).await {
                Ok(ws_url) => return Ok(ws_url),
                Err(err) => {
                    last_error = err.to_string();
                }
            }
        }

        let remaining_after = deadline.saturating_duration_since(Instant::now());
        if remaining_after.is_zero() {
            return Err(SahasraError::ProtocolError(format!(
                "timed out waiting for Chromium browser CDP WebSocket on 127.0.0.1:{port}/json/version: {last_error}"
            )));
        }
        tokio::time::sleep(remaining_after.min(CDP_POLL_INTERVAL)).await;
    }
}

async fn fetch_cdp_json_version(port: u16, timeout: Duration) -> SahasraResult<String> {
    let raw = tokio::time::timeout(timeout, http_get_local_raw(port, "/json/version"))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!(
                "timed out fetching http://127.0.0.1:{port}/json/version"
            ))
        })??;

    let body = parse_http_json_body(&raw)?;
    let parsed: Value = serde_json::from_slice(&body).map_err(|err| {
        SahasraError::ProtocolError(format!("invalid JSON from /json/version: {err}"))
    })?;

    parsed["webSocketDebuggerUrl"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            SahasraError::ProtocolError(
                "missing `webSocketDebuggerUrl` in Chromium /json/version payload".to_owned(),
            )
        })
}

async fn cleanup_unregistered_hand(
    driver: &ChromiumCdpDriver,
    process: &Arc<dyn ManagedBrowserProcess>,
    profile_dir: &Path,
    probe_os_processes: bool,
) {
    let _ = driver
        .client()
        .call_with_timeout("Browser.close", json!({}), BROWSER_CLOSE_RPC_TIMEOUT)
        .await;
    if let Err(err) = driver.close().await {
        tracing::debug!(error = %err, "ignoring CDP close error during hand teardown");
    }
    if let Err(err) = process.terminate(GRACE_SHUTDOWN_TIMEOUT).await {
        tracing::warn!(
            pid = process.pid(),
            error = %err,
            "failed to terminate Chromium child process cleanly"
        );
    }
    if probe_os_processes {
        sweep_profile_helper_processes(profile_dir).await;
    }
    if let Err(err) = tokio::fs::remove_dir_all(profile_dir).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %profile_dir.display(),
            error = %err,
            "failed to remove ephemeral Chromium profile directory"
        );
    }
}

/// Ensures any straggling Chromium helper/renderer processes carrying this exact unique
/// `--user-data-dir=<profile_dir>` have exited before teardown returns.
#[cfg(unix)]
async fn sweep_profile_helper_processes(profile_dir: &Path) {
    let needle = format!("--user-data-dir={}", profile_dir.display());
    let self_pid = std::process::id();
    let deadline = Instant::now() + Duration::from_millis(800);
    let mut sent_sigterm = false;

    loop {
        let stragglers = find_pids_matching_arg(&needle, self_pid).await;
        if stragglers.is_empty() {
            return;
        }
        if !sent_sigterm {
            for &straggler_pid in &stragglers {
                terminate_pid_best_effort(straggler_pid);
            }
            sent_sigterm = true;
        }
        if Instant::now() >= deadline {
            for &straggler_pid in &stragglers {
                force_kill_pid_best_effort(straggler_pid);
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(not(unix))]
async fn sweep_profile_helper_processes(_profile_dir: &Path) {}

#[cfg(unix)]
async fn find_pids_matching_arg(needle: &str, exclude_pid: u32) -> Vec<u32> {
    let Ok(output) = tokio::process::Command::new("ps")
        .args(["-axo", "pid=,args="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            let (pid_str, args) = trimmed.split_once(char::is_whitespace)?;
            let proc_pid = pid_str.parse::<u32>().ok()?;
            (proc_pid != exclude_pid && args.contains(needle)).then_some(proc_pid)
        })
        .collect()
}

#[cfg(unix)]
fn terminate_pid_best_effort(pid: u32) {
    let pid_arg = pid.to_string();
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
fn force_kill_pid_best_effort(pid: u32) {
    let pid_arg = pid.to_string();
    let _ = std::process::Command::new("kill")
        .args(["-KILL", &pid_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn terminate_pid_best_effort(_pid: u32) {}

/// Polls `http://127.0.0.1:<port>/json/list` at an 8ms interval strictly for a non-`devtools://`
/// `"page"` target carrying a non-empty `webSocketDebuggerUrl`.
async fn poll_page_ws_url(
    port: u16,
    process: &dyn ManagedBrowserProcess,
    timeout: Duration,
) -> SahasraResult<String> {
    let deadline = Instant::now() + timeout;
    let mut last_error = "no response yet".to_owned();

    loop {
        if let Some(exit) = process.try_check_exit().await? {
            return Err(SahasraError::ProtocolError(
                format_chromium_early_exit_error(
                    "page target",
                    &exit.summary,
                    cfg!(target_os = "linux"),
                    should_disable_linux_sandbox(),
                ),
            ));
        }

        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let attempt_timeout = remaining.min(CDP_HTTP_ATTEMPT_TIMEOUT);

        if !attempt_timeout.is_zero() {
            match fetch_cdp_json_list(port, attempt_timeout).await {
                Ok(targets) => {
                    if let Some(ws_url) = extract_live_page_ws_url(&targets) {
                        return Ok(ws_url);
                    }
                    "no non-devtools page target with webSocketDebuggerUrl yet"
                        .clone_into(&mut last_error);
                }
                Err(err) => {
                    last_error = err.to_string();
                }
            }
        }

        let remaining_after = deadline.saturating_duration_since(Instant::now());
        if remaining_after.is_zero() {
            return Err(SahasraError::ProtocolError(format!(
                "timed out after {}ms waiting for Chromium page target on http://127.0.0.1:{port}/json/list (last error: {last_error})",
                timeout.as_millis()
            )));
        }
        tokio::time::sleep(remaining_after.min(CDP_POLL_INTERVAL)).await;
    }
}

async fn fetch_cdp_json_list(port: u16, timeout: Duration) -> SahasraResult<Vec<Value>> {
    let raw = tokio::time::timeout(timeout, http_get_local_raw(port, "/json/list"))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!(
                "timed out fetching http://127.0.0.1:{port}/json/list"
            ))
        })??;

    let body = parse_http_json_body(&raw)?;
    let parsed: Value = serde_json::from_slice(&body).map_err(|err| {
        SahasraError::ProtocolError(format!("invalid JSON from /json/list: {err}"))
    })?;

    match parsed {
        Value::Array(targets) => Ok(targets),
        _ => Err(SahasraError::ProtocolError(
            "expected JSON array from /json/list".to_owned(),
        )),
    }
}

async fn http_get_local_raw(port: u16, path: &str) -> SahasraResult<Vec<u8>> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed to connect to Chromium debug port 127.0.0.1:{port}: {err}"
            ))
        })?;

    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.map_err(|err| {
        SahasraError::ProtocolError(format!("failed writing HTTP request to {path}: {err}"))
    })?;
    stream.flush().await.map_err(|err| {
        SahasraError::ProtocolError(format!("failed flushing HTTP request to {path}: {err}"))
    })?;

    let mut response = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 4096];
    loop {
        let read_bytes = stream.read(&mut chunk).await.map_err(|err| {
            SahasraError::ProtocolError(format!("failed reading HTTP response from {path}: {err}"))
        })?;
        if read_bytes == 0 {
            break;
        }
        if response.len().saturating_add(read_bytes) > MAX_CDP_HTTP_RESPONSE_BYTES {
            return Err(SahasraError::ProtocolError(format!(
                "CDP HTTP response from {path} exceeded {MAX_CDP_HTTP_RESPONSE_BYTES} bytes"
            )));
        }
        response.extend_from_slice(&chunk[..read_bytes]);
        if http_response_is_complete(&response) {
            break;
        }
    }
    Ok(response)
}

fn http_response_is_complete(raw: &[u8]) -> bool {
    let Some(header_end) = find_crlf_crlf(raw) else {
        return false;
    };
    let Ok(header_str) = std::str::from_utf8(&raw[..header_end]) else {
        return true;
    };
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in header_str.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            } else if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }

    let body = &raw[header_end + 4..];
    if is_chunked {
        decode_chunked_body(body).is_ok()
    } else if let Some(len) = content_length {
        body.len() >= len
    } else {
        false
    }
}

fn parse_http_json_body(raw: &[u8]) -> SahasraResult<Vec<u8>> {
    let Some(header_end) = find_crlf_crlf(raw) else {
        return Err(SahasraError::ProtocolError(
            "malformed HTTP response: missing header terminator".to_owned(),
        ));
    };

    let header_str = std::str::from_utf8(&raw[..header_end]).map_err(|err| {
        SahasraError::ProtocolError(format!("non-UTF-8 HTTP response headers: {err}"))
    })?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| SahasraError::ProtocolError("empty HTTP response status line".to_owned()))?;

    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            SahasraError::ProtocolError(format!("invalid HTTP status line `{status_line}`"))
        })?;
    if !(200..300).contains(&status_code) {
        return Err(SahasraError::ProtocolError(format!(
            "CDP HTTP endpoint returned status {status_code}"
        )));
    }

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            } else if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }

    let body_slice = &raw[header_end + 4..];
    if is_chunked {
        decode_chunked_body(body_slice)
    } else if let Some(len) = content_length {
        if body_slice.len() < len {
            return Err(SahasraError::ProtocolError(format!(
                "truncated HTTP body: expected {len} bytes, got {}",
                body_slice.len()
            )));
        }
        Ok(body_slice[..len].to_vec())
    } else {
        Ok(body_slice.to_vec())
    }
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|window| window == b"\r\n")
}

fn decode_chunked_body(mut remaining: &[u8]) -> SahasraResult<Vec<u8>> {
    let mut decoded = Vec::new();
    loop {
        let Some(line_end) = find_crlf(remaining) else {
            return Err(SahasraError::ProtocolError(
                "malformed chunked HTTP body: missing chunk size CRLF".to_owned(),
            ));
        };
        let size_line = std::str::from_utf8(&remaining[..line_end]).map_err(|err| {
            SahasraError::ProtocolError(format!("non-UTF-8 HTTP chunk header: {err}"))
        })?;
        let hex_size = size_line
            .split(';')
            .next()
            .map(str::trim)
            .unwrap_or_default();
        let chunk_size = usize::from_str_radix(hex_size, 16).map_err(|err| {
            SahasraError::ProtocolError(format!("invalid HTTP chunk size `{hex_size}`: {err}"))
        })?;
        remaining = &remaining[line_end + 2..];

        if chunk_size == 0 {
            return Ok(decoded);
        }
        let Some(chunk_end) = chunk_size.checked_add(2) else {
            return Err(SahasraError::ProtocolError(
                "HTTP chunk size overflow".to_owned(),
            ));
        };
        if remaining.len() < chunk_end {
            return Err(SahasraError::ProtocolError(
                "truncated HTTP chunked payload".to_owned(),
            ));
        }
        decoded.extend_from_slice(&remaining[..chunk_size]);
        if &remaining[chunk_size..chunk_end] != b"\r\n" {
            return Err(SahasraError::ProtocolError(
                "missing CRLF after HTTP chunk payload".to_owned(),
            ));
        }
        remaining = &remaining[chunk_end..];
    }
}

fn extract_live_page_ws_url(targets: &[Value]) -> Option<String> {
    targets.iter().find_map(|target| {
        let is_page = target.get("type").and_then(Value::as_str) == Some("page");
        let is_devtools = target
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| url.starts_with("devtools://"));
        if is_page && !is_devtools {
            target
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|ws| !ws.is_empty())
                .map(ToOwned::to_owned)
        } else {
            None
        }
    })
}

/// Waits until the active page completes navigation (`Page.loadEventFired` / URL change)
/// and reports `document.readyState === "complete"`.
async fn wait_for_page_ready(
    driver: &ChromiumCdpDriver,
    events: &mut broadcast::Receiver<CdpEvent>,
    previous_url: Option<&str>,
    expected_url: Option<&str>,
) -> SahasraResult<PageReadyMetadata> {
    driver
        .client()
        .while_no_dialog(wait_for_page_ready_inner(
            driver,
            events,
            previous_url,
            expected_url,
        ))
        .await
}

async fn wait_for_page_ready_inner(
    driver: &ChromiumCdpDriver,
    events: &mut broadcast::Receiver<CdpEvent>,
    previous_url: Option<&str>,
    expected_url: Option<&str>,
) -> SahasraResult<PageReadyMetadata> {
    let started = Instant::now();
    let deadline = started + PAGE_LOAD_TIMEOUT;
    let same_doc_fragment = is_same_document_fragment(previous_url, expected_url);
    let mut saw_load_event = same_doc_fragment;

    loop {
        drain_load_events(events, &mut saw_load_event);

        let allow_poll_fallback = started.elapsed() >= PAGE_READY_FALLBACK_DELAY;
        if (saw_load_event || allow_poll_fallback)
            && let Some((ready_state, meta)) = query_ready_state_and_metadata(driver).await
            && ready_state == "complete"
        {
            let url_ready = saw_load_event
                || expected_url.is_some_and(|exp| urls_roughly_match(&meta.url, exp))
                || previous_url.is_some_and(|prev| prev != meta.url);
            if url_ready {
                return Ok(meta);
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SahasraError::ProtocolError(format!(
                "timed out after {}ms waiting for document.readyState === \"complete\"",
                PAGE_LOAD_TIMEOUT.as_millis()
            )));
        }

        tokio::select! {
            evt = events.recv() => {
                match evt {
                    Ok(event) if event.method == "Page.loadEventFired" => {
                        saw_load_event = true;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        saw_load_event = true;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(SahasraError::ProtocolError(
                            "CDP event stream closed while waiting for page load".to_owned(),
                        ));
                    }
                }
            }
            () = tokio::time::sleep(remaining.min(PAGE_READY_POLL_INTERVAL)) => {}
        }
    }
}

fn drain_load_events(events: &mut broadcast::Receiver<CdpEvent>, saw_load_event: &mut bool) {
    loop {
        match events.try_recv() {
            Ok(event) => {
                if event.method == "Page.loadEventFired" {
                    *saw_load_event = true;
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                *saw_load_event = true;
            }
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
        }
    }
}

async fn query_ready_state_and_metadata(
    driver: &ChromiumCdpDriver,
) -> Option<(String, PageReadyMetadata)> {
    let result = driver
        .client()
        .call_with_timeout(
            "Runtime.evaluate",
            json!({
                "expression": "JSON.stringify({ readyState: document.readyState, href: window.location.href, title: document.title })",
                "returnByValue": true,
            }),
            Duration::from_secs(2),
        )
        .await
        .ok()?;

    if result
        .get("exceptionDetails")
        .is_some_and(|exc| !exc.is_null())
    {
        return None;
    }

    let raw_json = result
        .get("result")
        .and_then(|res| res.get("value"))
        .and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(raw_json).ok()?;
    let ready_state = parsed.get("readyState")?.as_str()?.to_owned();
    let url = parsed.get("href")?.as_str()?.to_owned();
    let title = parsed
        .get("title")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some((ready_state, PageReadyMetadata { url, title }))
}

fn is_same_document_fragment(previous_url: Option<&str>, expected_url: Option<&str>) -> bool {
    let (Some(prev), Some(next)) = (previous_url, expected_url) else {
        return false;
    };
    if next == "about:blank" && prev == "about:blank" {
        return true;
    }
    let Some((next_base, _)) = next.split_once('#') else {
        return false;
    };
    let prev_base = prev.split_once('#').map_or(prev, |(base, _)| base);
    urls_roughly_match(prev_base, next_base)
}

fn urls_roughly_match(actual: &str, expected: &str) -> bool {
    let a = actual.trim().trim_end_matches('/');
    let b = expected.trim().trim_end_matches('/');
    a == b
}

fn distribute_shared_rss_mb(host_rss_mb: u64, sharing_hands: usize, slot: usize) -> u64 {
    let divisor = u64::try_from(sharing_hands.max(1)).unwrap_or(1);
    let slot_u64 = u64::try_from(slot).unwrap_or(u64::MAX);
    let base = host_rss_mb / divisor;
    let remainder = host_rss_mb % divisor;
    let extra = u64::from(slot_u64 < remainder);
    base.saturating_add(extra)
}

/// Samples resident memory (MiB) for each requested root PID.
///
/// On macOS, discovers each root's full descendant process tree via `ps -axo pid=,ppid=,rss=`
/// and queries true shared-page-adjusted physical footprint (`phys_footprint`) in a single
/// batched `footprint --noCategories -f bytes` invocation, falling back per PID to `ps` RSS
/// and [`SysinfoMemorySampler`].
///
/// On Linux, sums proportional set size (`Pss:` from `/proc/<pid>/smaps_rollup`) across each
/// root's descendant process tree, falling back per PID to `ps` RSS and [`SysinfoMemorySampler`].
///
/// On non-Unix platforms, delegates directly to [`SysinfoMemorySampler`].
async fn sample_process_tree_rss_mb(
    pids: &[u32],
    fallback_sampler: Arc<SysinfoMemorySampler>,
) -> HashMap<u32, u64> {
    if pids.is_empty() {
        return HashMap::new();
    }

    #[cfg(unix)]
    let mut results = sample_unix_ps_tree_rss_mb(pids).await.unwrap_or_default();
    #[cfg(not(unix))]
    let mut results = HashMap::new();

    let missing: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|pid| !results.contains_key(pid))
        .collect();

    if !missing.is_empty()
        && let Ok(sample) =
            tokio::task::spawn_blocking(move || fallback_sampler.sample(&missing)).await
    {
        for (pid, rss_mb) in sample.tracked_rss_mb {
            results.insert(pid, rss_mb);
        }
    }

    results
}

#[cfg(unix)]
async fn sample_unix_ps_tree_rss_mb(root_pids: &[u32]) -> Option<HashMap<u32, u64>> {
    let mut command = tokio::process::Command::new("ps");
    command.args(["-axo", "pid=,ppid=,rss="]);
    let (status, output) = run_memory_probe(&mut command, Duration::from_secs(2)).await?;
    if !status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output);
    let (trees, ps_rss_kib_by_pid) = parse_ps_process_trees(&stdout, root_pids);
    if trees.is_empty() {
        return Some(HashMap::new());
    }

    #[cfg(target_os = "macos")]
    {
        let mut all_tree_pids: Vec<u32> = Vec::new();
        let mut seen = HashSet::new();
        for tree in trees.values() {
            for &pid in tree {
                if seen.insert(pid) {
                    all_tree_pids.push(pid);
                }
            }
        }
        if let Some(footprint_bytes) = sample_macos_footprint_bytes(&all_tree_pids).await {
            return Some(macos_process_tree_mib(
                &trees,
                &footprint_bytes,
                &ps_rss_kib_by_pid,
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(move || {
            let mut totals = HashMap::with_capacity(trees.len());
            for (root, tree) in trees {
                let mut total_kib = 0_u64;
                for pid in tree {
                    let pss_kib = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
                        .ok()
                        .and_then(|text| parse_linux_smaps_rollup_pss_kib(&text))
                        .or_else(|| ps_rss_kib_by_pid.get(&pid).copied())
                        .unwrap_or(0);
                    total_kib = total_kib.saturating_add(pss_kib);
                }
                totals.insert(root, total_kib.div_ceil(1024));
            }
            totals
        })
        .await
        .ok()
    }

    #[cfg(not(target_os = "linux"))]
    {
        let mut totals = HashMap::with_capacity(trees.len());
        for (&root, tree) in &trees {
            let total_kib: u64 = tree
                .iter()
                .filter_map(|pid| ps_rss_kib_by_pid.get(pid))
                .copied()
                .sum();
            totals.insert(root, total_kib.div_ceil(1024));
        }
        Some(totals)
    }
}

#[cfg(unix)]
async fn run_memory_probe(
    command: &mut tokio::process::Command,
    timeout: Duration,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    collect_memory_probe_output(&mut child, timeout).await
}

#[cfg(unix)]
async fn collect_memory_probe_output(
    child: &mut tokio::process::Child,
    timeout: Duration,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    let mut stdout = child.stdout.take()?;
    let mut output = Vec::new();
    if let Ok(Ok((status, _))) = tokio::time::timeout(timeout, async {
        tokio::try_join!(child.wait(), stdout.read_to_end(&mut output))
    })
    .await
    {
        return Some((status, output));
    }

    // Keep ownership of the child on timeout so it can be terminated and reaped.
    drop(stdout);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
    None
}

#[cfg(target_os = "macos")]
async fn sample_macos_footprint_bytes(pids: &[u32]) -> Option<HashMap<u32, u64>> {
    if pids.is_empty() {
        return Some(HashMap::new());
    }
    let mut cmd = tokio::process::Command::new("footprint");
    cmd.args(["--noCategories", "-f", "bytes"]);
    for &pid in pids {
        cmd.arg(pid.to_string());
    }
    // A nonzero exit can accompany usable measurements for surviving PIDs.
    let (_, output) = run_memory_probe(&mut cmd, Duration::from_secs(5)).await?;
    let stdout = String::from_utf8_lossy(&output);
    let parsed = parse_macos_footprint_bytes(&stdout);
    (!parsed.is_empty()).then_some(parsed)
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_process_tree_mib(
    trees: &HashMap<u32, Vec<u32>>,
    footprint_bytes: &HashMap<u32, u64>,
    ps_rss_kib_by_pid: &HashMap<u32, u64>,
) -> HashMap<u32, u64> {
    trees
        .iter()
        .map(|(&root, members)| {
            let total_bytes = members.iter().fold(0_u64, |total, pid| {
                let bytes = footprint_bytes.get(pid).copied().unwrap_or_else(|| {
                    ps_rss_kib_by_pid
                        .get(pid)
                        .copied()
                        .unwrap_or(0)
                        .saturating_mul(1024)
                });
                total.saturating_add(bytes)
            });
            (root, total_bytes.div_ceil(1024 * 1024))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod memory_probe_tests;

#[cfg(any(target_os = "macos", test))]
fn parse_macos_footprint_bytes(output: &str) -> HashMap<u32, u64> {
    let mut by_pid = HashMap::new();
    let mut current_pid: Option<u32> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(open_bracket) = line.rfind('[')
            && let Some(close_rel) = line[open_bracket + 1..].find("]:")
            && let Ok(pid) = line[open_bracket + 1..open_bracket + 1 + close_rel].parse::<u32>()
        {
            current_pid = Some(pid);
            if let Some((_, after_fp)) = line.split_once("Footprint:")
                && let Some(bytes) = after_fp
                    .split_whitespace()
                    .next()
                    .and_then(|token| token.parse::<u64>().ok())
            {
                by_pid.insert(pid, bytes);
            }
            continue;
        }
        if let Some(pid) = current_pid
            && let Some(rest) = line.strip_prefix("phys_footprint:")
            && let Some(bytes) = rest
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<u64>().ok())
        {
            by_pid.insert(pid, bytes);
        }
    }

    by_pid
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_smaps_rollup_pss_kib(contents: &str) -> Option<u64> {
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<u64>().ok());
        }
    }
    None
}

#[cfg(any(unix, test))]
fn parse_ps_process_trees(
    ps_output: &str,
    root_pids: &[u32],
) -> (HashMap<u32, Vec<u32>>, HashMap<u32, u64>) {
    let mut rss_kib_by_pid: HashMap<u32, u64> = HashMap::new();
    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();

    for line in ps_output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(proc_pid_str), Some(parent_pid_str), Some(rss_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(proc_pid), Ok(parent_pid), Ok(rss_kib)) = (
            proc_pid_str.parse::<u32>(),
            parent_pid_str.parse::<u32>(),
            rss_str.parse::<u64>(),
        ) else {
            continue;
        };
        rss_kib_by_pid.insert(proc_pid, rss_kib);
        children_by_ppid
            .entry(parent_pid)
            .or_default()
            .push(proc_pid);
    }

    let mut trees = HashMap::with_capacity(root_pids.len());
    for &root in root_pids {
        if !rss_kib_by_pid.contains_key(&root) {
            continue;
        }
        let mut visited = HashSet::new();
        let mut stack = vec![root];
        let mut members = Vec::new();

        while let Some(pid) = stack.pop() {
            if !visited.insert(pid) {
                continue;
            }
            members.push(pid);
            if let Some(children) = children_by_ppid.get(&pid) {
                stack.extend(children.iter().copied());
            }
        }
        trees.insert(root, members);
    }

    (trees, rss_kib_by_pid)
}

#[cfg(any(unix, test))]
#[allow(dead_code)]
fn parse_ps_process_tree_rss_mib(ps_output: &str, root_pids: &[u32]) -> HashMap<u32, u64> {
    let (trees, rss_kib_by_pid) = parse_ps_process_trees(ps_output, root_pids);
    trees
        .into_iter()
        .map(|(root, members)| {
            let total_kib: u64 = members
                .iter()
                .filter_map(|pid| rss_kib_by_pid.get(pid))
                .copied()
                .sum();
            (root, total_kib.div_ceil(1024))
        })
        .collect()
}

// -----------------------------------------------------------------------------
// Validation & Event Helpers
// -----------------------------------------------------------------------------

fn validate_create_hand_request(req: CreateHandRequest) -> SahasraResult<ValidatedCreateHand> {
    let name = req.name.trim();
    validate_hand_name(name)?;
    EnclaveConfig::default_for(&req.enclave).validate()?;

    let url = if let Some(raw) = req.url {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "hand url must not be empty when provided".to_owned(),
            ));
        }
        Some(trimmed.to_owned())
    } else {
        None
    };

    Ok(ValidatedCreateHand {
        name: name.to_owned(),
        enclave: req.enclave,
        url,
        engine_mode: req.engine_mode,
        engine: req.engine,
        interaction_mode: req.interaction_mode,
    })
}

fn resolve_goto_url(req: &NavigateRequest) -> SahasraResult<Option<String>> {
    match req.action {
        NavigateAction::Goto => {
            let Some(url) = req.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) else {
                return Err(SahasraError::InvalidConfig(
                    "navigate action `goto` requires a non-empty `url`".to_owned(),
                ));
            };
            Ok(Some(url.to_owned()))
        }
        NavigateAction::Back | NavigateAction::Forward | NavigateAction::Reload => Ok(None),
    }
}

fn sanitize_act_action(action: &ActKind) -> ActKind {
    match action {
        ActKind::WaitForText {
            text,
            absent,
            timeout_ms,
        } => ActKind::WaitForText {
            text: text.clone(),
            absent: *absent,
            timeout_ms: (*timeout_ms).min(MAX_WAIT_CONDITION_MS),
        },
        ActKind::WaitForUrl {
            pattern,
            timeout_ms,
        } => ActKind::WaitForUrl {
            pattern: pattern.clone(),
            timeout_ms: (*timeout_ms).min(MAX_WAIT_CONDITION_MS),
        },
        ActKind::WaitForSelector {
            selector,
            state,
            timeout_ms,
        } => ActKind::WaitForSelector {
            state: *state,
            selector: selector.clone(),
            timeout_ms: (*timeout_ms).min(MAX_WAIT_CONDITION_MS),
        },
        other => other.clone(),
    }
}

fn normalize_optional_selector(
    selector: Option<&str>,
    context: &str,
) -> SahasraResult<Option<String>> {
    let Some(raw) = selector else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SahasraError::InvalidConfig(format!(
            "{context} selector must not be empty when provided"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

fn normalize_live_screenshot_request(
    mut req: ScreenshotRequest,
) -> SahasraResult<ScreenshotRequest> {
    let fmt = req.format.trim().to_ascii_lowercase();
    req.format = match fmt.as_str() {
        "" | "png" => "png".to_owned(),
        "jpeg" | "jpg" => "jpeg".to_owned(),
        "webp" => "webp".to_owned(),
        other => {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported screenshot format `{other}`; expected `png`, `jpeg`, or `webp`"
            )));
        }
    };
    if let Some(quality) = req.quality
        && quality > 100
    {
        return Err(SahasraError::InvalidConfig(format!(
            "screenshot quality must be within 0..=100 (got {quality})"
        )));
    }
    req.selector = normalize_optional_selector(req.selector.as_deref(), "screenshot")?;
    Ok(req)
}

fn validate_pdf_export_request(mut req: PdfExportRequest) -> SahasraResult<PdfExportRequest> {
    if let Some(scale) = req.scale
        && (!scale.is_finite() || !(0.1..=2.0).contains(&scale))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "pdf scale must be finite and within 0.1..=2.0 (got {scale})"
        )));
    }
    if let Some(raw_ranges) = req.page_ranges.as_deref() {
        let trimmed = raw_ranges.trim();
        req.page_ranges = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
    }
    Ok(req)
}

fn require_running_state(state: HandState) -> SahasraResult<()> {
    if state != HandState::Running {
        return Err(SahasraError::InvalidStateTransition {
            from: state,
            to: HandState::Running,
        });
    }
    Ok(())
}

fn require_inspectable_state(state: HandState) -> SahasraResult<()> {
    if !matches!(state, HandState::Running | HandState::Paused) {
        return Err(SahasraError::InvalidStateTransition {
            from: state,
            to: HandState::Running,
        });
    }
    Ok(())
}

const fn estimated_ram_mb_for(mode: EngineMode) -> u64 {
    match mode {
        EngineMode::Full => FULL_ENGINE_ESTIMATED_RAM_MB,
        EngineMode::Eco => ECO_ENGINE_ESTIMATED_RAM_MB,
    }
}

const fn navigate_action_label(action: NavigateAction) -> &'static str {
    match action {
        NavigateAction::Goto => "goto",
        NavigateAction::Back => "back",
        NavigateAction::Forward => "forward",
        NavigateAction::Reload => "reload",
    }
}

fn cursor_event_for_action(
    hand_id: &HandId,
    actor: &str,
    step_index: usize,
    action: &ActKind,
) -> Option<DaemonEvent> {
    let (target_handle, label) = match action {
        ActKind::PointerClick { handle, .. } | ActKind::Click { handle } => {
            (Some(handle.clone()), Some(format!("click:{handle}")))
        }
        ActKind::Drag {
            handle,
            target_handle,
        } => (
            Some(target_handle.clone()),
            Some(format!("drag:{handle}->{target_handle}")),
        ),
        ActKind::Hover { handle } => (Some(handle.clone()), Some(format!("hover:{handle}"))),
        ActKind::Type { handle, .. } => (Some(handle.clone()), Some(format!("type:{handle}"))),
        ActKind::FillDigits { handle, .. } | ActKind::Fill { handle, .. } => {
            (Some(handle.clone()), Some(format!("fill:{handle}")))
        }
        ActKind::Clear { handle } => (Some(handle.clone()), Some(format!("clear:{handle}"))),
        ActKind::Check { handle } => (Some(handle.clone()), Some(format!("check:{handle}"))),
        ActKind::Uncheck { handle } => (Some(handle.clone()), Some(format!("uncheck:{handle}"))),
        ActKind::Focus { handle } => (Some(handle.clone()), Some(format!("focus:{handle}"))),
        ActKind::DoubleClick { handle } => {
            (Some(handle.clone()), Some(format!("double_click:{handle}")))
        }
        ActKind::Select { handle, .. } => (Some(handle.clone()), Some(format!("select:{handle}"))),
        ActKind::Upload { handle, .. } => (Some(handle.clone()), Some(format!("upload:{handle}"))),
        ActKind::Scroll { handle, .. } => (handle.clone(), Some("scroll".to_owned())),
        ActKind::Key { key } => (None, Some(format!("key:{}", key.trim()))),
        ActKind::Navigate { .. }
        | ActKind::WaitMs { .. }
        | ActKind::Eval { .. }
        | ActKind::WaitForText { .. }
        | ActKind::WaitForValue { .. }
        | ActKind::WaitForUrl { .. }
        | ActKind::WaitForSelector { .. } => return None,
    };

    let slot = u32::try_from(step_index).unwrap_or(0).min(16);
    Some(DaemonEvent::CursorMoved {
        hand_id: hand_id.clone(),
        actor: actor.to_owned(),
        color_token: "cyan-500".to_owned(),
        x: 180.0 + f64::from(slot) * 40.0,
        y: 140.0 + f64::from(slot) * 32.0,
        viewport_width: DEFAULT_VIEWPORT_WIDTH,
        viewport_height: DEFAULT_VIEWPORT_HEIGHT,
        target_handle,
        label,
        timestamp: Utc::now(),
    })
}

fn validate_swarm_request(req: &SwarmRunRequest) -> SahasraResult<()> {
    if req.concurrency == 0 {
        return Err(SahasraError::InvalidConfig(
            "swarm concurrency must be at least 1".to_owned(),
        ));
    }
    if req.tasks.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "swarm run must define at least one task".to_owned(),
        ));
    }
    EnclaveConfig::default_for(&req.enclave).validate()?;

    let mut seen_ids = HashSet::with_capacity(req.tasks.len());
    for task in &req.tasks {
        if task.id.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "swarm task id must not be empty".to_owned(),
            ));
        }
        if !seen_ids.insert(task.id.as_str()) {
            return Err(SahasraError::InvalidConfig(format!(
                "duplicate swarm task id `{}`",
                task.id
            )));
        }
        if task.url.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(format!(
                "swarm task `{}` must specify a non-empty url",
                task.id
            )));
        }
        if let Some(enclave) = &task.enclave {
            EnclaveConfig::default_for(enclave).validate()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sahasra_core::ErrorCode;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn checkpoint_sequence_preserves_both_counters_and_accepts_legacy_sessions() -> TestResult {
        let saved = json!({"snapshot_rev": 7, "next_elem_seq": 43});
        let seq = checkpoint_sequence(&saved, 6)?;
        assert_eq!(seq.rev, 7);
        assert_eq!(seq.next_elem_seq, 43);
        assert_eq!(checkpoint_sequence(&saved, 8)?.rev, 8);
        let legacy = checkpoint_sequence(&json!({"event": "hibernate"}), 5)?;
        assert!(legacy.rev > 5);
        assert!(legacy.next_elem_seq > u64::from(u32::MAX));
        assert!(checkpoint_sequence(&json!({"next_elem_seq": 0}), 4).is_err());
        assert!(checkpoint_sequence(&json!({"snapshot_rev": -1}), 4).is_err());
        Ok(())
    }

    #[test]
    fn idle_screencast_clip_keeps_scrolled_input_coordinates_and_preserves_aspect() -> TestResult {
        let cfg = ScreencastConfig::grid_preset();
        for (width, height, expected_scale) in
            [(1280, 713, 0.5), (600, 1440, 0.25), (320, 180, 1.0)]
        {
            let layout = json!({
                "cssVisualViewport": {
                    "pageX": 33.5, "pageY": 125, "clientWidth": width, "clientHeight": height
                }
            });
            let (w, h, clip) = screencast_clip(&layout, &cfg).ok_or("missing viewport clip")?;
            assert_eq!((w, h), (width, height));
            assert_eq!(
                clip,
                json!({
                    "x": 33.5, "y": 125.0, "width": width, "height": height, "scale": expected_scale
                })
            );
        }
        for bad in [
            json!({}),
            json!({
                "visualViewport": { "pageX": 0, "pageY": 0, "clientWidth": 0, "clientHeight": 720 }
            }),
        ] {
            assert!(screencast_clip(&bad, &cfg).is_none());
        }
        Ok(())
    }

    #[test]
    fn extract_live_page_ws_url_skips_devtools_and_non_page_targets() {
        let targets = vec![
            json!({
                "type": "service_worker",
                "url": "https://example.com/sw.js",
                "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/sw"
            }),
            json!({
                "type": "page",
                "url": "devtools://devtools/bundled/inspector.html",
                "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/devtools"
            }),
            json!({
                "type": "page",
                "url": "about:blank",
                "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/real-tab"
            }),
        ];

        assert_eq!(
            extract_live_page_ws_url(&targets).as_deref(),
            Some("ws://127.0.0.1:9222/devtools/page/real-tab")
        );

        let browser_only = vec![json!({
            "type": "background_page",
            "url": "chrome-extension://abc",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/bg"
        })];
        assert_eq!(extract_live_page_ws_url(&browser_only), None);
    }

    #[test]
    fn parse_http_json_body_handles_content_length_and_chunked_encoding() -> TestResult {
        let content_len_raw =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\n\r\n[{\"type\":\"p\"}]";
        let body = parse_http_json_body(content_len_raw)?;
        assert_eq!(body, br#"[{"type":"p"}]"#);

        let chunked_raw = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Transfer-Encoding: chunked\r\n",
            "\r\n",
            "5\r\n",
            "[{\"a\"\r\n",
            "4\r\n",
            ":1}]\r\n",
            "0\r\n",
            "\r\n"
        );
        let chunked_body = parse_http_json_body(chunked_raw.as_bytes())?;
        assert_eq!(chunked_body, br#"[{"a":1}]"#);

        let err_status = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
        let Err(err) = parse_http_json_body(err_status) else {
            return Err("expected non-2xx HTTP status to error".into());
        };
        assert_eq!(err.code(), ErrorCode::ProtocolError);
        Ok(())
    }

    #[test]
    fn parse_ps_process_tree_rss_aggregates_descendants_in_mib() {
        let ps_output = "\
  100     1  40960
  101   100  81920
  102   100  20480
  103   101  10240
  200     1   5120
";
        let sampled = parse_ps_process_tree_rss_mib(ps_output, &[100, 200, 999]);
        // Root 100 tree: 40960 + 81920 + 20480 + 10240 = 153600 KiB = 150 MiB
        assert_eq!(sampled.get(&100), Some(&150));
        // Root 200 tree: 5120 KiB = 5 MiB
        assert_eq!(sampled.get(&200), Some(&5));
        // Absent PID 999 omitted so caller can fall back
        assert_eq!(sampled.get(&999), None);
    }

    #[test]
    fn only_pooled_launches_defer_the_first_page_to_the_isolated_context() {
        for mode in [EngineMode::Full, EngineMode::Eco] {
            for (startup, expected) in [
                (ChromiumStartup::Pooled, 1),
                (ChromiumStartup::Dedicated, 0),
            ] {
                let mut spec = build_chromium_launch_spec(
                    &HandId::new("h1"),
                    PathBuf::from("/usr/bin/chromium"),
                    PathBuf::from("/tmp/profile"),
                    9333,
                    mode,
                    startup,
                );
                spec.env
                    .insert("SAHASRA_CHROMIUM_ALLOW_OCCLUSION".into(), "0".into());
                let args = spec.build_args_for_engine();
                assert_eq!(
                    args.iter()
                        .filter(|s| *s == "--disable-backgrounding-occluded-windows")
                        .count(),
                    usize::from(mode == EngineMode::Full)
                );
                assert!(!args.iter().any(|s| s == "--disable-frame-rate-limit"));
                assert_eq!(
                    args.iter().filter(|s| *s == "--no-startup-window").count(),
                    expected
                );
                assert_eq!(args.last().map(String::as_str), Some("about:blank"));
                assert!(args.iter().any(|s| s == "--remote-debugging-port=9333"));
            }
        }
    }

    #[test]
    fn launch_spec_adds_lite_profile_flags_for_eco_mode_only() {
        let full_spec = build_chromium_launch_spec(
            &HandId::new("h1"),
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/tmp/p1"),
            9333,
            EngineMode::Full,
            ChromiumStartup::Dedicated,
        );
        assert!(!full_spec.lite_profile);
        let full_args = full_spec.build_args_for_engine();
        assert!(full_args.iter().any(|arg| arg == "--headless=new"));
        assert!(
            full_args
                .iter()
                .any(|arg| arg == "--remote-debugging-port=9333")
        );
        for flag in [
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-default-apps",
            "--disable-sync",
            "--metrics-recording-only",
        ] {
            assert!(
                full_args.iter().any(|arg| arg == flag),
                "expected Full launch args to contain `{flag}`"
            );
        }
        assert!(!full_args.iter().any(|arg| arg == "--disable-gpu"));
        assert!(
            !full_args
                .iter()
                .any(|arg| arg == "--blink-settings=imagesEnabled=false")
        );
        let unique_full: HashSet<&str> = full_args.iter().map(String::as_str).collect();
        assert_eq!(
            unique_full.len(),
            full_args.len(),
            "Full launch args must not contain duplicates: {full_args:?}"
        );

        let eco_spec = build_chromium_launch_spec(
            &HandId::new("h2"),
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/tmp/p2"),
            9334,
            EngineMode::Eco,
            ChromiumStartup::Dedicated,
        );
        assert!(eco_spec.lite_profile);
        let eco_args = eco_spec.build_args_for_engine();
        for flag in LITE_CHROMIUM_PROFILE_FLAGS {
            assert!(
                eco_args.iter().any(|arg| arg == flag),
                "expected Eco launch args to contain `{flag}`"
            );
        }
        for flag in LITE_CHROMIUM_ARGS {
            assert!(
                eco_args.iter().any(|arg| arg == flag),
                "expected Eco launch args to contain `{flag}`"
            );
        }
        for flag in HEADLESS_HYGIENE_ARGS {
            assert!(
                eco_args.iter().any(|arg| arg == flag),
                "expected Eco launch args to contain headless hygiene flag `{flag}`"
            );
        }
        let unique_eco: HashSet<&str> = eco_args.iter().map(String::as_str).collect();
        assert_eq!(
            unique_eco.len(),
            eco_args.len(),
            "Eco launch args must not contain duplicates: {eco_args:?}"
        );
    }

    #[test]
    fn launch_spec_includes_lean_headless_hygiene_and_disable_features_flags() -> TestResult {
        let full_spec = build_chromium_launch_spec(
            &HandId::new("h-lean"),
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/tmp/p-lean"),
            9335,
            EngineMode::Full,
            ChromiumStartup::Dedicated,
        );
        let full_args = full_spec.build_args_for_engine();
        for flag in [
            "--disable-breakpad",
            "--disable-client-side-phishing-detection",
            "--disable-component-extensions-with-background-pages",
            "--disable-component-update",
            "--disable-crash-reporter",
            "--disable-default-apps",
            "--disable-dev-shm-usage",
            "--disable-hang-monitor",
            "--disable-ipc-flooding-protection",
            "--disable-popup-blocking",
            "--disable-prompt-on-repost",
            "--disable-search-engine-choice-screen",
            "--disable-sync",
            "--hide-scrollbars",
            "--metrics-recording-only",
            "--mute-audio",
            "--no-pings",
            "--password-store=basic",
            "--use-mock-keychain",
        ] {
            assert!(
                full_args.iter().any(|arg| arg == flag),
                "expected Full launch args to contain `{flag}`"
            );
        }
        let disabled_features = full_args
            .iter()
            .find_map(|arg| arg.strip_prefix("--disable-features="))
            .ok_or("expected Full launch args to include --disable-features=...")?;
        for feature in [
            "Translate",
            "BackForwardCache",
            "SpareRendererForSitePerProcess",
            "AcceptCHFrame",
            "MediaRouter",
            "OptimizationHints",
            "WebUIReloadButton",
            "ProcessPerSiteUpToMainFrameThreshold",
            "IsolateSandboxedIframes",
            "WebUIOmniboxPopup",
            "PreloadTopChromeWebUI",
        ] {
            assert!(
                disabled_features.split(',').any(|item| item == feature),
                "expected --disable-features to include `{feature}`, got `{disabled_features}`"
            );
        }
        Ok(())
    }

    #[test]
    fn merge_initial_navigation_metadata_prefers_post_load_metadata_with_nav_fallback() {
        let nav = NavigationResult {
            url: "http://127.0.0.1:8080/initial".to_owned(),
            title: "Initial Title".to_owned(),
            ..NavigationResult::default()
        };
        let ready = PageReadyMetadata {
            url: "http://127.0.0.1:8080/redirected".to_owned(),
            title: Some("Loaded Title".to_owned()),
        };
        assert_eq!(
            merge_initial_navigation_metadata("http://127.0.0.1:8080/req", nav.clone(), ready),
            (
                Some("http://127.0.0.1:8080/redirected".to_owned()),
                Some("Loaded Title".to_owned()),
            )
        );

        // When ready.title is absent (e.g. mock CDP server), preserve NavigationResult.title.
        let ready_no_title = PageReadyMetadata {
            url: String::new(),
            title: None,
        };
        assert_eq!(
            merge_initial_navigation_metadata("http://127.0.0.1:8080/req", nav, ready_no_title),
            (
                Some("http://127.0.0.1:8080/initial".to_owned()),
                Some("Initial Title".to_owned()),
            )
        );
    }

    #[test]
    fn linux_ci_args_include_dev_shm_and_sandbox_flags_when_requested() {
        let mut non_linux = Vec::new();
        append_linux_ci_chromium_args(&mut non_linux, false, true);
        assert!(non_linux.is_empty());

        let mut linux_default = Vec::new();
        append_linux_ci_chromium_args(&mut linux_default, true, false);
        assert_eq!(linux_default, vec!["--disable-dev-shm-usage"]);

        let mut linux_ci = Vec::new();
        append_linux_ci_chromium_args(&mut linux_ci, true, true);
        assert_eq!(
            linux_ci,
            vec![
                "--disable-dev-shm-usage",
                "--no-sandbox",
                "--disable-setuid-sandbox",
            ]
        );

        // Deduplicates --disable-dev-shm-usage when already present from HEADLESS_HYGIENE_ARGS.
        let mut prefilled = vec!["--disable-dev-shm-usage".to_owned()];
        append_linux_ci_chromium_args(&mut prefilled, true, true);
        assert_eq!(
            prefilled,
            vec![
                "--disable-dev-shm-usage",
                "--no-sandbox",
                "--disable-setuid-sandbox",
            ]
        );
    }

    #[tokio::test]
    async fn live_backend_rejects_eco_takeover_on_create_and_exposes_health() -> TestResult {
        let backend =
            LiveChromiumBackend::in_memory_with_vault(GlobalConfig::default(), "/tmp/live.sock")
                .await?;

        let health = backend.health().await?;
        assert_eq!(health.status, "ok");
        assert_eq!(health.active_hands, 0);
        assert_eq!(health.total_rss_mb, 0);

        let Err(err) = backend
            .create_hand(CreateHandRequest {
                name: "eco-takeover".to_owned(),
                enclave: "default".to_owned(),
                url: None,
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Takeover,
            })
            .await
        else {
            return Err("expected Eco + Takeover create_hand to be denied".into());
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn fetch_cdp_json_list_handles_keep_alive_server_without_waiting_for_eof() -> TestResult {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let body = r#"[{"type":"page","url":"about:blank","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/ka"}]"#;
        let payload = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );

        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req_buf = [0_u8; 512];
                let _ = stream.read(&mut req_buf).await;
                let _ = stream.write_all(payload.as_bytes()).await;
                let _ = stream.flush().await;
                // Intentionally hold connection open to mimic Chromium DevTools keep-alive.
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        let targets = fetch_cdp_json_list(port, Duration::from_millis(400)).await?;
        assert_eq!(
            extract_live_page_ws_url(&targets).as_deref(),
            Some("ws://127.0.0.1:9222/devtools/page/ka")
        );

        server.abort();
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Regression Tests for Lock Ordering, Capacity Admission, Snapshot
    // Invalidation, and Finalization Rollback
    // -------------------------------------------------------------------------

    static MOCK_PID_COUNTER: AtomicU64 = AtomicU64::new(900_000_000);

    #[derive(Debug)]
    struct MockLocalStoragePreload {
        origin: (String, String, u16),
        entries: BTreeMap<String, String>,
    }

    impl MockLocalStoragePreload {
        fn from_source(source: &str) -> Option<Self> {
            let (_, target) = source.split_once("new URL(")?;
            let target: String = serde_json::Deserializer::from_str(target)
                .into_iter()
                .next()?
                .ok()?;
            let (_, entries) = source.split_once("JSON.parse(")?;
            let entries: String = serde_json::Deserializer::from_str(entries)
                .into_iter()
                .next()?
                .ok()?;
            Some(Self {
                origin: Self::origin(&target)?,
                entries: serde_json::from_str(&entries).ok()?,
            })
        }

        fn origin(url: &str) -> Option<(String, String, u16)> {
            let (scheme, _) = url.split_once("://")?;
            let (host, port) = NetPolicyGuard::parse_url_host_port(url)?;
            Some((scheme.to_ascii_lowercase(), host, port))
        }
    }

    #[derive(Debug)]
    struct MockCdpPageState {
        metadata_reads: u64,
        next_metadata: Option<Value>,
        history: Vec<(i64, String, String)>,
        current_index: usize,
        next_entry_id: i64,
        reload_count: usize,
        click_count: usize,
        cookies: Vec<Value>,
        local_storage: BTreeMap<String, String>,
        local_storage_preload: Option<MockLocalStoragePreload>,
        local_storage_preloaded: bool,
        blocked_urls: Vec<String>,
    }

    impl Default for MockCdpPageState {
        fn default() -> Self {
            Self {
                metadata_reads: 0,
                next_metadata: None,
                history: vec![(1, "about:blank".to_owned(), "Blank".to_owned())],
                current_index: 0,
                next_entry_id: 2,
                reload_count: 0,
                click_count: 0,
                cookies: Vec::new(),
                local_storage: BTreeMap::new(),
                local_storage_preload: None,
                local_storage_preloaded: false,
                blocked_urls: Vec::new(),
            }
        }
    }

    impl MockCdpPageState {
        fn current(&self) -> (&str, &str) {
            self.history
                .get(self.current_index)
                .map_or(("about:blank", "Blank"), |(_, url, title)| {
                    (url.as_str(), title.as_str())
                })
        }

        fn apply_local_storage_preload(&mut self, url: &str) {
            self.local_storage_preloaded = false;
            if let Some(preload) = &self.local_storage_preload
                && MockLocalStoragePreload::origin(url).as_ref() == Some(&preload.origin)
            {
                self.local_storage.extend(preload.entries.clone());
                self.local_storage_preloaded = true;
            }
        }
    }

    fn handle_mock_cdp_eval(state: &mut MockCdpPageState, id: u64, expr: &str) -> Value {
        if expr == "window.metadataReads" {
            return json!({ "id": id, "result": { "result": { "value": state.metadata_reads } } });
        }
        if expr == "window.updatePage()" {
            let (_, url, title) = &mut state.history[state.current_index];
            *url = "https://example.com/updated".to_owned();
            *title = "Updated".to_owned();
            return json!({ "id": id, "result": { "result": { "value": "updated" } } });
        }
        let combined = "({u:window.location.href,t:document.title})";
        // Snapshot metadata piggybacks a file-input hint on the URL/title read.
        let expr = if expr.starts_with("({u:window.location.href,t:document.title,f:") {
            combined
        } else {
            expr
        };
        if expr == combined || matches!(expr, "window.location.href" | "document.title") {
            state.metadata_reads += 1;
        }
        if expr == combined
            && let Some(result) = state.next_metadata.take()
        {
            return json!({ "id": id, "result": result });
        }
        let (url, title) = state.current();
        if expr == combined {
            json!({ "id": id, "result": { "result": { "value": { "u": url, "t": title } } } })
        } else if expr == "window.location.href" {
            json!({ "id": id, "result": { "result": { "value": url } } })
        } else if expr == "document.title" {
            json!({ "id": id, "result": { "result": { "value": title } } })
        } else if expr.contains("document.readyState") {
            let payload = json!({ "readyState": "complete", "href": url }).to_string();
            json!({ "id": id, "result": { "result": { "value": payload } } })
        } else if expr.contains("Object.entries(window.localStorage)") {
            let payload = serde_json::to_string(&state.local_storage).unwrap_or_default();
            json!({ "id": id, "result": { "result": { "value": payload } } })
        } else if expr.contains("storage.key(i)") {
            let entries: Vec<_> = state.local_storage.iter().collect();
            json!({ "id": id, "result": { "result": { "value": [url, entries] } } })
        } else if let Some(rest) = expr.strip_prefix("(() => { const entries = ")
            && let Some((json_part, _)) = rest.split_once("; for (")
        {
            if let Ok(entries) = serde_json::from_str::<BTreeMap<String, String>>(json_part) {
                state.local_storage.extend(entries);
            }
            json!({ "id": id, "result": { "result": { "value": true } } })
        } else {
            json!({ "id": id, "result": { "result": { "value": "ok" } } })
        }
    }

    fn mock_ax_tree_payload(state: &MockCdpPageState, id: u64) -> Value {
        let (url, title) = state.current();
        json!({
            "id": id,
            "result": {
                "nodes": [
                    {
                        "nodeId": "1",
                        "ignored": false,
                        "role": { "type": "role", "value": "RootWebArea" },
                        "name": { "type": "computedString", "value": title }
                    },
                    {
                        "nodeId": "2",
                        "ignored": false,
                        "role": { "type": "role", "value": "button" },
                        "name": { "type": "computedString", "value": format!("Action {url}") },
                        "backendDOMNodeId": 101,
                        "properties": [
                            { "name": "focusable", "value": { "type": "boolean", "value": true } }
                        ]
                    }
                ]
            }
        })
    }

    fn handle_mock_cdp_network(
        state: &mut MockCdpPageState,
        id: u64,
        method: &str,
        params: &Value,
    ) -> Option<Value> {
        match method {
            "Network.setBlockedURLs" => {
                if let Some(urls) = params.get("urls").and_then(Value::as_array) {
                    state.blocked_urls = urls
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect();
                }
                Some(json!({ "id": id, "result": {} }))
            }
            "Network.getCookies" | "Network.getAllCookies" => {
                Some(json!({ "id": id, "result": { "cookies": state.cookies } }))
            }
            "Network.setCookies" => {
                if let Some(cookies) = params.get("cookies").and_then(Value::as_array) {
                    state.cookies.extend(cookies.iter().cloned());
                }
                Some(json!({ "id": id, "result": {} }))
            }
            _ => None,
        }
    }

    fn handle_mock_cdp_preload(
        state: &mut MockCdpPageState,
        id: u64,
        method: &str,
        params: &Value,
    ) -> Option<Value> {
        const PRELOAD_ID: &str = "mock-storage-preload";
        const CONTEXT_ID: u64 = 42;
        let result = match method {
            "Page.addScriptToEvaluateOnNewDocument" => {
                let Some(preload) = params["source"]
                    .as_str()
                    .and_then(MockLocalStoragePreload::from_source)
                    .filter(|_| {
                        params["worldName"] == SESSION_RESTORE_WORLD
                            && state.local_storage_preload.is_none()
                    })
                else {
                    return Some(json!({
                        "id": id,
                        "error": { "code": -32602, "message": "invalid localStorage preload registration" },
                    }));
                };
                state.local_storage_preload = Some(preload);
                json!({ "identifier": PRELOAD_ID })
            }
            "Page.removeScriptToEvaluateOnNewDocument"
                if params["identifier"] == PRELOAD_ID && state.local_storage_preload.is_some() =>
            {
                state.local_storage_preload = None;
                json!({})
            }
            "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "F1" } } }),
            "Page.createIsolatedWorld"
                if params["frameId"] == "F1" && params["worldName"] == SESSION_RESTORE_WORLD =>
            {
                json!({ "executionContextId": CONTEXT_ID })
            }
            "Runtime.evaluate"
                if params["contextId"].as_u64() == Some(CONTEXT_ID)
                    && params["expression"] == "globalThis.localStorageRestored === true" =>
            {
                json!({ "result": { "type": "boolean", "value": state.local_storage_preloaded } })
            }
            _ => return None,
        };
        Some(json!({ "id": id, "result": result }))
    }

    fn handle_mock_cdp_pool(id: u64, method: &str) -> Option<Value> {
        let result = match method {
            "Target.createBrowserContext" => json!({"browserContextId": format!("ctx-{id}")}),
            "Target.createTarget" => json!({"targetId": format!("page-{id}")}),
            "Target.closeTarget" | "Target.disposeBrowserContext" => json!({}),
            _ => return None,
        };
        Some(json!({"id": id, "result": result}))
    }

    fn handle_mock_cdp_rpc(
        state: &mut MockCdpPageState,
        id: u64,
        method: &str,
        params: &Value,
    ) -> (Value, Vec<Value>) {
        if let Some(response) = handle_mock_cdp_network(state, id, method, params)
            .or_else(|| handle_mock_cdp_preload(state, id, method, params))
            .or_else(|| handle_mock_cdp_pool(id, method))
        {
            return (response, Vec::new());
        }
        let mut events = Vec::new();
        let response = match method {
            "Page.enable"
            | "DOM.enable"
            | "Accessibility.enable"
            | "Runtime.enable"
            | "Network.enable"
            | "Runtime.releaseObject"
            | "DOM.focus"
            | "Browser.close"
            | "Input.dispatchKeyEvent" => json!({ "id": id, "result": {} }),
            "Page.navigate" => {
                let url = params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("about:blank")
                    .to_owned();
                state.apply_local_storage_preload(&url);
                let title = format!("Title for {url}");
                state.history.truncate(state.current_index + 1);
                let entry_id = state.next_entry_id;
                state.next_entry_id += 1;
                state.history.push((entry_id, url, title));
                state.current_index = state.history.len().saturating_sub(1);
                events.push(json!({ "method": "Page.loadEventFired", "params": {} }));
                json!({ "id": id, "result": { "frameId": "F1", "loaderId": "L1" } })
            }
            "Page.reload" => {
                state.reload_count += 1;
                events.push(json!({ "method": "Page.loadEventFired", "params": {} }));
                json!({ "id": id, "result": {} })
            }
            "Page.getNavigationHistory" => {
                let entries: Vec<Value> = state
                    .history
                    .iter()
                    .map(|(entry_id, url, title)| {
                        json!({ "id": entry_id, "url": url, "title": title })
                    })
                    .collect();
                let current_index = i64::try_from(state.current_index).unwrap_or(0);
                json!({
                    "id": id,
                    "result": { "currentIndex": current_index, "entries": entries }
                })
            }
            "Page.navigateToHistoryEntry" => {
                if let Some(target_id) = params.get("entryId").and_then(Value::as_i64)
                    && let Some(pos) = state
                        .history
                        .iter()
                        .position(|(entry_id, _, _)| *entry_id == target_id)
                {
                    state.current_index = pos;
                }
                events.push(json!({ "method": "Page.loadEventFired", "params": {} }));
                json!({ "id": id, "result": {} })
            }
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                handle_mock_cdp_eval(state, id, expr)
            }
            "Accessibility.getFullAXTree" => mock_ax_tree_payload(state, id),
            "DOM.resolveNode" => json!({"id": id, "result": {"object": {"objectId": "node"}}}),
            "Runtime.callFunctionOn" if params["arguments"][0]["value"] == "pointer" => json!({
                "id": id, "result": { "result": { "value": {"value": true} } }
            }),

            "DOM.getBoxModel" => json!({
                "id": id,
                "result": {
                    "model": {
                        "content": [10.0, 20.0, 110.0, 20.0, 110.0, 60.0, 10.0, 60.0]
                    }
                }
            }),
            "Input.dispatchMouseEvent" => {
                if params.get("type").and_then(Value::as_str) == Some("mousePressed") {
                    state.click_count += 1;
                }
                json!({ "id": id, "result": {} })
            }
            _ => json!({
                "id": id,
                "error": { "code": -32601, "message": format!("unsupported mock CDP method `{method}`") }
            }),
        };
        (response, events)
    }

    async fn serve_mock_cdp_ws(
        mut socket: axum::extract::ws::WebSocket,
        state: Arc<TokioMutex<MockCdpPageState>>,
    ) {
        while let Some(Ok(msg)) = socket.recv().await {
            let axum::extract::ws::Message::Text(text) = msg else {
                if matches!(msg, axum::extract::ws::Message::Close(_)) {
                    break;
                }
                continue;
            };
            let Ok(req) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            let Some(id) = req.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let Some(method) = req.get("method").and_then(Value::as_str) else {
                continue;
            };
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

            let (response, events) = {
                let mut guard = state.lock().await;
                handle_mock_cdp_rpc(&mut guard, id, method, &params)
            };

            if socket
                .send(axum::extract::ws::Message::Text(
                    response.to_string().into(),
                ))
                .await
                .is_err()
            {
                break;
            }
            for event in events {
                if socket
                    .send(axum::extract::ws::Message::Text(event.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }

    async fn spawn_mock_cdp_server(
        port: u16,
        state: Arc<TokioMutex<MockCdpPageState>>,
    ) -> SahasraResult<tokio::task::JoinHandle<()>> {
        let mut last_err = None;
        let mut bound = None;
        for attempt in 0..30_u32 {
            match tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => {
                    bound = Some(listener);
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && attempt < 29 => {
                    last_err = Some(err);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
        let listener = bound.ok_or_else(|| {
            SahasraError::Internal(format!(
                "failed binding mock CDP port {port}: {}",
                last_err.map_or_else(|| "unknown bind failure".to_owned(), |err| err.to_string())
            ))
        })?;
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/mock");
        let list_body = json!([{
            "type": "page",
            "url": "about:blank",
            "webSocketDebuggerUrl": ws_url,
        }])
        .to_string();

        let router = axum::Router::new()
            .route(
                "/json/version",
                axum::routing::get(move || async move {
                    axum::Json(json!({
                        "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/mock")
                    }))
                }),
            )
            .route(
                "/json/list",
                axum::routing::get({
                    move || {
                        let body = list_body.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                body,
                            )
                        }
                    }
                }),
            )
            .route(
                "/devtools/page/mock",
                axum::routing::get({
                    move |ws: axum::extract::ws::WebSocketUpgrade| {
                        let state = Arc::clone(&state);
                        async move { ws.on_upgrade(move |socket| serve_mock_cdp_ws(socket, state)) }
                    }
                }),
            );

        Ok(tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        }))
    }

    #[derive(Debug)]
    struct MockManagedProcess {
        pid: u32,
        cdp_endpoint: String,
        terminated: Arc<AtomicBool>,
        terminate_count: Arc<AtomicUsize>,
        second_exit_check: Option<Arc<MockExitCheckGate>>,
        server_handle: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    }

    #[derive(Debug, Default)]
    struct MockExitCheckGate {
        checks: AtomicUsize,
        entered: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }

    impl Drop for MockManagedProcess {
        fn drop(&mut self) {
            if let Some(handle) = self
                .server_handle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                handle.abort();
            }
        }
    }

    impl ManagedBrowserProcess for MockManagedProcess {
        fn pid(&self) -> u32 {
            self.pid
        }

        fn cdp_endpoint(&self) -> Option<&str> {
            Some(&self.cdp_endpoint)
        }

        fn try_check_exit<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = SahasraResult<Option<sahasra_runtime::ProcessExitStatus>>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if let Some(gate) = &self.second_exit_check
                    && gate.checks.fetch_add(1, Ordering::SeqCst) == 1
                {
                    gate.entered.notify_one();
                    gate.resume.notified().await;
                }
                if self.terminated.load(Ordering::SeqCst) {
                    Ok(Some(sahasra_runtime::ProcessExitStatus {
                        code: Some(0),
                        terminated_gracefully: true,
                        forced_kill: false,
                        summary: format!("mock process {} exited", self.pid),
                    }))
                } else {
                    Ok(None)
                }
            })
        }

        fn wait_for_exit<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<sahasra_runtime::ProcessExitStatus>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                Ok(sahasra_runtime::ProcessExitStatus {
                    code: Some(0),
                    terminated_gracefully: true,
                    forced_kill: false,
                    summary: format!("mock process {} exited", self.pid),
                })
            })
        }

        fn terminate<'life0, 'async_trait>(
            &'life0 self,
            _grace_timeout: Duration,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<sahasra_runtime::ProcessExitStatus>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.terminated.store(true, Ordering::SeqCst);
                self.terminate_count.fetch_add(1, Ordering::SeqCst);
                if let Some(handle) = self
                    .server_handle
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                {
                    handle.abort();
                }
                Ok(sahasra_runtime::ProcessExitStatus {
                    code: Some(0),
                    terminated_gracefully: true,
                    forced_kill: false,
                    summary: format!("mock process {} terminated", self.pid),
                })
            })
        }
    }

    #[derive(Debug, Default)]
    struct MockCdpLauncher {
        launch_count: Arc<AtomicUsize>,
        terminate_count: Arc<AtomicUsize>,
        profile_dirs: Arc<StdMutex<Vec<PathBuf>>>,
        launch_delay: Option<Duration>,
        launch_barrier: Option<Arc<tokio::sync::Barrier>>,
    }

    impl MockCdpLauncher {
        fn new() -> Self {
            Self::default()
        }

        const fn with_launch_delay(mut self, delay: Duration) -> Self {
            self.launch_delay = Some(delay);
            self
        }

        fn with_launch_barrier(mut self, barrier: Arc<tokio::sync::Barrier>) -> Self {
            self.launch_barrier = Some(barrier);
            self
        }

        fn launch_count(&self) -> usize {
            self.launch_count.load(Ordering::SeqCst)
        }

        fn terminate_count(&self) -> usize {
            self.terminate_count.load(Ordering::SeqCst)
        }

        fn profile_dirs(&self) -> Vec<PathBuf> {
            self.profile_dirs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl ProcessLauncher for MockCdpLauncher {
        fn launch<'life0, 'life1, 'async_trait>(
            &'life0 self,
            spec: &'life1 BrowserLaunchSpec,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<Box<dyn ManagedBrowserProcess>>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let port = spec.remote_debugging_port;
            let profile_dir = spec.user_data_dir.clone();
            Box::pin(async move {
                self.launch_count.fetch_add(1, Ordering::SeqCst);
                self.profile_dirs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(profile_dir);

                if let Some(barrier) = &self.launch_barrier {
                    let _ = barrier.wait().await;
                }
                if let Some(delay) = self.launch_delay {
                    tokio::time::sleep(delay).await;
                }

                let state = Arc::new(TokioMutex::new(MockCdpPageState::default()));
                let server_handle = spawn_mock_cdp_server(port, state).await?;
                let pid = u32::try_from(MOCK_PID_COUNTER.fetch_add(1, Ordering::SeqCst))
                    .unwrap_or(900_000_000);
                let proc_handle = MockManagedProcess {
                    pid,
                    cdp_endpoint: format!("http://127.0.0.1:{port}"),
                    terminated: Arc::new(AtomicBool::new(false)),
                    terminate_count: Arc::clone(&self.terminate_count),
                    second_exit_check: None,
                    server_handle: StdMutex::new(Some(server_handle)),
                };
                Ok(Box::new(proc_handle) as Box<dyn ManagedBrowserProcess>)
            })
        }
    }

    #[derive(Debug)]
    struct FailingActionAuditSink {
        failing_action: &'static str,
    }

    impl AuditSink for FailingActionAuditSink {
        fn record<'life0, 'life1, 'async_trait>(
            &'life0 self,
            event: &'life1 AuditRecord,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<(), SahasraError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let matches_action = event.action == self.failing_action;
            Box::pin(async move {
                if matches_action {
                    Err(SahasraError::Internal(format!(
                        "simulated audit sink failure on `{}`",
                        self.failing_action
                    )))
                } else {
                    Ok(())
                }
            })
        }
    }

    fn test_config_with_stub_chromium(
        max_concurrent_hands: usize,
        max_ram_mb: u64,
    ) -> Result<GlobalConfig, Box<dyn std::error::Error>> {
        let stub_bin = std::env::current_exe()?;
        Ok(GlobalConfig {
            chromium_bin: Some(stub_bin.to_string_lossy().into_owned()),
            max_concurrent_hands,
            max_ram_mb,
            ..GlobalConfig::default()
        })
    }

    fn create_req(name: &str, url: Option<&str>) -> CreateHandRequest {
        CreateHandRequest {
            name: name.to_owned(),
            enclave: "default".to_owned(),
            url: url.map(ToOwned::to_owned),
            engine_mode: EngineMode::Full,
            engine: None,
            interaction_mode: InteractionMode::Headless,
        }
    }

    fn assert_race_takeover_outcome(
        iter: usize,
        res: SahasraResult<TakeoverResponse>,
    ) -> TestResult {
        match res {
            Ok(resp) => {
                assert_eq!(resp.state, HandState::Paused);
                assert!(resp.takeover_token.starts_with("tk_"));
                Ok(())
            }
            Err(
                SahasraError::HandNotFound(_)
                | SahasraError::InvalidStateTransition {
                    from: HandState::Closed,
                    ..
                },
            ) => Ok(()),
            Err(unexpected) => Err(format!(
                "unexpected takeover error during race iteration {iter}: {unexpected}"
            )
            .into()),
        }
    }

    fn assert_race_nav_outcome(iter: usize, res: SahasraResult<NavigateResponse>) -> TestResult {
        match res {
            Ok(_)
            | Err(
                SahasraError::HandNotFound(_)
                | SahasraError::InvalidStateTransition { .. }
                | SahasraError::ProtocolError(_),
            ) => Ok(()),
            Err(unexpected) => Err(format!(
                "unexpected navigate error during race iteration {iter}: {unexpected}"
            )
            .into()),
        }
    }

    async fn run_takeover_delete_race_iteration(
        backend: &Arc<LiveChromiumBackend>,
        iter: usize,
    ) -> TestResult {
        let summary = backend
            .create_hand(create_req(
                &format!("race-{iter}"),
                Some("https://example.com/start"),
            ))
            .await?;
        let hand_id = summary.hand_id;

        let include_history_nav = iter.is_multiple_of(4);
        if include_history_nav {
            let _ = backend
                .navigate(
                    &hand_id,
                    NavigateRequest {
                        action: NavigateAction::Goto,
                        url: Some("https://example.com/next".to_owned()),
                    },
                )
                .await?;
        }

        let start_gate = Arc::new(tokio::sync::Barrier::new(if include_history_nav {
            3
        } else {
            2
        }));

        let takeover_task = {
            let b = Arc::clone(backend);
            let id = hand_id.clone();
            let gate = Arc::clone(&start_gate);
            tokio::spawn(async move {
                let _ = gate.wait().await;
                b.takeover(
                    &id,
                    TakeoverRequest {
                        reason: Some("concurrent stress".to_owned()),
                    },
                )
                .await
            })
        };

        let delete_task = {
            let b = Arc::clone(backend);
            let id = hand_id.clone();
            let gate = Arc::clone(&start_gate);
            tokio::spawn(async move {
                let _ = gate.wait().await;
                b.delete_hand(&id).await
            })
        };

        let nav_task = include_history_nav.then(|| {
            let b = Arc::clone(backend);
            let id = hand_id.clone();
            let gate = Arc::clone(&start_gate);
            tokio::spawn(async move {
                let _ = gate.wait().await;
                b.navigate(
                    &id,
                    NavigateRequest {
                        action: NavigateAction::Back,
                        url: None,
                    },
                )
                .await
            })
        });

        let (takeover_res, delete_res) = tokio::join!(takeover_task, delete_task);
        if let Some(task) = nav_task {
            assert_race_nav_outcome(iter, task.await?)?;
        }

        let deleted = delete_res??;
        assert_eq!(deleted.state, HandState::Closed);
        assert_race_takeover_outcome(iter, takeover_res?)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_takeover_and_delete_hand_never_deadlocks() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(8, 4096)?;
        let launcher = Arc::new(MockCdpLauncher::new());
        let backend = Arc::new(
            LiveChromiumBackend::new(cfg, "/tmp/live-deadlock-test.sock")
                .with_enclaves_dir(tmp.path().join("enclaves"))
                .with_launcher(launcher),
        );

        let stress = async {
            for iter in 0..40_usize {
                run_takeover_delete_race_iteration(&backend, iter).await?;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        };

        tokio::time::timeout(Duration::from_secs(15), stress)
            .await
            .map_err(|_| "deadlock detected: concurrent takeover/delete_hand timed out")??;

        assert!(backend.store.read().await.hands.is_empty());
        assert!(
            backend
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_create_hand_respects_max_concurrent_hands_without_toctou() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(1, 4096)?;
        let launcher =
            Arc::new(MockCdpLauncher::new().with_launch_delay(Duration::from_millis(80)));
        let backend = Arc::new(
            LiveChromiumBackend::new(cfg, "/tmp/live-capacity-race.sock")
                .with_enclaves_dir(tmp.path().join("enclaves"))
                .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>),
        );

        let callers = 6_usize;
        let gate = Arc::new(tokio::sync::Barrier::new(callers));
        let mut tasks = Vec::with_capacity(callers);
        for idx in 0..callers {
            let b = Arc::clone(&backend);
            let g = Arc::clone(&gate);
            tasks.push(tokio::spawn(async move {
                let _ = g.wait().await;
                b.create_hand(create_req(&format!("worker-{idx}"), None))
                    .await
            }));
        }

        let mut successes = 0_usize;
        let mut budget_errors = 0_usize;
        for task in tasks {
            match task.await? {
                Ok(_) => successes += 1,
                Err(err) => {
                    assert_eq!(err.code(), ErrorCode::RamBudgetExceeded);
                    budget_errors += 1;
                }
            }
        }

        assert_eq!(successes, 1, "exactly one concurrent create_hand must win");
        assert_eq!(budget_errors, callers - 1);
        assert_eq!(launcher.launch_count(), 1);
        assert_eq!(backend.store.read().await.hands.len(), 1);
        assert_eq!(backend.in_flight_creates.load(Ordering::SeqCst), 0);

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn register_launched_hand_recheck_cleans_up_when_capacity_exceeded() -> TestResult {
        let tmp = tempfile::tempdir()?;
        // Allow 2 concurrent admissions while RAM is 0, but set max_ram_mb == single Full estimate
        // (160 MiB) so once the first hand registers with rss_mb >= 1, the second hand exceeds the
        // budget on the register_launched_hand re-check and must be cleaned up.
        let cfg = test_config_with_stub_chromium(2, FULL_ENGINE_ESTIMATED_RAM_MB)?;
        let launch_barrier = Arc::new(tokio::sync::Barrier::new(2));
        let launcher = Arc::new(MockCdpLauncher::new().with_launch_barrier(launch_barrier));
        let backend = Arc::new(
            LiveChromiumBackend::new(cfg, "/tmp/live-register-recheck.sock")
                .with_enclaves_dir(tmp.path().join("enclaves"))
                .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>),
        );

        let b1 = Arc::clone(&backend);
        let b2 = Arc::clone(&backend);
        let t1 = tokio::spawn(async move { b1.create_hand(create_req("first", None)).await });
        let t2 = tokio::spawn(async move { b2.create_hand(create_req("second", None)).await });

        let (r1, r2) = tokio::join!(t1, t2);
        let outcomes = [r1?, r2?];
        let mut successes = 0_usize;
        let mut rejected = 0_usize;
        for outcome in outcomes {
            match outcome {
                Ok(_) => successes += 1,
                Err(err) => {
                    assert_eq!(
                        err.code(),
                        ErrorCode::RamBudgetExceeded,
                        "expected RamBudgetExceeded, got: {err}"
                    );
                    rejected += 1;
                }
            }
        }

        assert_eq!(successes, 1);
        assert_eq!(rejected, 1);
        assert_eq!(launcher.launch_count(), 2);
        assert_eq!(
            launcher.terminate_count(),
            1,
            "rejected launch must terminate its spawned process"
        );
        assert_eq!(backend.store.read().await.hands.len(), 1);
        assert_eq!(backend.in_flight_creates.load(Ordering::SeqCst), 0);

        let dirs = launcher.profile_dirs();
        assert_eq!(dirs.len(), 2);
        let deleted_dirs = dirs.iter().filter(|dir| !dir.exists()).count();
        assert_eq!(
            deleted_dirs, 1,
            "rejected launch must delete its isolated profile directory"
        );

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_wakes_recheck_capacity_before_publishing() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(2, FULL_ENGINE_ESTIMATED_RAM_MB)?;
        let backend = LiveChromiumBackend::in_memory_with_vault(cfg, "/tmp/live-wake-budget.sock")
            .await?
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(Arc::new(MockCdpLauncher::new()));
        let mut ids = Vec::new();
        for name in ["first", "second"] {
            let h = backend.create_hand(create_req(name, None)).await?;
            backend
                .hibernate_hand(&h.hand_id, HibernateRequest { reason: None })
                .await?;
            ids.push(h.hand_id);
        }

        // Neither browser can finish launching until both restores have
        // passed the initial budget check with an empty live roster.
        let launcher = Arc::new(
            MockCdpLauncher::new().with_launch_barrier(Arc::new(tokio::sync::Barrier::new(2))),
        );
        let backend = backend.with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>);
        let (a, b) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(
                backend.resume(&ids[0], ResumeRequest::default()),
                backend.resume(&ids[1], ResumeRequest::default())
            )
        })
        .await?;
        let (running, sleeping, error) = match (a, b) {
            (Ok(_), Err(e)) => (&ids[0], &ids[1], e),
            (Err(e), Ok(_)) => (&ids[1], &ids[0], e),
            other => return Err(format!("expected one successful wake, got {other:?}").into()),
        };
        assert_eq!(error.code(), ErrorCode::RamBudgetExceeded);
        assert_eq!(backend.health().await?.active_hands, 1);
        assert_eq!(
            backend.get_hand(sleeping).await?.state,
            HandState::Hibernated
        );
        assert_eq!(backend.in_flight_creates.load(Ordering::SeqCst), 0);
        assert_eq!(launcher.terminate_count(), 1);
        assert_eq!(
            launcher
                .profile_dirs()
                .iter()
                .filter(|d| d.exists())
                .count(),
            1
        );

        // Rejection must leave the persisted checkpoint available for retry.
        backend.delete_hand(running).await?;
        let backend = backend.with_launcher(Arc::new(MockCdpLauncher::new()));
        let restored = backend.resume(sleeping, ResumeRequest::default()).await?;
        assert_eq!(restored.state, HandState::Running);
        assert!(restored.restored_from_checkpoint);
        backend.shutdown().await;
        Ok(())
    }

    async fn assert_navigation_invalidates_handle(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
        action: NavigateAction,
        expected_url: &str,
    ) -> TestResult {
        let snap_before = backend
            .snapshot(hand_id, SnapshotRequest::default())
            .await?;
        let stale_handle = snap_before
            .nodes
            .first()
            .ok_or("expected button node before navigation")?
            .handle
            .clone();

        let nav = backend
            .navigate(hand_id, NavigateRequest { action, url: None })
            .await?;
        assert_eq!(nav.url, expected_url);

        let Err(err) = backend
            .act(
                hand_id,
                ActRequest {
                    actions: vec![ActKind::Click {
                        handle: stale_handle,
                    }],
                },
            )
            .await
        else {
            return Err(format!(
                "expected prior handle to be invalidated after `{}`",
                navigate_action_label(action)
            )
            .into());
        };
        assert!(
            err.to_string()
                .contains(sahasra_proto::STALE_ELEMENT_REF_CODE),
            "expected STALE_ELEMENT_REF after `{}`, got: {err}",
            navigate_action_label(action)
        );

        let snap_after = backend
            .snapshot(hand_id, SnapshotRequest::default())
            .await?;
        let fresh_handle = snap_after
            .nodes
            .first()
            .ok_or("expected button node after navigation")?
            .handle
            .clone();
        let act_ok = backend
            .act(
                hand_id,
                ActRequest {
                    actions: vec![ActKind::Click {
                        handle: fresh_handle,
                    }],
                },
            )
            .await?;
        assert_eq!(act_ok.applied, 1);
        Ok(())
    }

    #[tokio::test]
    async fn chromium_batch_reads_page_metadata_once_after_all_steps() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(2, 4096)?;
        let backend = LiveChromiumBackend::new(cfg, "/tmp/live-batch-metadata.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(Arc::new(MockCdpLauncher::new()));
        let hand = backend
            .create_hand(create_req("batch", Some("https://example.com/start")))
            .await?;
        let id = hand.hand_id;
        let snapshot = backend.snapshot(&id, SnapshotRequest::default()).await?;
        let reads = || ActKind::Eval {
            expression: "window.metadataReads".to_owned(),
        };
        let response = backend
            .act(
                &id,
                ActRequest {
                    actions: vec![
                        reads(),
                        ActKind::Eval {
                            expression: "window.updatePage()".to_owned(),
                        },
                        reads(),
                    ],
                },
            )
            .await?;
        let summary = backend.get_hand(&id).await?;
        let after = backend
            .act(
                &id,
                ActRequest {
                    actions: vec![reads()],
                },
            )
            .await?;
        backend.shutdown().await;
        let before = response
            .eval_results
            .first()
            .and_then(Value::as_u64)
            .ok_or("missing read count")?;
        assert_eq!(response.applied, 3);
        assert_eq!(
            response.eval_results,
            vec![json!(before), json!("updated"), json!(before)]
        );
        assert_eq!(after.eval_results, vec![json!(before + 1)]);
        assert_eq!(response.snapshot_rev, snapshot.rev);
        assert_eq!(response.url, "https://example.com/updated");
        assert_eq!(summary.url.as_deref(), Some(response.url.as_str()));
        assert_eq!(summary.title.as_deref(), Some("Updated"));
        Ok(())
    }

    #[tokio::test]
    async fn chromium_batch_retries_individual_reads_on_incomplete_metadata() -> TestResult {
        let state = Arc::new(TokioMutex::new(MockCdpPageState::default()));
        let port = allocate_ephemeral_port()?;
        let server = spawn_mock_cdp_server(port, Arc::clone(&state)).await?;
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/mock");
        let driver = LiveHandDriver::Chromium(Arc::new(ChromiumCdpDriver::connect(ws_url).await?));
        for (i, reply) in [
            json!({"result": {"value": "legacy"}}),
            json!({"result": {"value": {"u": "", "t": "stale"}}}),
            json!({"result": {"value": {"u": "about:blank"}}}),
            json!({"exceptionDetails": {"text": "Execution context destroyed"}}),
        ]
        .into_iter()
        .enumerate()
        {
            let url = format!("https://example.com/next/{i}");
            let title = format!("Next {i}");
            let before = {
                let mut page = state.lock().await;
                page.history[0] = (1, url.clone(), title.clone());
                page.next_metadata = Some(reply);
                page.metadata_reads
            };
            assert_eq!(driver.action_metadata().await, (url, title));
            assert_eq!(state.lock().await.metadata_reads, before + 3);
        }
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn navigate_reload_back_and_forward_invalidate_snapshot_handles() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(4, 4096)?;
        let launcher = Arc::new(MockCdpLauncher::new());
        let backend = LiveChromiumBackend::new(cfg, "/tmp/live-nav-invalidate.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(launcher);

        let created = backend
            .create_hand(create_req("nav-hand", Some("https://example.com/page1")))
            .await?;
        let hand_id = created.hand_id;

        let _ = backend
            .navigate(
                &hand_id,
                NavigateRequest {
                    action: NavigateAction::Goto,
                    url: Some("https://example.com/page2".to_owned()),
                },
            )
            .await?;

        let snap1 = backend
            .snapshot(&hand_id, SnapshotRequest::default())
            .await?;
        let handle1 = snap1
            .nodes
            .first()
            .ok_or("expected button node in snapshot 1")?
            .handle
            .clone();
        let _ = backend
            .act(
                &hand_id,
                ActRequest {
                    actions: vec![ActKind::Click { handle: handle1 }],
                },
            )
            .await?;

        for (action, expected_url) in [
            (NavigateAction::Reload, "https://example.com/page2"),
            (NavigateAction::Back, "https://example.com/page1"),
            (NavigateAction::Forward, "https://example.com/page2"),
        ] {
            assert_navigation_invalidates_handle(&backend, &hand_id, action, expected_url).await?;
        }

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn create_hand_rolls_back_and_terminates_process_when_finalize_audit_fails() -> TestResult
    {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(4, 4096)?;
        let launcher = Arc::new(MockCdpLauncher::new());
        let failing_sink: Arc<dyn AuditSink> = Arc::new(FailingActionAuditSink {
            failing_action: "hand.create",
        });
        let backend = LiveChromiumBackend::new(cfg, "/tmp/live-finalize-rollback.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>)
            .with_audit_sink(failing_sink);

        let Err(err) = backend
            .create_hand(create_req("rollback-hand", Some("https://example.com")))
            .await
        else {
            return Err("expected create_hand to fail when hand.create audit fails".into());
        };
        assert!(
            err.to_string()
                .contains("simulated audit sink failure on `hand.create`"),
            "unexpected error: {err}"
        );

        assert!(backend.store.read().await.hands.is_empty());
        assert!(
            backend
                .cleanup_registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        assert_eq!(backend.in_flight_creates.load(Ordering::SeqCst), 0);
        assert_eq!(launcher.launch_count(), 1);
        assert_eq!(
            launcher.terminate_count(),
            1,
            "terminate must be called on spawned process during rollback"
        );

        let dirs = launcher.profile_dirs();
        assert_eq!(dirs.len(), 1);
        assert!(
            !dirs[0].exists(),
            "profile directory `{}` must be deleted during rollback",
            dirs[0].display()
        );

        backend.shutdown().await;
        Ok(())
    }

    async fn seed_mock_hand_storage(backend: &LiveChromiumBackend, hand_id: &HandId) -> TestResult {
        let entry = backend.get_hand_entry(hand_id).await?;
        let driver = entry.current_driver().await?;
        driver
            .import_storage(&StorageSnapshot {
                url: String::new(),
                cookies: vec![CookieRecord {
                    name: "auth".to_owned(),
                    value: "v1".to_owned(),
                    domain: "example.com".to_owned(),
                    path: "/".to_owned(),
                    secure: true,
                    http_only: false,
                    same_site: Some("Lax".to_owned()),
                    expires: None,
                }],
                local_storage: BTreeMap::from([("k1".to_owned(), "v1".to_owned())]),
            })
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_hibernate_resume_and_migrate_lifecycle() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let cfg = test_config_with_stub_chromium(1, 4096)?;
        let launcher = Arc::new(MockCdpLauncher::new());
        let backend = LiveChromiumBackend::in_memory_with_vault(cfg, "/tmp/live-p456.sock")
            .await?
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>);

        let created = backend
            .create_hand(CreateHandRequest {
                name: "eco-live".to_owned(),
                enclave: "default".to_owned(),
                url: Some("data:text/html,<title>Session</title><h1>Session</h1>".to_owned()),
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        let hand_id = created.hand_id;
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(launcher.launch_count(), 0);
        seed_mock_hand_storage(&backend, &hand_id).await?;

        let report = backend
            .migrate_hand(
                &hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Full,
                    target_engine: None,
                    reason: Some("need takeover".to_owned()),
                },
            )
            .await?;
        assert_eq!(report.from_mode, EngineMode::Eco);
        assert_eq!(report.to_mode, EngineMode::Full);
        assert_eq!(report.to_engine, BrowserEngine::Chromium);
        assert!(report.url_preserved);
        assert_eq!(report.cookies_migrated, 1);
        assert_eq!(report.local_storage_migrated, 1);
        assert!(!report.dom_state_preserved);
        assert_eq!(report.fallback_reason, None);
        assert_eq!(launcher.launch_count(), 1);
        assert_eq!(launcher.terminate_count(), 0);
        assert_ne!(backend.get_hand(&hand_id).await?.pid, created.pid);

        let hib = backend
            .hibernate_hand(
                &hand_id,
                HibernateRequest {
                    reason: Some("sleep".to_owned()),
                },
            )
            .await?;
        assert_eq!(hib.previous_state, HandState::Running);
        assert_eq!(hib.state, HandState::Hibernated);
        assert_eq!(hib.child_processes, 0);
        assert_eq!(hib.rss_mb, 0);
        assert!(hib.checkpoint_saved);
        assert_eq!(hib.cookies_saved, 1);
        assert_eq!(hib.local_storage_keys, 1);
        assert_eq!(launcher.terminate_count(), 1);
        assert_eq!(backend.health().await?.active_hands, 0);

        let nav_err = backend
            .navigate(
                &hand_id,
                NavigateRequest {
                    action: NavigateAction::Reload,
                    url: None,
                },
            )
            .await
            .err()
            .ok_or("expected hibernated navigate to fail")?;
        assert_eq!(nav_err.code(), ErrorCode::InvalidStateTransition);

        let woken = backend.resume(&hand_id, ResumeRequest::default()).await?;
        assert_eq!(woken.previous_state, HandState::Hibernated);
        assert_eq!(woken.state, HandState::Running);
        assert!(woken.restored_from_checkpoint);
        assert_eq!(woken.cookies_restored, 1);
        assert_eq!(woken.local_storage_restored, 1);
        assert_eq!(launcher.launch_count(), 2);
        assert_eq!(backend.health().await?.active_hands, 1);

        let shutdown = backend
            .request_shutdown(ShutdownRequest {
                reason: Some("complete".to_owned()),
                force: false,
            })
            .await?;
        assert!(shutdown.shutting_down);
        assert_eq!(shutdown.closed_hands, 1);
        assert_eq!(launcher.terminate_count(), 2);
        assert_eq!(backend.health().await?.active_hands, 0);
        Ok(())
    }

    #[test]
    fn parses_macos_footprint_bytes_linux_pss_and_shared_host_distribution() {
        let mac_sample = r"
======================================================================
Google Chrome [50701]: 64-bit    Footprint: 62914560 B (16384 bytes per page)
======================================================================

Auxiliary data:
    phys_footprint: 62914560 B
    phys_footprint_peak: 64000000 B

Google Chrome Helper (Renderer) [50713]: 64-bit    Footprint: 28311552 B (16384 bytes per page)
Auxiliary data:
    phys_footprint: 28311552 B
";
        let parsed = parse_macos_footprint_bytes(mac_sample);
        assert_eq!(parsed.get(&50_701), Some(&62_914_560));
        assert_eq!(parsed.get(&50_713), Some(&28_311_552));

        let linux_smaps = "\
558e12000000-7ffd00000000 ---p 00000000 00:00 0                          [rollup]
Rss:              198400 kB
Pss:               45120 kB
Shared_Clean:     140000 kB
";
        assert_eq!(parse_linux_smaps_rollup_pss_kib(linux_smaps), Some(45_120));
        assert_eq!(parse_linux_smaps_rollup_pss_kib("Rss: 100 kB\n"), None);

        // Sum of distributed shares equals exact host footprint without double counting.
        let shares: Vec<u64> = (0..3)
            .map(|slot| distribute_shared_rss_mb(200, 3, slot))
            .collect();
        assert_eq!(shares, vec![67, 67, 66]);
        assert_eq!(shares.iter().sum::<u64>(), 200);
        assert_eq!(distribute_shared_rss_mb(192, 1, 0), 192);
    }

    async fn mock_pooled_host(
        profile_dir: PathBuf,
        pid: u32,
        active_hands: usize,
        second_exit_check: Option<Arc<MockExitCheckGate>>,
    ) -> Result<(Arc<SharedChromiumHost>, Arc<MockManagedProcess>), Box<dyn std::error::Error>>
    {
        std::fs::create_dir_all(&profile_dir)?;

        let state = Arc::new(TokioMutex::new(MockCdpPageState::default()));
        let port = allocate_ephemeral_port()?;
        let server_handle = spawn_mock_cdp_server(port, state).await?;
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/mock");
        let browser_cdp = Arc::new(CdpClient::connect(&ws_url).await?);

        let process = Arc::new(MockManagedProcess {
            pid,
            cdp_endpoint: ws_url,
            terminated: Arc::new(AtomicBool::new(false)),
            terminate_count: Arc::new(AtomicUsize::new(0)),
            second_exit_check,
            server_handle: StdMutex::new(Some(server_handle)),
        });

        let host = Arc::new(SharedChromiumHost {
            host_key: ("default".to_owned(), EngineMode::Full),
            pid,
            debug_port: port,
            profile_dir,
            browser_cdp,
            process: Arc::clone(&process) as Arc<dyn ManagedBrowserProcess>,
            active_hands: AtomicUsize::new(active_hands),
        });
        Ok((host, process))
    }

    #[tokio::test]
    async fn pooled_launches_overlap_across_keys_and_coalesce_per_key() -> TestResult {
        let temp = tempfile::tempdir()?;
        // Progress requires all three distinct launches to be in flight. The
        // fourth request shares a key and must not attempt another launch.
        let launcher = Arc::new(
            MockCdpLauncher::new().with_launch_barrier(Arc::new(tokio::sync::Barrier::new(3))),
        );
        let backend = LiveChromiumBackend::new(
            test_config_with_stub_chromium(8, 4096)?,
            "/tmp/pool-launch-test.sock",
        )
        .with_enclaves_dir(temp.path().join("enclaves"))
        .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>);
        let allocate =
            |enclave, mode| Box::pin(backend.allocate_pooled_context_and_target(enclave, mode));
        let (a, b, c, d) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(
                allocate("a", EngineMode::Full),
                allocate("a", EngineMode::Full),
                allocate("b", EngineMode::Full),
                allocate("a", EngineMode::Eco),
            )
        })
        .await??;
        assert_eq!(launcher.launch_count(), 3);
        assert!(Arc::ptr_eq(&a.0, &b.0));
        assert_ne!(a.1, b.1);
        assert_ne!(a.2, b.2);
        assert_ne!(a.3, b.3);
        assert_eq!(a.0.active_hands.load(Ordering::SeqCst), 2);
        assert!(!Arc::ptr_eq(&a.0, &c.0));
        assert!(!Arc::ptr_eq(&a.0, &d.0));
        let pool = &backend.chromium_pool;
        tokio::join!(
            release_pooled_browser_context(pool, &a.0, &a.1, &a.2, false),
            release_pooled_browser_context(pool, &b.0, &b.1, &b.2, false),
            release_pooled_browser_context(pool, &c.0, &c.1, &c.2, false),
            release_pooled_browser_context(pool, &d.0, &d.1, &d.2, false),
        );
        assert_eq!(launcher.terminate_count(), 3);
        assert!(launcher.profile_dirs().iter().all(|dir| !dir.exists()));
        assert!(pool.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn pooled_rollback_retires_bad_host_without_killing_existing_hands() -> TestResult {
        let temp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(
            test_config_with_stub_chromium(8, 4096)?,
            "/tmp/pool-rollback-test.sock",
        )
        .with_enclaves_dir(temp.path().join("enclaves"))
        .with_launcher(Arc::new(MockCdpLauncher::new()));
        let pool = &backend.chromium_pool;
        let (old, process) = mock_pooled_host(temp.path().join("old"), 99_001, 1, None).await?;
        {
            let slot = pool.slot(&old.host_key);
            let mut cached = slot.lock().await;
            *cached = Some(Arc::clone(&old));
            backend
                .rollback_pooled_context(&mut cached, &old, Some("bad"))
                .await;
            assert!(cached.is_none());
            assert_eq!(process.terminate_count.load(Ordering::SeqCst), 0);
        }
        assert!(pool.is_empty());
        let (new, new_process) = mock_pooled_host(temp.path().join("new"), 99_002, 0, None).await?;
        *pool.slot(&new.host_key).lock().await = Some(Arc::clone(&new));
        release_pooled_browser_context(pool, &old, "old", "old", false).await;
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 1);
        {
            let slot = pool.slot(&new.host_key);
            let mut cached = slot.lock().await;
            assert!(cached.as_ref().is_some_and(|host| Arc::ptr_eq(host, &new)));
            backend
                .rollback_pooled_context(&mut cached, &new, None)
                .await;
        }
        assert_eq!(new_process.terminate_count.load(Ordering::SeqCst), 1);
        assert!(!old.profile_dir.exists() && !new.profile_dir.exists());
        assert!(pool.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn pooled_shutdown_waits_for_inflight_slot_and_ignores_late_release() -> TestResult {
        let temp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(
            test_config_with_stub_chromium(8, 4096)?,
            "/tmp/pool-shutdown-test.sock",
        )
        .with_enclaves_dir(temp.path().join("enclaves"))
        .with_launcher(Arc::new(MockCdpLauncher::new()));
        let pool = &backend.chromium_pool;
        let (host, process) =
            mock_pooled_host(temp.path().join("inflight"), 99_001, 1, None).await?;
        let slot = pool.slot(&host.host_key);
        let mut cached = slot.lock().await;
        let shutdown = backend.shutdown();
        tokio::pin!(shutdown);
        assert!(futures_util::poll!(&mut shutdown).is_pending());
        assert!(backend.shutting_down.load(Ordering::SeqCst));
        *cached = Some(Arc::clone(&host));
        drop(cached);
        drop(slot);
        tokio::time::timeout(Duration::from_secs(5), shutdown).await?;
        release_pooled_browser_context(pool, &host, "ctx", "target", false).await;
        assert_eq!(host.active_hands.load(Ordering::SeqCst), 0);
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 1);
        assert!(!host.profile_dir.exists());
        assert!(
            backend
                .allocate_pooled_context_and_target("default", EngineMode::Full)
                .await
                .is_err()
        );
        assert!(pool.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn pooled_last_release_keeps_host_acquired_under_slot_lock() -> TestResult {
        let temp = tempfile::tempdir()?;
        let gate = Arc::new(MockExitCheckGate::default());
        let (host, process) = mock_pooled_host(
            temp.path().join("pooled-profile"),
            99_001,
            1,
            Some(Arc::clone(&gate)),
        )
        .await?;
        let pool = ChromiumHostPool::default();
        let slot = pool.slot(&host.host_key);
        let mut acquisition = slot.lock().await;
        *acquisition = Some(Arc::clone(&host));

        let release = release_pooled_browser_context(&pool, &host, "ctx-1", "tgt-1", false);
        tokio::pin!(release);
        // The acquisition commits its reference before the blocked release can
        // decide whether this was the last Hand on the host.
        assert!(futures_util::poll!(&mut release).is_pending());
        let reused = acquisition.as_ref().ok_or("missing pool host")?;
        assert_eq!(reused.active_hands.fetch_add(1, Ordering::SeqCst), 1);
        drop(acquisition);
        tokio::select! {
            () = gate.entered.notified() => {}
            () = &mut release => return Err("release skipped its post-close liveness check".into()),
            () = tokio::time::sleep(Duration::from_secs(5)) => {
                return Err("release did not reach its post-close liveness check".into());
            }
        }

        // A second acquisition of this key waits, but unrelated keys proceed.
        let contender = pool.slot(&host.host_key);
        assert!(futures_util::poll!(Box::pin(contender.lock())).is_pending());
        drop(contender);
        for key in [
            ("other".to_owned(), EngineMode::Full),
            ("default".to_owned(), EngineMode::Eco),
        ] {
            let other = pool.slot(&key);
            assert!(futures_util::poll!(Box::pin(other.lock())).is_ready());
        }
        gate.resume.notify_one();
        release.await;

        assert_eq!(host.active_hands.load(Ordering::SeqCst), 1);
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 0);
        assert!(host.is_alive().await);
        assert!(host.profile_dir.exists());
        assert!(
            slot.lock()
                .await
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, &host))
        );
        drop(slot);

        release_pooled_browser_context(&pool, &host, "ctx-2", "tgt-2", false).await;
        assert!(pool.is_empty());
        assert_eq!(host.active_hands.load(Ordering::SeqCst), 0);
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 1);
        assert!(!host.profile_dir.exists());
        Ok(())
    }

    #[tokio::test]
    async fn dead_pooled_chromium_host_evicts_cleanly_without_refcount_leak() -> TestResult {
        let temp = tempfile::tempdir()?;
        let (host, process) =
            mock_pooled_host(temp.path().join("pooled-profile"), 99_001, 2, None).await?;
        let host_key = &host.host_key;
        let pool = ChromiumHostPool::default();
        *pool.slot(host_key).lock().await = Some(Arc::clone(&host));

        // Simulate unexpected Chromium host process crash while 2 Hands hold contexts.
        process.terminated.store(true, Ordering::SeqCst);
        assert!(!host.is_alive().await);

        // First Hand releases: dead host must be immediately evicted from pool so no new Hand
        // acquires it, while refcount cleanly drops 2 -> 1 without underflow.
        release_pooled_browser_context(&pool, &host, "ctx-1", "tgt-1", false).await;
        assert!(pool.is_empty());
        assert_eq!(host.active_hands.load(Ordering::SeqCst), 1);

        let (replacement, _) =
            mock_pooled_host(temp.path().join("replacement-profile"), 99_002, 1, None).await?;
        *pool.slot(host_key).lock().await = Some(Arc::clone(&replacement));

        // Second (last) Hand releases: even though host was already evicted from pool earlier,
        // active_hands drops 1 -> 0 and shutdown_host MUST run to terminate & remove profile_dir.
        release_pooled_browser_context(&pool, &host, "ctx-2", "tgt-2", false).await;
        assert_eq!(host.active_hands.load(Ordering::SeqCst), 0);
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 1);
        assert!(!host.profile_dir.exists());
        assert!(
            pool.slot(host_key)
                .lock()
                .await
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &replacement))
        );

        // An extra release must neither underflow nor take ownership of shutdown again.
        release_pooled_browser_context(&pool, &host, "ctx-extra", "tgt-extra", false).await;
        assert_eq!(host.active_hands.load(Ordering::SeqCst), 0);
        assert_eq!(process.terminate_count.load(Ordering::SeqCst), 1);

        release_pooled_browser_context(&pool, &replacement, "ctx-new", "tgt-new", false).await;
        Ok(())
    }

    #[cfg(unix)]
    const MINIMAL_MOLI_CDP_SCRIPT: &str = r#"#!/usr/bin/env python3
import base64
import hashlib
import json
import os
import re
import signal
import socket
import struct
import sys
import threading

signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
signal.signal(signal.SIGINT, lambda *_: os._exit(0))

port = 0
for arg in sys.argv[1:]:
    if arg.startswith("--remote-debugging-port="):
        port = int(arg.split("=", 1)[1])

state = {
    "url": "about:blank",
    "title": "Blank",
    "cookies": [],
    "local_storage": {},
}
lock = threading.Lock()

def recv_exact(conn, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError()
        buf.extend(chunk)
    return bytes(buf)

def send_ws_text(conn, write_lock, text):
    data = text.encode("utf-8")
    n = len(data)
    if n < 126:
        hdr = bytes([0x81, n])
    elif n < 65536:
        hdr = struct.pack("!BBH", 0x81, 126, n)
    else:
        hdr = struct.pack("!BBQ", 0x81, 127, n)
    with write_lock:
        conn.sendall(hdr + data)

def handle_rpc(method, params):
    with lock:
        if method in ("Page.enable", "DOM.enable", "Accessibility.enable", "Runtime.enable", "Network.enable", "Browser.close"):
            return {}
        if method == "Page.navigate":
            url = params.get("url", "about:blank")
            state["url"] = url
            state["title"] = f"Title for {url}"
            return {"frameId": "F1", "loaderId": "L1"}
        if method == "Network.getCookies":
            return {"cookies": state["cookies"]}
        if method == "Network.setCookies":
            for c in params.get("cookies", []):
                state["cookies"].append(c)
            return {}
        if method == "Runtime.evaluate":
            expr = params.get("expression", "")
            if expr == "window.location.href":
                return {"result": {"value": state["url"]}}
            if expr == "document.title":
                return {"result": {"value": state["title"]}}
            if "Object.entries(window.localStorage)" in expr:
                return {"result": {"value": json.dumps(state["local_storage"])}}
            m = re.match(r"^\(\(\) => \{ const entries = (.+); for \(", expr)
            if m:
                state["local_storage"].update(json.loads(m.group(1)))
                return {"result": {"value": True}}
            return {"result": {"value": "ok"}}
        return {}

def serve_conn(conn):
    try:
        raw = b""
        while b"\r\n\r\n" not in raw:
            chunk = conn.recv(4096)
            if not chunk:
                return
            raw += chunk
        head = raw.split(b"\r\n\r\n", 1)[0].decode("utf-8", "replace")
        lines = head.split("\r\n")
        path = lines[0].split(" ")[1] if len(lines[0].split(" ")) >= 2 else "/"
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()
        if headers.get("upgrade", "").lower() == "websocket":
            key = headers.get("sec-websocket-key", "")
            acc = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            conn.sendall(
                f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {acc}\r\n\r\n".encode()
            )
            wlock = threading.Lock()
            while True:
                b1, b2 = recv_exact(conn, 2)
                opcode = b1 & 0x0F
                masked = (b2 & 0x80) != 0
                length = b2 & 0x7F
                if length == 126:
                    length = struct.unpack("!H", recv_exact(conn, 2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", recv_exact(conn, 8))[0]
                mask = recv_exact(conn, 4) if masked else b""
                payload = bytearray(recv_exact(conn, length))
                if masked:
                    for i in range(length):
                        payload[i] ^= mask[i % 4]
                if opcode == 0x8:
                    break
                if opcode == 0x9:
                    with wlock:
                        conn.sendall(bytes([0x8A, 0]))
                    continue
                if opcode == 0x1:
                    req = json.loads(payload.decode("utf-8"))
                    if "id" in req:
                        res = handle_rpc(req.get("method", ""), req.get("params", {}))
                        send_ws_text(conn, wlock, json.dumps({"id": req["id"], "result": res}))
        else:
            ws_url = f"ws://127.0.0.1:{port}/devtools/page/1"
            if path.startswith("/json/version"):
                body = json.dumps({"Browser": "MockMoli/1.0", "webSocketDebuggerUrl": ws_url}).encode()
            else:
                body = json.dumps([{"id": "1", "type": "page", "url": state["url"], "webSocketDebuggerUrl": ws_url}]).encode()
            conn.sendall(
                f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode() + body
            )
    except Exception:
        pass
    finally:
        conn.close()

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port))
srv.listen(16)
while True:
    c, _ = srv.accept()
    threading.Thread(target=serve_conn, args=(c,), daemon=True).start()
"#;

    #[cfg(unix)]
    fn write_minimal_moli_cdp_script(dir: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;

        let script_path = dir.join("mock-moli-cdp");
        std::fs::write(&script_path, MINIMAL_MOLI_CDP_SCRIPT)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
        Ok(script_path)
    }

    #[cfg(unix)]
    fn unix_pid_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(unix)]
    async fn wait_unix_pid_exit(pid: u32, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if !unix_pid_alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[cfg(unix)]
    fn python_available_for_moli_fixture() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn external_eco_moli_migrates_to_and_from_full_chromium_with_storage_and_exit()
    -> TestResult {
        if !python_available_for_moli_fixture() {
            return Ok(());
        }

        let tmp = tempfile::tempdir()?;
        let moli_bin = write_minimal_moli_cdp_script(tmp.path())?;
        let cfg = test_config_with_stub_chromium(4, 4096)?;
        let launcher = Arc::new(MockCdpLauncher::new());
        let backend = LiveChromiumBackend::in_memory_with_vault(cfg, "/tmp/live-ext-mig.sock")
            .await?
            .with_enclaves_dir(tmp.path().join("enclaves"))
            .with_launcher(Arc::clone(&launcher) as Arc<dyn ProcessLauncher>)
            .with_eco_binary_override(BrowserEngine::Moli, moli_bin);

        let mut eco_enclave = EnclaveConfig::default_for("eco-moli");
        eco_enclave.engine.engine_mode = EngineMode::Eco;
        eco_enclave.engine.driver = BrowserEngine::Moli;
        backend.register_enclave(eco_enclave).await?;

        let created = backend
            .create_hand(CreateHandRequest {
                name: "ext-moli".to_owned(),
                enclave: "eco-moli".to_owned(),
                url: Some("https://example.com/start".to_owned()),
                engine_mode: EngineMode::Eco,
                engine: None,
                interaction_mode: InteractionMode::Headless,
            })
            .await?;
        let hand_id = created.hand_id.clone();
        assert_eq!(created.engine_mode, EngineMode::Eco);
        assert_eq!(created.engine, BrowserEngine::Moli);
        let initial_pid = created.pid.ok_or("expected external Moli PID")?;
        assert!(unix_pid_alive(initial_pid));
        assert_eq!(launcher.launch_count(), 0);

        seed_mock_hand_storage(&backend, &hand_id).await?;

        let to_full = backend
            .migrate_hand(
                &hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Full,
                    target_engine: Some(BrowserEngine::Chromium),
                    reason: Some("upgrade to full".to_owned()),
                },
            )
            .await?;
        assert_eq!(to_full.from_mode, EngineMode::Eco);
        assert_eq!(to_full.from_engine, BrowserEngine::Moli);
        assert_eq!(to_full.to_mode, EngineMode::Full);
        assert_eq!(to_full.to_engine, BrowserEngine::Chromium);
        assert!(to_full.url_preserved);
        assert_eq!(to_full.cookies_migrated, 1);
        assert_eq!(to_full.local_storage_migrated, 1);
        assert_eq!(launcher.launch_count(), 1);
        assert!(wait_unix_pid_exit(initial_pid, Duration::from_secs(2)).await);

        let to_eco = backend
            .migrate_hand(
                &hand_id,
                MigrateRequest {
                    target_mode: EngineMode::Eco,
                    target_engine: Some(BrowserEngine::Moli),
                    reason: Some("downgrade back to moli".to_owned()),
                },
            )
            .await?;
        assert_eq!(to_eco.from_mode, EngineMode::Full);
        assert_eq!(to_eco.from_engine, BrowserEngine::Chromium);
        assert_eq!(to_eco.to_mode, EngineMode::Eco);
        assert_eq!(to_eco.to_engine, BrowserEngine::Moli);
        assert!(to_eco.url_preserved);
        assert_eq!(to_eco.cookies_migrated, 1);
        assert_eq!(to_eco.local_storage_migrated, 1);
        assert_eq!(launcher.terminate_count(), 1);

        let migrated_hand = backend.get_hand(&hand_id).await?;
        let new_moli_pid = migrated_hand.pid.ok_or("expected new Moli PID")?;
        assert_ne!(new_moli_pid, initial_pid);
        assert!(unix_pid_alive(new_moli_pid));

        let exported_cookies = backend.export_hand_cookies(&hand_id).await?;
        assert!(
            exported_cookies
                .iter()
                .any(|c| c.name == "auth" && c.value == "v1")
        );
        let storage = backend
            .get_hand_entry(&hand_id)
            .await?
            .current_driver()
            .await?
            .export_storage()
            .await?;
        assert_eq!(
            storage.local_storage.get("k1").map(String::as_str),
            Some("v1")
        );

        backend.shutdown().await;
        assert!(wait_unix_pid_exit(new_moli_pid, Duration::from_secs(2)).await);
        Ok(())
    }

    #[derive(Debug)]
    struct StubEvalBrowserDriver {
        url: StdMutex<String>,
        title: StdMutex<String>,
        rev: AtomicU64,
    }

    impl StubEvalBrowserDriver {
        fn new(url: &str, title: &str) -> Self {
            Self {
                url: StdMutex::new(url.to_owned()),
                title: StdMutex::new(title.to_owned()),
                rev: AtomicU64::new(1),
            }
        }
    }

    impl BrowserDriver for StubEvalBrowserDriver {
        fn capabilities(&self) -> DriverCapabilities {
            DriverCapabilities::chromium()
        }

        fn navigate<'life0, 'life1, 'async_trait>(
            &'life0 self,
            url: &'life1 str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<sahasra_proto::NavigationResult>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let target = url.to_owned();
            Box::pin(async move {
                *self.url.lock().unwrap_or_else(PoisonError::into_inner) = target.clone();
                let title = self
                    .title
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                Ok(sahasra_proto::NavigationResult {
                    url: target,
                    title,
                    ..sahasra_proto::NavigationResult::default()
                })
            })
        }

        fn current_url<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            let url = self
                .url
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Box::pin(async move { Ok(url) })
        }

        fn title<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            let title = self
                .title
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Box::pin(async move { Ok(title) })
        }

        fn snapshot<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            _req: &'life2 SnapshotRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<SnapshotResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            let hand_id = hand_id.clone();
            let rev = self.rev.load(Ordering::SeqCst);
            let url = self
                .url
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let title = self
                .title
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Box::pin(async move {
                Ok(SnapshotResponse {
                    hand_id,
                    mode: sahasra_core::SnapshotMode::Full,
                    rev,
                    changed: true,
                    url,
                    title,
                    nodes: Vec::new(),
                    removed_handles: Vec::new(),
                    text: String::new(),
                })
            })
        }

        fn act<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 ActRequest,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<ActResponse>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            let hand_id = hand_id.clone();
            let actions = req.actions.clone();
            let next_rev = self.rev.fetch_add(1, Ordering::SeqCst) + 1;
            let url = self
                .url
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Box::pin(async move {
                let mut eval_results = Vec::new();
                for action in &actions {
                    if let ActKind::Eval { expression } = action {
                        let val = match expression.as_str() {
                            "1 + 1" => json!(2),
                            "document.title" => json!("Eval Fixture"),
                            other => json!({ "echo": other }),
                        };
                        eval_results.push(val);
                    }
                }
                Ok(ActResponse {
                    hand_id,
                    applied: actions.len(),
                    url,
                    snapshot_rev: next_rev,
                    eval_results,
                })
            })
        }

        fn export_storage<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<StorageSnapshot>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(StorageSnapshot::default()) })
        }

        fn import_storage<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _snapshot: &'life1 StorageSnapshot,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn start_screencast<'life0, 'async_trait>(
            &'life0 self,
            _cfg: ScreencastConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = SahasraResult<broadcast::Receiver<ScreencastFrameData>>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Err(SahasraError::PolicyDenied(
                    "stub driver does not support screencast".to_owned(),
                ))
            })
        }

        fn stop_screencast<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_pointer_input<'life0, 'async_trait>(
            &'life0 self,
            _event: PointerInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_key_input<'life0, 'async_trait>(
            &'life0 self,
            _event: KeyInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn live_backend_health_reports_chromium_and_create_hand_fails_closed_when_missing()
    -> TestResult {
        let tmp = tempfile::tempdir()?;
        let missing_bin = tmp.path().join("definitely-missing-chromium-binary");
        let cfg = GlobalConfig {
            chromium_bin: Some(missing_bin.to_string_lossy().into_owned()),
            ..GlobalConfig::default()
        };
        let backend = LiveChromiumBackend::new(cfg, "/tmp/live-fail-closed.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));

        let health = backend.health().await?;
        assert_eq!(health.driver.as_deref(), Some("chromium"));
        assert_eq!(health.active_hands, 0);

        // Full-mode create_hand with nonexistent chromium_bin MUST fail closed with
        // BrowserNotFound and never silently fall back to simulation.
        if std::env::var_os("SAHASRA_CHROMIUM_BIN").is_none() {
            let Err(err) = backend
                .create_hand(create_req("fail-closed", Some("https://example.com")))
                .await
            else {
                return Err(
                    "expected LiveChromiumBackend::create_hand to fail closed when chromium_bin does not exist"
                        .into(),
                );
            };
            assert_eq!(err.code(), ErrorCode::BrowserNotFound);
            assert!(backend.store.read().await.hands.is_empty());
            assert_eq!(backend.in_flight_creates.load(Ordering::SeqCst), 0);
            assert_eq!(backend.health().await?.active_hands, 0);
        }

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn execute_act_batch_and_act_inner_propagate_eval_results_in_order() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-eval-prop.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub: Arc<dyn BrowserDriver> = Arc::new(StubEvalBrowserDriver::new(
            "https://example.com/eval",
            "Eval Fixture",
        ));

        let hand_id = HandId::new("h1");
        let actions = vec![
            ActKind::Eval {
                expression: "1 + 1".to_owned(),
            },
            ActKind::WaitMs { ms: 1 },
            ActKind::Key {
                key: "Enter".to_owned(),
            },
            ActKind::Eval {
                expression: "document.title".to_owned(),
            },
            ActKind::Eval {
                expression: "window.foo".to_owned(),
            },
        ];

        // 1. Direct verification of execute_act_batch propagation.
        let batch_driver = LiveHandDriver::Stub(Arc::clone(&stub));
        let batch_cancel = CancellationToken::new();
        let (batch_applied, _batch_rev, batch_evals) = backend
            .execute_act_batch(
                &batch_driver,
                &hand_id,
                "local-user",
                &actions,
                &mut execution::Attempt::new(1, None, None),
                &batch_cancel,
            )
            .await?;
        assert_eq!(batch_applied, 5);
        assert_eq!(
            batch_evals,
            vec![
                json!(2),
                json!("Eval Fixture"),
                json!({ "echo": "window.foo" }),
            ]
        );

        // 2. End-to-end verification through act_inner / ControlPlaneBackend::act.
        let now = Utc::now();
        let entry = Arc::new(LiveHandEntry {
            hand_id: hand_id.clone(),
            runtime: RwLock::new(Some(LiveBrowserRuntime::Stub { driver: stub })),
            op_lock: TokioMutex::new(()),
            cancel: CancellationToken::new(),
            meta: RwLock::new(LiveHandMeta {
                runtime_id: memory::next_runtime_id(),
                summary: HandSummary {
                    hand_id: hand_id.clone(),
                    name: "eval-hand".to_owned(),
                    enclave: "default".to_owned(),
                    kind: HandKind::Browser,
                    engine_mode: EngineMode::Full,
                    engine: BrowserEngine::Chromium,
                    interaction_mode: InteractionMode::Headless,
                    state: HandState::Running,
                    url: Some("https://example.com/eval".to_owned()),
                    title: Some("Eval Fixture".to_owned()),
                    rss_mb: 32,
                    pid: None,
                    snapshot_rev: 1,
                    created_at: now,
                    updated_at: now,
                },
                agent_queue_frozen: false,
                previous_interaction_mode: InteractionMode::Headless,
                takeover_token: None,
                human_note: None,
                hibernated_checkpoint: None,
            }),
        });
        backend
            .store
            .write()
            .await
            .hands
            .insert(hand_id.clone(), entry);

        let resp = backend.act(&hand_id, ActRequest { actions }).await?;
        assert_eq!(resp.applied, 5);
        assert_eq!(resp.url, "https://example.com/eval");
        assert_eq!(
            resp.eval_results,
            vec![
                json!(2),
                json!("Eval Fixture"),
                json!({ "echo": "window.foo" }),
            ]
        );

        backend.shutdown().await;
        Ok(())
    }

    #[test]
    fn linux_chromium_early_exit_includes_sandbox_hint_when_sandbox_enabled() {
        let with_hint = format_chromium_early_exit_error(
            "browser endpoint",
            "exited with status 1",
            true,
            false,
        );
        assert!(with_hint.contains("SAHASRA_CHROMIUM_NO_SANDBOX=1"));
        assert!(with_hint.contains("Ubuntu 24.04"));
        assert!(with_hint.contains("AppArmor"));

        let already_disabled =
            format_chromium_early_exit_error("page target", "exited with status 1", true, true);
        assert!(!already_disabled.contains("SAHASRA_CHROMIUM_NO_SANDBOX=1"));

        let non_linux =
            format_chromium_early_exit_error("page target", "exited with status 1", false, false);
        assert!(!non_linux.contains("SAHASRA_CHROMIUM_NO_SANDBOX=1"));
    }

    #[derive(Debug)]
    struct StubDevToolsBrowserDriver {
        recorded_actions: StdMutex<Vec<ActKind>>,
        recorded_snapshots: StdMutex<Vec<SnapshotRequest>>,
        recorded_console_queries: StdMutex<Vec<ConsoleQuery>>,
        recorded_network_queries: StdMutex<Vec<NetworkQuery>>,
        recorded_screenshots: StdMutex<Vec<ScreenshotRequest>>,
        recorded_pdfs: StdMutex<Vec<PdfExportRequest>>,
        rev: AtomicU64,
    }

    impl StubDevToolsBrowserDriver {
        fn new() -> Self {
            Self {
                recorded_actions: StdMutex::new(Vec::new()),
                recorded_snapshots: StdMutex::new(Vec::new()),
                recorded_console_queries: StdMutex::new(Vec::new()),
                recorded_network_queries: StdMutex::new(Vec::new()),
                recorded_screenshots: StdMutex::new(Vec::new()),
                recorded_pdfs: StdMutex::new(Vec::new()),
                rev: AtomicU64::new(1),
            }
        }
    }

    impl BrowserDriver for StubDevToolsBrowserDriver {
        fn capabilities(&self) -> DriverCapabilities {
            DriverCapabilities::chromium()
        }

        fn navigate<'life0, 'life1, 'async_trait>(
            &'life0 self,
            url: &'life1 str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<NavigationResult>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let target = url.to_owned();
            Box::pin(async move {
                Ok(NavigationResult {
                    url: target,
                    title: "Stub DevTools".to_owned(),
                    ..NavigationResult::default()
                })
            })
        }

        fn current_url<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok("https://example.com/devtools".to_owned()) })
        }

        fn title<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok("Stub DevTools".to_owned()) })
        }

        fn snapshot<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 SnapshotRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<SnapshotResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_snapshots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(req.clone());
            let hand_id = hand_id.clone();
            let rev = self.rev.load(Ordering::SeqCst);
            Box::pin(async move {
                Ok(SnapshotResponse {
                    hand_id,
                    mode: sahasra_core::SnapshotMode::Full,
                    rev,
                    changed: true,
                    url: "https://example.com/devtools".to_owned(),
                    title: "Stub DevTools".to_owned(),
                    nodes: Vec::new(),
                    removed_handles: Vec::new(),
                    text: String::new(),
                })
            })
        }

        fn act<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 ActRequest,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<ActResponse>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_actions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(req.actions.iter().cloned());
            let hand_id = hand_id.clone();
            let applied = req.actions.len();
            let next_rev = self.rev.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                Ok(ActResponse {
                    hand_id,
                    applied,
                    url: "https://example.com/devtools".to_owned(),
                    snapshot_rev: next_rev,
                    eval_results: Vec::new(),
                })
            })
        }

        fn export_storage<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<StorageSnapshot>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Ok(StorageSnapshot {
                    url: self.current_url().await?,
                    ..StorageSnapshot::default()
                })
            })
        }

        fn import_storage<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _snapshot: &'life1 StorageSnapshot,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn start_screencast<'life0, 'async_trait>(
            &'life0 self,
            _cfg: ScreencastConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = SahasraResult<broadcast::Receiver<ScreencastFrameData>>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Err(SahasraError::PolicyDenied(
                    "stub driver does not support screencast".to_owned(),
                ))
            })
        }

        fn stop_screencast<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_pointer_input<'life0, 'async_trait>(
            &'life0 self,
            _event: PointerInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_key_input<'life0, 'async_trait>(
            &'life0 self,
            _event: KeyInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn capture_screenshot<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 ScreenshotRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<ScreenshotResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_screenshots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(req.clone());
            let hand_id = hand_id.clone();
            let format = req.format.clone();
            let mime_type = format!("image/{format}");
            Box::pin(async move {
                Ok(ScreenshotResponse {
                    hand_id,
                    format,
                    mime_type,
                    width: 1280,
                    height: 800,
                    byte_len: 4,
                    data_b64: "iVBORw==".to_owned(),
                })
            })
        }

        fn console_logs<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            query: &'life2 ConsoleQuery,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<ConsoleLogResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_console_queries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.clone());
            let hand_id = hand_id.clone();
            Box::pin(async move {
                Ok(ConsoleLogResponse {
                    hand_id,
                    entries: vec![sahasra_core::ConsoleEntry {
                        level: "error".to_owned(),
                        text: "boom".to_owned(),
                        timestamp_ms: 1_700_000_000_000,
                        url: Some("https://example.com/devtools".to_owned()),
                        line: Some(42),
                    }],
                    total_captured: 1,
                })
            })
        }

        fn network_logs<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            query: &'life2 NetworkQuery,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<NetworkLogResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_network_queries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.clone());
            let hand_id = hand_id.clone();
            Box::pin(async move {
                Ok(NetworkLogResponse {
                    hand_id,
                    entries: vec![sahasra_core::NetworkEntry {
                        request_id: "req-1".to_owned(),
                        method: "GET".to_owned(),
                        url: "https://example.com/api".to_owned(),
                        status: Some(500),
                        mime_type: Some("application/json".to_owned()),
                        resource_type: Some("Fetch".to_owned()),
                        duration_ms: Some(25),
                        failed: false,
                        error_text: None,
                        timestamp_ms: 1_700_000_000_100,
                    }],
                    total_captured: 1,
                })
            })
        }

        fn capture_pdf<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 PdfExportRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<PdfExportResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            self.recorded_pdfs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(req.clone());
            let hand_id = hand_id.clone();
            Box::pin(async move {
                Ok(PdfExportResponse {
                    hand_id,
                    mime_type: "application/pdf".to_owned(),
                    byte_len: 15,
                    data_b64: "JVBERi0xLjQKJSVFT0YK".to_owned(),
                })
            })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }
    }

    async fn insert_stub_devtools_hand(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
        name: &str,
        stub: &Arc<StubDevToolsBrowserDriver>,
    ) -> Arc<LiveHandEntry> {
        let now = Utc::now();
        let entry = Arc::new(LiveHandEntry {
            hand_id: hand_id.clone(),
            runtime: RwLock::new(Some(LiveBrowserRuntime::Stub {
                driver: Arc::clone(stub) as Arc<dyn BrowserDriver>,
            })),
            op_lock: TokioMutex::new(()),
            cancel: CancellationToken::new(),
            meta: RwLock::new(LiveHandMeta {
                runtime_id: memory::next_runtime_id(),
                summary: HandSummary {
                    hand_id: hand_id.clone(),
                    name: name.to_owned(),
                    enclave: "default".to_owned(),
                    kind: HandKind::Browser,
                    engine_mode: EngineMode::Full,
                    engine: BrowserEngine::Chromium,
                    interaction_mode: InteractionMode::Headless,
                    state: HandState::Running,
                    url: Some("https://example.com/devtools".to_owned()),
                    title: Some("Stub DevTools".to_owned()),
                    rss_mb: 32,
                    pid: None,
                    snapshot_rev: 1,
                    created_at: now,
                    updated_at: now,
                },
                agent_queue_frozen: false,
                previous_interaction_mode: InteractionMode::Headless,
                takeover_token: None,
                human_note: None,
                hibernated_checkpoint: None,
            }),
        });
        backend
            .store
            .write()
            .await
            .hands
            .insert(hand_id.clone(), Arc::clone(&entry));
        entry
    }

    #[tokio::test]
    async fn live_backend_devtools_delegation_states_name_lookup_and_audit() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-devtools.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let hand_id = HandId::new("h1");
        let entry = insert_stub_devtools_hand(&backend, &hand_id, "devtools-hand", &stub).await;

        let by_name = HandId::new("devtools-hand");
        let console = backend
            .console_logs(
                &by_name,
                ConsoleQuery {
                    level: Some("error".to_owned()),
                    limit: Some(10),
                    clear: true,
                },
            )
            .await?;
        assert_eq!(console.hand_id, hand_id);
        assert_eq!(console.entries.len(), 1);

        let network = backend
            .network_logs(
                &by_name,
                NetworkQuery {
                    status_min: Some(400),
                    url_contains: Some("/api".to_owned()),
                    failed_only: false,
                    limit: Some(5),
                    clear: false,
                },
            )
            .await?;
        assert_eq!(network.hand_id, hand_id);
        assert_eq!(network.entries.len(), 1);

        let shot = backend
            .capture_screenshot(
                &by_name,
                ScreenshotRequest {
                    full_page: true,
                    format: "JPG".to_owned(),
                    quality: Some(85),
                    selector: Some(" #main ".to_owned()),
                },
            )
            .await?;
        assert_eq!(shot.hand_id, hand_id);
        assert_eq!(shot.format, "jpeg");
        assert_eq!(shot.mime_type, "image/jpeg");
        let audits = backend.list_audit_records(AuditQuery::default()).await?;
        assert!(audits.iter().any(|rec| rec.action == "hand.screenshot"));

        // Paused (Takeover) MUST allow DevTools inspection & screenshot
        entry.meta.write().await.summary.state = HandState::Paused;
        assert_eq!(
            backend
                .console_logs(&hand_id, ConsoleQuery::default())
                .await?
                .entries
                .len(),
            1
        );
        assert_eq!(
            backend
                .network_logs(&hand_id, NetworkQuery::default())
                .await?
                .entries
                .len(),
            1
        );
        assert_eq!(
            backend
                .capture_screenshot(&hand_id, ScreenshotRequest::default())
                .await?
                .format,
            "png"
        );

        // Hibernated & Closed MUST reject with InvalidStateTransition
        for blocked_state in [HandState::Hibernated, HandState::Closed] {
            entry.meta.write().await.summary.state = blocked_state;
            for err in [
                backend
                    .console_logs(&hand_id, ConsoleQuery::default())
                    .await
                    .err(),
                backend
                    .network_logs(&hand_id, NetworkQuery::default())
                    .await
                    .err(),
                backend
                    .capture_screenshot(&hand_id, ScreenshotRequest::default())
                    .await
                    .err(),
            ] {
                let Some(err) = err else {
                    return Err("expected InvalidStateTransition".into());
                };
                assert_eq!(err.code(), ErrorCode::InvalidStateTransition);
            }
        }

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_act_validates_and_clamps_wait_condition_timeouts() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-act-clamp.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let hand_id = HandId::new("h1");
        let _entry = insert_stub_devtools_hand(&backend, &hand_id, "clamp-hand", &stub).await;

        let act_resp = backend
            .act(
                &HandId::new("clamp-hand"),
                ActRequest {
                    actions: vec![
                        ActKind::Hover {
                            handle: "@h1:e1".to_owned(),
                        },
                        ActKind::Select {
                            handle: "@h1:e2".to_owned(),
                            value: "opt-a".to_owned(),
                        },
                        ActKind::Scroll {
                            handle: None,
                            delta_x: 0,
                            delta_y: 250,
                        },
                        ActKind::WaitForText {
                            text: "Ready".to_owned(),
                            absent: false,
                            timeout_ms: 999_999,
                        },
                        ActKind::WaitForUrl {
                            pattern: "/dashboard".to_owned(),
                            timeout_ms: 120_000,
                        },
                        ActKind::WaitForSelector {
                            state: sahasra_core::SelectorState::Visible,
                            selector: "#done".to_owned(),
                            timeout_ms: 60_000,
                        },
                    ],
                },
            )
            .await?;
        assert_eq!(act_resp.hand_id, hand_id);
        assert_eq!(act_resp.applied, 6);

        let recorded = stub
            .recorded_actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(recorded.len(), 6);
        assert_eq!(
            recorded[3],
            ActKind::WaitForText {
                text: "Ready".to_owned(),
                absent: false,
                timeout_ms: MAX_WAIT_CONDITION_MS,
            }
        );
        assert_eq!(
            recorded[4],
            ActKind::WaitForUrl {
                pattern: "/dashboard".to_owned(),
                timeout_ms: MAX_WAIT_CONDITION_MS,
            }
        );
        assert_eq!(
            recorded[5],
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Visible,
                selector: "#done".to_owned(),
                timeout_ms: MAX_WAIT_CONDITION_MS,
            }
        );

        assert_invalid_act_kinds_rejected(&backend, &hand_id).await?;

        backend.shutdown().await;
        Ok(())
    }

    async fn assert_invalid_act_kinds_rejected(
        backend: &LiveChromiumBackend,
        hand_id: &HandId,
    ) -> TestResult {
        for invalid in [
            ActKind::Hover {
                handle: "   ".to_owned(),
            },
            ActKind::Select {
                handle: String::new(),
                value: "v".to_owned(),
            },
            ActKind::Select {
                handle: "@h1:e2".to_owned(),
                value: "  ".to_owned(),
            },
            ActKind::Scroll {
                handle: Some(" ".to_owned()),
                delta_x: 0,
                delta_y: 10,
            },
            ActKind::WaitForText {
                text: " ".to_owned(),
                absent: false,
                timeout_ms: 500,
            },
            ActKind::WaitForUrl {
                pattern: String::new(),
                timeout_ms: 500,
            },
            ActKind::WaitForSelector {
                state: sahasra_core::SelectorState::Attached,
                selector: "\t".to_owned(),
                timeout_ms: 500,
            },
            ActKind::Upload {
                handle: "   ".to_owned(),
                files: vec!["/tmp/a.txt".to_owned()],
            },
            ActKind::Upload {
                handle: "@h1:e2".to_owned(),
                files: Vec::new(),
            },
            ActKind::Upload {
                handle: "@h1:e2".to_owned(),
                files: vec!["/tmp/a.txt".to_owned(), "  ".to_owned()],
            },
        ] {
            let Err(err) = backend
                .act(
                    hand_id,
                    ActRequest {
                        actions: vec![invalid],
                    },
                )
                .await
            else {
                return Err("expected InvalidConfig for invalid ActKind".into());
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_pdf_export_delegation_validation_and_states() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-wave-m2.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let hand_id = HandId::new("h1");
        let entry = insert_stub_devtools_hand(&backend, &hand_id, "pdf-live-hand", &stub).await;

        let by_name = HandId::new("pdf-live-hand");
        let pdf_req = PdfExportRequest {
            landscape: true,
            print_background: false,
            scale: Some(1.25),
            page_ranges: Some(" 1-2 ".to_owned()),
            prefer_css_page_size: true,
        };
        let pdf = backend.capture_pdf(&by_name, pdf_req).await?;
        assert_eq!(pdf.hand_id, hand_id);
        assert_eq!(pdf.mime_type, "application/pdf");
        assert_eq!(pdf.byte_len, 15);

        let recorded_pdfs = stub
            .recorded_pdfs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(recorded_pdfs.len(), 1);
        assert_eq!(
            recorded_pdfs[0],
            PdfExportRequest {
                landscape: true,
                print_background: false,
                scale: Some(1.25),
                page_ranges: Some("1-2".to_owned()),
                prefer_css_page_size: true,
            }
        );

        let audits = backend.list_audit_records(AuditQuery::default()).await?;
        assert!(audits.iter().any(|rec| rec.action == "hand.pdf"));

        // Invalid scales (out of range and non-finite) MUST fail with InvalidConfig.
        for bad_scale in [
            0.05,
            0.0,
            -1.0,
            2.01,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let Err(err) = backend
                .capture_pdf(
                    &hand_id,
                    PdfExportRequest {
                        scale: Some(bad_scale),
                        ..PdfExportRequest::default()
                    },
                )
                .await
            else {
                return Err(format!("expected InvalidConfig for pdf scale {bad_scale}").into());
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        // Paused (Takeover) MUST allow PDF export.
        entry.meta.write().await.summary.state = HandState::Paused;
        let paused_pdf = backend
            .capture_pdf(&hand_id, PdfExportRequest::default())
            .await?;
        assert_eq!(paused_pdf.mime_type, "application/pdf");

        // Hibernated & Closed MUST reject PDF export with InvalidStateTransition.
        for blocked_state in [HandState::Hibernated, HandState::Closed] {
            entry.meta.write().await.summary.state = blocked_state;
            let Err(err) = backend
                .capture_pdf(&hand_id, PdfExportRequest::default())
                .await
            else {
                return Err("expected InvalidStateTransition for capture_pdf".into());
            };
            assert_eq!(err.code(), ErrorCode::InvalidStateTransition);
        }

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_upload_and_iframe_snapshot_wiring() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend =
            LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-wave-m2-wire.sock")
                .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let hand_id = HandId::new("h1");
        let _entry = insert_stub_devtools_hand(&backend, &hand_id, "wire-live-hand", &stub).await;
        let by_name = HandId::new("wire-live-hand");

        // Snapshot with include_iframes=true MUST flow untouched to BrowserDriver::snapshot.
        let snap = backend
            .snapshot(
                &by_name,
                SnapshotRequest {
                    mode: sahasra_core::SnapshotMode::Full,
                    since_rev: None,
                    max_nodes: Some(50),
                    include_text: false,
                    selector: Some(" #frame ".to_owned()),
                    include_iframes: true,
                },
            )
            .await?;
        assert_eq!(snap.hand_id, hand_id);
        let recorded_snaps = stub
            .recorded_snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(recorded_snaps.len(), 1);
        assert!(recorded_snaps[0].include_iframes);
        assert_eq!(recorded_snaps[0].selector.as_deref(), Some("#frame"));

        // Valid Upload action MUST delegate cleanly to BrowserDriver::act.
        let upload_resp = backend
            .act(
                &by_name,
                ActRequest {
                    actions: vec![ActKind::Upload {
                        handle: "@h1:e2".to_owned(),
                        files: vec!["/tmp/invoice.pdf".to_owned()],
                    }],
                },
            )
            .await?;
        assert_eq!(upload_resp.applied, 1);
        let recorded_actions = stub
            .recorded_actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(
            recorded_actions.last(),
            Some(&ActKind::Upload {
                handle: "@h1:e2".to_owned(),
                files: vec!["/tmp/invoice.pdf".to_owned()],
            })
        );

        backend.shutdown().await;
        Ok(())
    }

    #[derive(Debug)]
    struct SlowBlockingBrowserDriver {
        entered: Arc<tokio::sync::Notify>,
        delay: Duration,
    }

    impl BrowserDriver for SlowBlockingBrowserDriver {
        fn capabilities(&self) -> DriverCapabilities {
            DriverCapabilities::chromium()
        }

        fn navigate<'life0, 'life1, 'async_trait>(
            &'life0 self,
            url: &'life1 str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<NavigationResult>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let target = url.to_owned();
            let entered = Arc::clone(&self.entered);
            let delay = self.delay;
            Box::pin(async move {
                entered.notify_waiters();
                tokio::time::sleep(delay).await;
                Ok(NavigationResult {
                    url: target,
                    title: "Slow".to_owned(),
                    ..NavigationResult::default()
                })
            })
        }

        fn current_url<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok("https://example.com/slow".to_owned()) })
        }

        fn title<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok("Slow".to_owned()) })
        }

        fn snapshot<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            _req: &'life2 SnapshotRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<SnapshotResponse>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            let hand_id = hand_id.clone();
            Box::pin(async move {
                Ok(SnapshotResponse {
                    hand_id,
                    mode: sahasra_core::SnapshotMode::Full,
                    rev: 1,
                    changed: false,
                    url: "https://example.com/slow".to_owned(),
                    title: "Slow".to_owned(),
                    nodes: Vec::new(),
                    removed_handles: Vec::new(),
                    text: String::new(),
                })
            })
        }

        fn act<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            hand_id: &'life1 HandId,
            req: &'life2 ActRequest,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<ActResponse>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            let hand_id = hand_id.clone();
            let applied = req.actions.len();
            let entered = Arc::clone(&self.entered);
            let delay = self.delay;
            Box::pin(async move {
                entered.notify_waiters();
                tokio::time::sleep(delay).await;
                Ok(ActResponse {
                    hand_id,
                    applied,
                    url: "https://example.com/slow".to_owned(),
                    snapshot_rev: 2,
                    eval_results: Vec::new(),
                })
            })
        }

        fn export_storage<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = SahasraResult<StorageSnapshot>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(StorageSnapshot::default()) })
        }

        fn import_storage<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _snapshot: &'life1 StorageSnapshot,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn start_screencast<'life0, 'async_trait>(
            &'life0 self,
            _cfg: ScreencastConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = SahasraResult<broadcast::Receiver<ScreencastFrameData>>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Err(SahasraError::PolicyDenied(
                    "slow stub does not support screencast".to_owned(),
                ))
            })
        }

        fn stop_screencast<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_pointer_input<'life0, 'async_trait>(
            &'life0 self,
            _event: PointerInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn dispatch_key_input<'life0, 'async_trait>(
            &'life0 self,
            _event: KeyInputEvent,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn close<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = SahasraResult<()>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn live_backend_name_based_lifecycle_canonicalizes_hand_id_and_deletes() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-name-life.sock")
            .with_enclaves_dir(tmp.path().join("enclaves"));
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let hand_id = HandId::new("h1");
        let _entry = insert_stub_devtools_hand(&backend, &hand_id, "alpha-live", &stub).await;

        let by_name = HandId::new("alpha-live");

        // Takeover by name must return canonical hand_id (`h1`), not raw name (`alpha-live`).
        let takeover = backend
            .takeover(&by_name, TakeoverRequest::default())
            .await?;
        assert_eq!(takeover.hand_id, hand_id);
        assert_eq!(takeover.state, HandState::Paused);

        // Resume from Paused by name must return canonical hand_id.
        let resumed = backend.resume(&by_name, ResumeRequest::default()).await?;
        assert_eq!(resumed.hand_id, hand_id);
        assert_eq!(resumed.state, HandState::Running);

        // Hibernate by name must return canonical hand_id.
        let hib = backend
            .hibernate_hand(&by_name, HibernateRequest::default())
            .await?;
        assert_eq!(hib.hand_id, hand_id);
        assert_eq!(hib.state, HandState::Hibernated);
        assert_eq!(hib.url.as_deref(), Some("https://example.com/devtools"));

        // Delete (close) by name must resolve cleanly and return canonical hand_id.
        let deleted = backend.delete_hand(&by_name).await?;
        assert_eq!(deleted.hand_id, hand_id);
        assert_eq!(deleted.state, HandState::Closed);
        let Err(err) = backend.get_hand(&hand_id).await else {
            return Err("expected HandNotFound after deleting hand by name".into());
        };
        assert_eq!(err.code(), ErrorCode::HandNotFound);

        // Also verify delete-by-name directly from Running state.
        let hand_id_2 = HandId::new("h2");
        let _entry2 = insert_stub_devtools_hand(&backend, &hand_id_2, "beta-live", &stub).await;
        let deleted2 = backend.delete_hand(&HandId::new("beta-live")).await?;
        assert_eq!(deleted2.hand_id, hand_id_2);
        assert_eq!(deleted2.state, HandState::Closed);

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_delete_hand_cancels_in_flight_wait_and_slow_operations_promptly()
    -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = Arc::new(
            LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-cancel-delete.sock")
                .with_enclaves_dir(tmp.path().join("enclaves")),
        );

        // Case 1: Long ActKind::WaitMs (20s) cancelled promptly by delete_hand-by-name.
        let stub = Arc::new(StubDevToolsBrowserDriver::new());
        let h1 = HandId::new("h1");
        let _e1 = insert_stub_devtools_hand(&backend, &h1, "slow-wait-hand", &stub).await;

        // Verify WaitMs > 30_000ms is rejected with InvalidConfig instead of silently truncated.
        let Err(wait_err) = backend
            .act(
                &h1,
                ActRequest {
                    actions: vec![ActKind::WaitMs { ms: 30_001 }],
                },
            )
            .await
        else {
            return Err("expected InvalidConfig for WaitMs > 30_000".into());
        };
        assert_eq!(wait_err.code(), ErrorCode::InvalidConfig);

        let backend_wait = Arc::clone(&backend);
        let h1_clone = h1.clone();
        let wait_task = tokio::spawn(async move {
            backend_wait
                .act(
                    &h1_clone,
                    ActRequest {
                        actions: vec![ActKind::WaitMs { ms: 20_000 }],
                    },
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(60)).await;
        let started = Instant::now();
        let closed = backend.delete_hand(&HandId::new("slow-wait-hand")).await?;
        let elapsed = started.elapsed();
        assert_eq!(closed.hand_id, h1);
        assert!(
            elapsed < Duration::from_secs(2),
            "delete_hand should cancel in-flight WaitMs promptly, took {elapsed:?}"
        );
        let wait_outcome = wait_task.await?;
        let Err(cancel_err) = wait_outcome else {
            return Err("expected cancelled WaitMs act to fail with HandNotFound".into());
        };
        assert_eq!(cancel_err.code(), ErrorCode::HandNotFound);

        backend.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn live_backend_delete_hand_cancels_in_flight_wait_for_text_promptly() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let backend = Arc::new(
            LiveChromiumBackend::new(GlobalConfig::default(), "/tmp/live-cancel-text.sock")
                .with_enclaves_dir(tmp.path().join("enclaves")),
        );

        let entered = Arc::new(tokio::sync::Notify::new());
        let slow_driver: Arc<dyn BrowserDriver> = Arc::new(SlowBlockingBrowserDriver {
            entered: Arc::clone(&entered),
            delay: Duration::from_secs(20),
        });
        let h2 = HandId::new("h2");
        let now = Utc::now();
        let entry2 = Arc::new(LiveHandEntry {
            hand_id: h2.clone(),
            runtime: RwLock::new(Some(LiveBrowserRuntime::Stub {
                driver: slow_driver,
            })),
            op_lock: TokioMutex::new(()),
            cancel: CancellationToken::new(),
            meta: RwLock::new(LiveHandMeta {
                runtime_id: memory::next_runtime_id(),
                summary: HandSummary {
                    hand_id: h2.clone(),
                    name: "slow-text-hand".to_owned(),
                    enclave: "default".to_owned(),
                    kind: HandKind::Browser,
                    engine_mode: EngineMode::Full,
                    engine: BrowserEngine::Chromium,
                    interaction_mode: InteractionMode::Headless,
                    state: HandState::Running,
                    url: Some("https://example.com/slow".to_owned()),
                    title: Some("Slow".to_owned()),
                    rss_mb: 32,
                    pid: None,
                    snapshot_rev: 1,
                    created_at: now,
                    updated_at: now,
                },
                agent_queue_frozen: false,
                previous_interaction_mode: InteractionMode::Headless,
                takeover_token: None,
                human_note: None,
                hibernated_checkpoint: None,
            }),
        });
        backend.store.write().await.hands.insert(h2.clone(), entry2);

        let notified = entered.notified();
        let backend_act = Arc::clone(&backend);
        let h2_clone = h2.clone();
        let slow_task = tokio::spawn(async move {
            backend_act
                .act(
                    &h2_clone,
                    ActRequest {
                        actions: vec![ActKind::WaitForText {
                            text: "never-appears".to_owned(),
                            absent: false,
                            timeout_ms: 20_000,
                        }],
                    },
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(2), notified).await?;
        let started2 = Instant::now();
        let closed2 = backend.delete_hand(&HandId::new("slow-text-hand")).await?;
        let elapsed2 = started2.elapsed();
        assert_eq!(closed2.hand_id, h2);
        assert!(
            elapsed2 < Duration::from_secs(2),
            "delete_hand should cancel in-flight WaitForText promptly, took {elapsed2:?}"
        );
        let slow_outcome = slow_task.await?;
        let Err(cancel_err2) = slow_outcome else {
            return Err("expected cancelled WaitForText act to fail with HandNotFound".into());
        };
        assert_eq!(cancel_err2.code(), ErrorCode::HandNotFound);

        backend.shutdown().await;
        Ok(())
    }
}
