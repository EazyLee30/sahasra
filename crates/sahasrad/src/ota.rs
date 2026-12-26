//! Non-Disruptive OTA Auto-Update, Active Work Busy Guard, Hot-Upgrade Checkpointing,
//! Rollback, and Live Zero-Restart Configuration Hot-Reload for `sahasrad`.
//!
//! Safety & integrity guarantees:
//! - **SHA-256 verification (fail-closed)**: downloaded update artifacts are hashed with
//!   `sahasra_core::sha256_hex` and compared in constant time (`sahasra_core::ct_eq`). Any
//!   mismatch deletes the temporary download and aborts staging.
//! - **Ed25519 signature verification (fail-closed)**: verified using `ed25519_dalek::VerifyingKey::verify_strict`
//!   over canonical message `sahasra-ota-v1:{version}:{sha256_hex}`.
//! - **Active Work Busy Guard**: never restarts or swaps while Hands are in `Takeover` or
//!   schedules are in `WaitingHumanPayment | WaitingHumanVerification | Executing` when
//!   `defer_while_busy: true` (default). Automatically defers into `pending_idle_swap` and
//!   completes the atomic swap once busy work reaches `0`.
//! - **Atomic Hot-Upgrade Checkpoint & Rollback**: snapshots active Hands and Schedules to
//!   `<ota_dir>/hot_upgrade_checkpoint.json`, backs up the target binary to `<target>.prev`,
//!   swaps atomically via rename, and supports instant rollback.
//! - **Live Hot-Reload**: reloads `sahasrad.toml` / `config.toml` and enclave `.toml` policies
//!   in-place with zero dropped Hands or WebSockets.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use flate2::read::GzDecoder;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, Uri};
use sahasra_core::{
    CreateHandRequest, EnclaveConfig, EngineMode, GlobalConfig, HandId, HandState, InteractionMode,
    SahasraError, SahasraResult, ct_eq, sha256_hex,
};
use sahasra_net::{
    EnvProxyHttpsClient, apply_http_proxy_auth_if_needed, build_env_proxy_https_client,
    format_error_chain,
};
use serde::{Deserialize, Serialize};
use tar::Archive as TarArchive;
use tokio::sync::{Notify, RwLock};
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::backend::{ControlPlaneBackend, HandListFilter};
use crate::scheduler::{ScheduleManager, ScheduleTaskSummary};
use crate::scripts::ScriptManager;

/// Default GitHub Releases API URL used when neither `manifest_url` nor
/// `SAHASRA_OTA_MANIFEST_URL` is configured.
pub const DEFAULT_GITHUB_RELEASE_URL: &str =
    "https://api.github.com/repos/EazyLee30/sahasra/releases/latest";

/// Environment variable overriding the default OTA manifest URL.
pub const OTA_MANIFEST_URL_ENV: &str = "SAHASRA_OTA_MANIFEST_URL";

/// Official embedded Ed25519 verifying key (base64-encoded 32-byte public key) used to verify
/// signed Sahasra GitHub Releases out-of-the-box without extra configuration.
pub const OFFICIAL_OTA_PUBLIC_KEY_B64: &str = "H7Kpi/8GrvYVfDuJe3LDdeO6HgvxIvW5EIZX2erDlwM=";

/// Environment variable supplying a base64-encoded 32-byte Ed25519 public verifying key for OTA.
/// Set to `"none"` or `"disabled"` to disable the embedded official key for local dev workflows.
pub const OTA_PUBLIC_KEY_B64_ENV: &str = "SAHASRA_OTA_PUBLIC_KEY_B64";

/// Environment variable overriding the target binary path swapped during `POST /v1/system/update/apply`.
pub const OTA_TARGET_BINARY_ENV: &str = "SAHASRA_OTA_TARGET_BINARY";

const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_ARTIFACT_BYTES: usize = 256 * 1024 * 1024;
const MAX_ARTIFACT_BYTES_U64: u64 = 256 * 1024 * 1024;
const MAX_ARCHIVE_STREAM_BYTES: u64 = MAX_ARTIFACT_BYTES_U64 * 3;
const HTTP_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_WATCHER_POLL_INTERVAL: Duration = Duration::from_millis(500);
const DEFAULT_CHECK_INTERVAL_SECS: u64 = 3_600;
const MIN_CHECK_INTERVAL_SECS: u64 = 300;
const HOT_UPGRADE_CHECKPOINT_FILE: &str = "hot_upgrade_checkpoint.json";
const LAST_RECOVERY_FILE: &str = "last_recovery.json";
const OTA_POLICY_FILE: &str = "ota_policy.json";

const fn default_check_interval_secs() -> u64 {
    DEFAULT_CHECK_INTERVAL_SECS
}

type OtaHttpClient = EnvProxyHttpsClient<Full<Bytes>>;

const MAX_OTA_REDIRECTS: usize = 5;

fn build_ota_https_client() -> OtaHttpClient {
    build_env_proxy_https_client()
}

const fn default_true() -> bool {
    true
}

/// Release channel tracked by [`OtaManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaChannel {
    #[default]
    Stable,
    Beta,
    Nightly,
}

/// Lifecycle state of the daemon OTA updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaState {
    #[default]
    Idle,
    Checking,
    UpdateAvailable,
    Staging,
    Staged,
    PendingIdleSwap,
    Applying,
    RolledBack,
    Error,
}

/// Platform-specific artifact entry inside a multi-platform [`OtaManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaPlatformArtifact {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_b64: Option<String>,
}

/// Normalized release manifest consumed by `POST /v1/system/update/check` and `/stage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaManifest {
    #[serde(alias = "latest_version", alias = "tag_name")]
    pub version: String,
    #[serde(default)]
    pub channel: Option<OtaChannel>,
    #[serde(default, alias = "body")]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub artifact_url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub signature_b64: Option<String>,
    #[serde(default)]
    pub published_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub artifacts: BTreeMap<String, OtaPlatformArtifact>,
}

/// Response payload for `GET /v1/system/update/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaStatusResponse {
    pub current_version: String,
    pub channel: OtaChannel,
    pub state: OtaState,
    pub available_version: Option<String>,
    pub staged_version: Option<String>,
    pub staged_path: Option<String>,
    pub staged_sha256: Option<String>,
    pub signature_verified: bool,
    pub busy_sessions: usize,
    pub busy_reason: Option<String>,
    pub deferred_apply: bool,
    pub rollback_available: bool,
    pub previous_binary_path: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub hot_reloads_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recovery: Option<HotUpgradeRecoveryReport>,
}

/// Summary of state restored on daemon startup from `<ota_dir>/hot_upgrade_checkpoint.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotUpgradeRecoveryReport {
    pub recovered: bool,
    pub from_version: String,
    pub to_version: String,
    pub hands_restored: usize,
    pub hands_failed: usize,
    pub schedules_restored: usize,
    pub recovered_at: DateTime<Utc>,
}

/// Persisted background auto-OTA update policy managed via `/v1/system/update/policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct OtaAutoPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_check_interval_secs")]
    pub check_interval_secs: u64,
    #[serde(default = "default_true")]
    pub auto_stage: bool,
    #[serde(default)]
    pub auto_apply_when_idle: bool,
    #[serde(default)]
    pub channel: OtaChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_url: Option<String>,
    #[serde(default = "default_true")]
    pub require_ed25519_signature: bool,
}

impl Default for OtaAutoPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            check_interval_secs: DEFAULT_CHECK_INTERVAL_SECS,
            auto_stage: true,
            auto_apply_when_idle: false,
            channel: OtaChannel::Stable,
            manifest_url: None,
            require_ed25519_signature: true,
        }
    }
}

/// Request payload for `POST /v1/system/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaCheckRequest {
    #[serde(default)]
    pub channel: Option<OtaChannel>,
    #[serde(default)]
    pub manifest_url: Option<String>,
}

/// Response payload for `POST /v1/system/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaCheckResponse {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub channel: OtaChannel,
    pub release_notes: Option<String>,
    pub artifact_url: Option<String>,
    pub sha256: Option<String>,
    pub signature_b64: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub status: OtaStatusResponse,
}

/// Request payload for `POST /v1/system/update/stage`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStageRequest {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub artifact_url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub signature_b64: Option<String>,
    #[serde(default)]
    pub manifest_url: Option<String>,
    #[serde(default)]
    pub public_key_b64: Option<String>,
}

/// Response payload for `POST /v1/system/update/stage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaStageResponse {
    pub staged_version: String,
    pub staged_path: String,
    pub sha256: String,
    pub bytes_written: u64,
    pub signature_verified: bool,
    pub status: OtaStatusResponse,
}

/// Request payload for `POST /v1/system/update/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct OtaApplyRequest {
    #[serde(default = "default_true")]
    pub defer_while_busy: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub restart_after_apply: bool,
}

impl Default for OtaApplyRequest {
    fn default() -> Self {
        Self {
            defer_while_busy: true,
            force: false,
            dry_run: false,
            restart_after_apply: false,
        }
    }
}

/// Response payload for `POST /v1/system/update/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct OtaApplyResponse {
    pub applied: bool,
    pub deferred: bool,
    pub dry_run: bool,
    #[serde(default)]
    pub restart_scheduled: bool,
    pub active_version: String,
    pub target_version: String,
    pub busy_sessions: usize,
    pub busy_reason: Option<String>,
    pub checkpoint_path: Option<String>,
    pub backup_path: Option<String>,
    pub status: OtaStatusResponse,
}

/// Response payload for `POST /v1/system/update/rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaRollbackResponse {
    pub rolled_back: bool,
    pub restored_version: String,
    pub backup_path: String,
    pub status: OtaStatusResponse,
}

/// Request payload for `POST /v1/system/reload`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConfigReloadRequest {
    #[serde(default)]
    pub config_path: Option<String>,
    #[serde(default)]
    pub enclaves_dir: Option<String>,
}

/// Response payload for `POST /v1/system/reload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigReloadResponse {
    pub reloaded: bool,
    pub max_ram_mb: u64,
    pub max_concurrent_hands: usize,
    pub enclaves_loaded: usize,
    #[serde(default)]
    pub scripts_loaded: usize,
    pub reload_count: u64,
    pub active_hands_preserved: usize,
    pub reloaded_at: DateTime<Utc>,
}

/// Metadata entry captured for each active Hand inside a [`HotUpgradeCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointedHandMeta {
    pub hand_id: HandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub enclave: String,
    pub url: Option<String>,
    pub engine_mode: EngineMode,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
}

/// Atomic state snapshot written before binary swap for zero-disruption recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotUpgradeCheckpoint {
    pub created_at: DateTime<Utc>,
    pub from_version: String,
    pub to_version: String,
    pub hands: Vec<CheckpointedHandMeta>,
    pub schedules: Vec<ScheduleTaskSummary>,
}

#[derive(Debug, Clone)]
struct OtaInnerState {
    current_version: String,
    previous_version: Option<String>,
    channel: OtaChannel,
    state: OtaState,
    available_version: Option<String>,
    last_manifest: Option<OtaManifest>,
    staged_version: Option<String>,
    staged_path: Option<PathBuf>,
    staged_sha256: Option<String>,
    staged_binary_sha256: Option<String>,
    staged_cli_path: Option<PathBuf>,
    staged_cli_sha256: Option<String>,
    signature_verified: bool,
    deferred_apply: bool,
    rollback_available: bool,
    previous_binary_path: Option<PathBuf>,
    previous_cli_binary_path: Option<PathBuf>,
    last_checked_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    last_recovery: Option<HotUpgradeRecoveryReport>,
}

impl Default for OtaInnerState {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            previous_version: None,
            channel: OtaChannel::Stable,
            state: OtaState::Idle,
            available_version: None,
            last_manifest: None,
            staged_version: None,
            staged_path: None,
            staged_sha256: None,
            staged_binary_sha256: None,
            staged_cli_path: None,
            staged_cli_sha256: None,
            signature_verified: false,
            deferred_apply: false,
            rollback_available: false,
            previous_binary_path: None,
            previous_cli_binary_path: None,
            last_checked_at: None,
            last_error: None,
            last_recovery: None,
        }
    }
}

/// Daemon-wide supervisor coordinating verified OTA updates, idle-guarded binary swaps,
/// rollback, and live in-place configuration hot-reload.
pub struct OtaManager {
    backend: Arc<dyn ControlPlaneBackend>,
    scheduler: Arc<ScheduleManager>,
    scripts: Option<Arc<ScriptManager>>,
    http_client: OtaHttpClient,
    ota_dir: PathBuf,
    default_config_path: Option<PathBuf>,
    default_enclaves_dir: Option<PathBuf>,
    target_binary_override: Option<PathBuf>,
    trusted_public_key_b64: Option<String>,
    disable_embedded_official_key: bool,
    inner: RwLock<OtaInnerState>,
    auto_policy: RwLock<OtaAutoPolicy>,
    policy_notify: Arc<Notify>,
    hot_reloads_count: AtomicU64,
    temp_seq: AtomicU64,
    idle_watcher_running: AtomicBool,
    auto_loop_running: AtomicBool,
}

impl std::fmt::Debug for OtaManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtaManager")
            .field("ota_dir", &self.ota_dir)
            .field("default_config_path", &self.default_config_path)
            .field("default_enclaves_dir", &self.default_enclaves_dir)
            .field("target_binary_override", &self.target_binary_override)
            .field(
                "has_trusted_public_key",
                &self.trusted_public_key_b64.is_some(),
            )
            .field(
                "has_effective_public_key",
                &self.effective_public_key_b64().is_some(),
            )
            .field(
                "hot_reloads_count",
                &self.hot_reloads_count.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl OtaManager {
    /// Creates an [`OtaManager`] rooted at `ota_dir`.
    pub fn new(
        backend: Arc<dyn ControlPlaneBackend>,
        scheduler: Arc<ScheduleManager>,
        ota_dir: PathBuf,
    ) -> Self {
        let http_client = build_ota_https_client();
        let env_pubkey = std::env::var(OTA_PUBLIC_KEY_B64_ENV).ok();
        let (trusted_public_key_b64, disable_embedded_official_key) =
            parse_trusted_public_key_env(env_pubkey.as_deref());
        let target_binary_override = std::env::var(OTA_TARGET_BINARY_ENV)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let loaded_policy = load_policy_from_disk(&ota_dir);
        let loaded_recovery = load_last_recovery_from_disk(&ota_dir);
        let initial_inner = OtaInnerState {
            channel: loaded_policy.channel,
            last_recovery: loaded_recovery,
            ..OtaInnerState::default()
        };
        Self {
            backend,
            scheduler,
            scripts: None,
            http_client,
            ota_dir,
            default_config_path: None,
            default_enclaves_dir: None,
            target_binary_override,
            trusted_public_key_b64,
            disable_embedded_official_key,
            inner: RwLock::new(initial_inner),
            auto_policy: RwLock::new(loaded_policy),
            policy_notify: Arc::new(Notify::new()),
            hot_reloads_count: AtomicU64::new(0),
            temp_seq: AtomicU64::new(0),
            idle_watcher_running: AtomicBool::new(false),
            auto_loop_running: AtomicBool::new(false),
        }
    }

    /// Attaches a shared [`ScriptManager`] so `POST /v1/system/reload` also hot-reloads user scripts.
    pub fn with_scripts(mut self, scripts: Arc<ScriptManager>) -> Self {
        self.scripts = Some(scripts);
        self
    }

    /// Returns the persisted background auto-OTA policy.
    pub async fn policy(&self) -> OtaAutoPolicy {
        self.auto_policy.read().await.clone()
    }

    /// Validates, atomically persists to `<ota_dir>/ota_policy.json`, and activates a new
    /// [`OtaAutoPolicy`].
    pub async fn update_policy(&self, mut policy: OtaAutoPolicy) -> SahasraResult<OtaAutoPolicy> {
        policy.check_interval_secs = policy.check_interval_secs.max(MIN_CHECK_INTERVAL_SECS);
        policy.manifest_url = policy
            .manifest_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref url) = policy.manifest_url
            && !(url.starts_with("http://")
                || url.starts_with("https://")
                || url.starts_with("file://"))
        {
            return Err(SahasraError::InvalidConfig(format!(
                "invalid OTA policy manifest_url `{url}`; expected http://, https://, or file://"
            )));
        }

        let encoded = serde_json::to_vec_pretty(&policy).map_err(|err| {
            SahasraError::Internal(format!("failed to serialize OTA policy: {err}"))
        })?;
        let policy_path = self.ota_dir.join(OTA_POLICY_FILE);
        tokio::task::spawn_blocking(move || atomic_write_file(&policy_path, &encoded))
            .await
            .map_err(|err| {
                SahasraError::Internal(format!("OTA policy write join error: {err}"))
            })??;

        {
            *self.auto_policy.write().await = policy.clone();
            self.inner.write().await.channel = policy.channel;
        }
        self.policy_notify.notify_one();

        let default_enclave = self.backend.current_config().default_enclave;
        let _ = self
            .backend
            .record_system_audit(
                "system.ota.policy.update".to_owned(),
                default_enclave,
                serde_json::json!({
                    "enabled": policy.enabled,
                    "check_interval_secs": policy.check_interval_secs,
                    "auto_stage": policy.auto_stage,
                    "auto_apply_when_idle": policy.auto_apply_when_idle,
                    "channel": policy.channel,
                    "require_ed25519_signature": policy.require_ed25519_signature,
                }),
            )
            .await;

        Ok(policy)
    }

    /// Spawns a cancellation-safe background loop checking, optionally staging (enforcing
    /// Ed25519 signature verification fail-closed when `require_ed25519_signature == true`), and
    /// optionally idle-applying updates according to [`OtaAutoPolicy`].
    pub fn start_auto_update_loop(
        self: &Arc<Self>,
        shutdown: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            if manager
                .auto_loop_running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            loop {
                let policy = manager.policy().await;
                let interval =
                    Duration::from_secs(policy.check_interval_secs.max(MIN_CHECK_INTERVAL_SECS));
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => {
                        break;
                    }
                    () = manager.policy_notify.notified() => {}
                    () = tokio::time::sleep(interval) => {
                        if let Err(err) = manager.run_auto_update_tick().await {
                            tracing::warn!(error = %err, "background auto-OTA tick failed");
                        }
                    }
                }
            }
            manager.auto_loop_running.store(false, Ordering::SeqCst);
        })
    }

    /// Executes a single background auto-OTA check/stage/apply cycle honoring [`OtaAutoPolicy`].
    ///
    /// Returns `Ok(true)` when a newer update was detected (and processed per policy), or
    /// `Ok(false)` when auto-OTA is disabled or no newer version is available.
    pub async fn run_auto_update_tick(self: &Arc<Self>) -> SahasraResult<bool> {
        let policy = self.policy().await;
        if !policy.enabled {
            return Ok(false);
        }

        let check_resp = self
            .check(OtaCheckRequest {
                channel: Some(policy.channel),
                manifest_url: policy.manifest_url.clone(),
            })
            .await?;

        if !check_resp.update_available {
            return Ok(false);
        }

        if !policy.auto_stage {
            return Ok(true);
        }

        let auto_public_key = if policy.require_ed25519_signature {
            let Some(effective_key) = self.effective_public_key_b64().map(ToOwned::to_owned) else {
                let err = SahasraError::PolicyDenied(
                    "auto-OTA fail-closed: require_ed25519_signature is enabled but no trusted public key is configured"
                        .to_owned(),
                );
                let mut inner = self.inner.write().await;
                inner.state = OtaState::Error;
                inner.last_error = Some(err.to_string());
                return Err(err);
            };
            if check_resp
                .signature_b64
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                let err = SahasraError::PolicyDenied(
                    "auto-OTA fail-closed: update manifest is missing required Ed25519 signature"
                        .to_owned(),
                );
                let mut inner = self.inner.write().await;
                inner.state = OtaState::Error;
                inner.last_error = Some(err.to_string());
                return Err(err);
            }
            Some(effective_key)
        } else {
            None
        };

        let staged = self
            .stage(OtaStageRequest {
                version: Some(check_resp.latest_version),
                artifact_url: check_resp.artifact_url,
                sha256: check_resp.sha256,
                signature_b64: check_resp.signature_b64,
                manifest_url: policy.manifest_url,
                public_key_b64: auto_public_key,
            })
            .await?;

        if policy.require_ed25519_signature && !staged.signature_verified {
            return Err(SahasraError::PolicyDenied(
                "auto-OTA fail-closed: staged artifact failed Ed25519 signature verification"
                    .to_owned(),
            ));
        }

        if policy.auto_apply_when_idle {
            let _ = self
                .apply(OtaApplyRequest {
                    defer_while_busy: true,
                    force: false,
                    dry_run: false,
                    restart_after_apply: false,
                })
                .await?;
        }

        Ok(true)
    }

    /// Recovers active Hands and schedules from `<ota_dir>/hot_upgrade_checkpoint.json` on
    /// startup, persists `<ota_dir>/last_recovery.json`, removes the consumed checkpoint file for
    /// strict idempotency, and records a `system.ota.recover` audit event.
    pub async fn recover_from_hot_upgrade_checkpoint(
        &self,
    ) -> SahasraResult<Option<HotUpgradeRecoveryReport>> {
        let checkpoint_path = self.ota_dir.join(HOT_UPGRADE_CHECKPOINT_FILE);
        if !checkpoint_path.exists() {
            return Ok(None);
        }

        let raw = tokio::fs::read_to_string(&checkpoint_path)
            .await
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to read hot-upgrade checkpoint `{}`: {err}",
                    checkpoint_path.display()
                ))
            })?;
        let checkpoint: HotUpgradeCheckpoint = serde_json::from_str(&raw).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to parse hot-upgrade checkpoint `{}`: {err}",
                checkpoint_path.display()
            ))
        })?;

        let (hands_restored, hands_failed) =
            self.restore_checkpointed_hands(&checkpoint.hands).await;

        let rehydrated = self.scheduler.rehydrate_from_disk().await.unwrap_or(0);
        let schedules_restored = if rehydrated > 0 {
            rehydrated
        } else {
            self.scheduler
                .list_schedules()
                .await
                .iter()
                .filter(|s| !s.state.is_terminal())
                .count()
                .min(checkpoint.schedules.len())
        };

        let report = HotUpgradeRecoveryReport {
            recovered: true,
            from_version: checkpoint.from_version,
            to_version: checkpoint.to_version,
            hands_restored,
            hands_failed,
            schedules_restored,
            recovered_at: Utc::now(),
        };

        persist_recovery_and_remove_checkpoint(&self.ota_dir, &checkpoint_path, &report).await?;
        self.inner.write().await.last_recovery = Some(report.clone());

        let default_enclave = self.backend.current_config().default_enclave;
        let _ = self
            .backend
            .record_system_audit(
                "system.ota.recover".to_owned(),
                default_enclave,
                serde_json::json!({
                    "from_version": report.from_version,
                    "to_version": report.to_version,
                    "hands_restored": report.hands_restored,
                    "hands_failed": report.hands_failed,
                    "schedules_restored": report.schedules_restored,
                }),
            )
            .await;

        Ok(Some(report))
    }

    async fn restore_checkpointed_hands(&self, hands: &[CheckpointedHandMeta]) -> (usize, usize) {
        let mut hands_restored = 0usize;
        let mut hands_failed = 0usize;
        for hand_meta in hands {
            if hand_meta.state.is_terminal() {
                continue;
            }
            if hand_meta.state == HandState::Hibernated
                && let Ok(hand) = self.backend.get_hand(&hand_meta.hand_id).await
                && hand.hand_id == hand_meta.hand_id
                && hand.enclave == hand_meta.enclave
                && hand.state == HandState::Hibernated
            {
                hands_restored += 1;
                continue;
            }
            let name = hand_meta
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map_or_else(
                    || format!("restored-{}", hand_meta.hand_id),
                    ToOwned::to_owned,
                );
            let create_req = CreateHandRequest {
                name,
                enclave: hand_meta.enclave.clone(),
                url: hand_meta.url.clone(),
                engine_mode: hand_meta.engine_mode,
                engine: None,
                interaction_mode: hand_meta.interaction_mode,
            };
            match self.backend.create_hand(create_req).await {
                Ok(_) => hands_restored += 1,
                Err(err) => {
                    tracing::warn!(
                        hand_id = %hand_meta.hand_id,
                        enclave = %hand_meta.enclave,
                        error = %err,
                        "failed restoring checkpointed Hand after hot-upgrade"
                    );
                    hands_failed += 1;
                }
            }
        }
        (hands_restored, hands_failed)
    }

    /// Configures default `config.toml` and `enclaves_dir` paths for `POST /v1/system/reload`.
    pub fn with_reload_paths(
        mut self,
        config_path: Option<PathBuf>,
        enclaves_dir: Option<PathBuf>,
    ) -> Self {
        self.default_config_path = config_path;
        self.default_enclaves_dir = enclaves_dir;
        self
    }

    /// Overrides the target binary path swapped during `apply` / `rollback` (useful in tests and
    /// packaged launch wrappers).
    pub fn with_target_binary(mut self, target_binary: PathBuf) -> Self {
        self.target_binary_override = Some(target_binary);
        self
    }

    /// Configures a trusted base64-encoded 32-byte Ed25519 verifying key for OTA staging.
    ///
    /// Passing `"none"` or `"disabled"` switches this manager into unsigned dev mode.
    pub fn with_trusted_public_key_b64(mut self, public_key_b64: impl Into<String>) -> Self {
        let raw = public_key_b64.into();
        let (explicit, disabled) = parse_trusted_public_key_env(Some(&raw));
        if disabled {
            self.trusted_public_key_b64 = None;
            self.disable_embedded_official_key = true;
        } else if let Some(key) = explicit {
            self.trusted_public_key_b64 = Some(key);
            self.disable_embedded_official_key = false;
        }
        self
    }

    /// Explicitly disables the embedded official Ed25519 verifying key for unsigned local
    /// development and testing workflows.
    pub fn with_unsigned_dev_mode(mut self) -> Self {
        self.trusted_public_key_b64 = None;
        self.disable_embedded_official_key = true;
        self
    }

    /// Returns the active Ed25519 verifying key: explicit override if configured, otherwise
    /// [`OFFICIAL_OTA_PUBLIC_KEY_B64`], or `None` when unsigned dev mode is explicitly enabled.
    pub fn effective_public_key_b64(&self) -> Option<&str> {
        if let Some(explicit) = self.trusted_public_key_b64.as_deref() {
            return Some(explicit);
        }
        if self.disable_embedded_official_key {
            return None;
        }
        Some(OFFICIAL_OTA_PUBLIC_KEY_B64)
    }

    /// Returns the live [`OtaStatusResponse`] including current active-work busy counts.
    pub async fn status(&self) -> SahasraResult<OtaStatusResponse> {
        let (busy_sessions, busy_reason) = self.evaluate_busy_guard().await?;
        let inner = self.inner.read().await.clone();
        Ok(self.build_status_response(&inner, busy_sessions, busy_reason))
    }

    /// Checks for available updates from `manifest_url`, `SAHASRA_OTA_MANIFEST_URL`, or GitHub Releases.
    pub async fn check(&self, req: OtaCheckRequest) -> SahasraResult<OtaCheckResponse> {
        let channel = {
            let mut inner = self.inner.write().await;
            if let Some(ch) = req.channel {
                inner.channel = ch;
            }
            inner.state = OtaState::Checking;
            inner.last_error = None;
            inner.channel
        };

        let manifest_url = resolve_manifest_url(req.manifest_url.as_deref());
        let manifest = match self.fetch_and_parse_manifest(&manifest_url).await {
            Ok(m) => m,
            Err(err) => {
                let mut inner = self.inner.write().await;
                inner.state = OtaState::Error;
                inner.last_error = Some(err.to_string());
                return Err(err);
            }
        };

        let normalized_latest = normalize_version(&manifest.version);
        let (artifact_url, sha256, signature_b64) = resolve_manifest_artifact(&manifest);
        let effective_channel = manifest.channel.unwrap_or(channel);

        let (current_version, update_available) = {
            let mut inner = self.inner.write().await;
            let current = inner.current_version.clone();
            let available = is_newer_version(&current, &normalized_latest);
            inner.channel = effective_channel;
            inner.available_version = if available {
                Some(normalized_latest.clone())
            } else {
                None
            };
            inner.last_manifest = Some(manifest.clone());
            inner.last_checked_at = Some(Utc::now());
            inner.last_error = None;
            if inner.staged_path.is_none() {
                inner.state = if available {
                    OtaState::UpdateAvailable
                } else {
                    OtaState::Idle
                };
            }
            (current, available)
        };

        let status = self.status().await?;
        Ok(OtaCheckResponse {
            current_version,
            latest_version: normalized_latest,
            update_available,
            channel: effective_channel,
            release_notes: manifest.release_notes,
            artifact_url,
            sha256,
            signature_b64,
            published_at: manifest.published_at,
            status,
        })
    }

    async fn resolve_stage_inputs(
        &self,
        req: OtaStageRequest,
    ) -> SahasraResult<ResolvedStageInput> {
        let fetched_manifest = if let Some(ref url) = req.manifest_url {
            Some(self.fetch_and_parse_manifest(url).await?)
        } else {
            self.inner.read().await.last_manifest.clone()
        };

        let (manifest_ver, manifest_url, manifest_sha, manifest_sig) =
            if let Some(ref m) = fetched_manifest {
                let (a_url, a_sha, a_sig) = resolve_manifest_artifact(m);
                (Some(normalize_version(&m.version)), a_url, a_sha, a_sig)
            } else {
                (None, None, None, None)
            };

        let version = req
            .version
            .as_deref()
            .map(normalize_version)
            .filter(|v| !v.is_empty())
            .or(manifest_ver)
            .ok_or_else(|| {
                SahasraError::InvalidConfig(
                    "OTA stage requires `version` (or a checked/supplied `manifest_url`)"
                        .to_owned(),
                )
            })?;
        validate_safe_version_segment(&version)?;

        let artifact_url = req
            .artifact_url
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
            .or(manifest_url)
            .ok_or_else(|| {
                SahasraError::InvalidConfig(
                    "OTA stage requires `artifact_url` (or a manifest containing one)".to_owned(),
                )
            })?;

        let expected_sha256 = req
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_ascii_lowercase)
            .or_else(|| manifest_sha.map(|s| s.trim().to_ascii_lowercase()));

        let signature_b64 = req
            .signature_b64
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| manifest_sig.filter(|s| !s.trim().is_empty()));

        let explicit_pubkey_b64 = req
            .public_key_b64
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| self.trusted_public_key_b64.clone());

        let verify_pubkey_b64 = explicit_pubkey_b64
            .clone()
            .or_else(|| self.effective_public_key_b64().map(ToOwned::to_owned));

        Ok(ResolvedStageInput {
            version,
            artifact_url,
            expected_sha256,
            signature_b64,
            explicit_pubkey_b64,
            verify_pubkey_b64,
        })
    }

    /// Downloads, verifies (SHA-256 + Ed25519 fail-closed), unpacks `.tar.gz`/`.zip` release
    /// archives (or stages raw executable binaries directly), and atomically stages the update.
    pub async fn stage(&self, req: OtaStageRequest) -> SahasraResult<OtaStageResponse> {
        let input = self.resolve_stage_inputs(req).await?;

        {
            let mut inner = self.inner.write().await;
            inner.state = OtaState::Staging;
            inner.last_error = None;
        }

        let staged_dir = self.ota_dir.join("staged").join(&input.version);
        let final_daemon_path = staged_dir.join("sahasrad");
        let final_cli_path = staged_dir.join("sahasra");
        let seq = self.temp_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let tmp_daemon_path = staged_dir.join(format!("sahasrad.tmp.{seq}"));
        let tmp_cli_path = staged_dir.join(format!("sahasra.tmp.{seq}"));

        let stage_res = self
            .download_verify_and_stage(
                &input,
                &staged_dir,
                &tmp_daemon_path,
                &final_daemon_path,
                &tmp_cli_path,
                &final_cli_path,
            )
            .await;

        let staged = match stage_res {
            Ok(ok) => ok,
            Err(err) => {
                let _ = fs::remove_file(&tmp_daemon_path);
                let _ = fs::remove_file(&tmp_cli_path);
                let mut inner = self.inner.write().await;
                inner.state = OtaState::Error;
                inner.last_error = Some(err.to_string());
                return Err(err);
            }
        };

        {
            let mut inner = self.inner.write().await;
            inner.state = OtaState::Staged;
            inner.staged_version = Some(input.version.clone());
            inner.staged_path = Some(final_daemon_path.clone());
            inner.staged_sha256 = Some(staged.artifact_sha256.clone());
            inner.staged_binary_sha256 = Some(staged.daemon_sha256);
            inner.staged_cli_path = staged.cli_path;
            inner.staged_cli_sha256 = staged.cli_sha256;
            inner.signature_verified = staged.signature_verified;
            inner.deferred_apply = false;
            inner.last_error = None;
        }

        let status = self.status().await?;
        Ok(OtaStageResponse {
            staged_version: input.version,
            staged_path: final_daemon_path.display().to_string(),
            sha256: staged.artifact_sha256,
            bytes_written: staged.bytes_written,
            signature_verified: staged.signature_verified,
            status,
        })
    }

    async fn download_verify_and_stage(
        &self,
        input: &ResolvedStageInput,
        staged_dir: &Path,
        tmp_daemon_path: &Path,
        final_daemon_path: &Path,
        tmp_cli_path: &Path,
        final_cli_path: &Path,
    ) -> SahasraResult<StagedReleaseOutcome> {
        let bytes = self
            .fetch_bytes(&input.artifact_url, MAX_ARTIFACT_BYTES)
            .await?;
        if bytes.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "downloaded OTA artifact is empty".to_owned(),
            ));
        }

        let artifact_sha256 = sha256_hex(&bytes);
        if let Some(expected) = input.expected_sha256.as_deref()
            && !ct_eq(artifact_sha256.as_bytes(), expected.as_bytes())
        {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA artifact SHA-256 mismatch: expected `{expected}`, computed `{artifact_sha256}`"
            )));
        }

        let signature_verified = match (
            input.explicit_pubkey_b64.as_deref(),
            input.verify_pubkey_b64.as_deref(),
            input.signature_b64.as_deref(),
        ) {
            (_, Some(pubkey), Some(sig)) => {
                verify_ota_ed25519_signature(&input.version, &artifact_sha256, sig, pubkey)?;
                true
            }
            (_, None, Some(_)) => {
                return Err(SahasraError::PolicyDenied(
                    "OTA signature_b64 was supplied without a trusted Ed25519 public key; refusing unverified signature"
                        .to_owned(),
                ));
            }
            (Some(_), _, None) => {
                return Err(SahasraError::PolicyDenied(
                    "OTA signature_b64 is required when a trusted Ed25519 public key is configured"
                        .to_owned(),
                ));
            }
            (None, _, None) => false,
        };

        let (daemon_sha256, cli_path, cli_sha256, bytes_written) = stage_verified_artifact(
            bytes,
            staged_dir.to_path_buf(),
            tmp_daemon_path.to_path_buf(),
            final_daemon_path.to_path_buf(),
            tmp_cli_path.to_path_buf(),
            final_cli_path.to_path_buf(),
        )
        .await?;

        Ok(StagedReleaseOutcome {
            artifact_sha256,
            daemon_sha256,
            cli_path,
            cli_sha256,
            bytes_written,
            signature_verified,
        })
    }

    /// Applies a staged update, deferring into `pending_idle_swap` with a background idle watcher
    /// when `defer_while_busy && !force` and active Takeover Hands or busy Schedules are present.
    pub async fn apply(self: &Arc<Self>, req: OtaApplyRequest) -> SahasraResult<OtaApplyResponse> {
        let (target_version, active_version) = {
            let inner = self.inner.read().await;
            let Some(ref staged_ver) = inner.staged_version else {
                return Err(SahasraError::InvalidConfig(
                    "no staged OTA update available; call POST /v1/system/update/stage first"
                        .to_owned(),
                ));
            };
            if inner.staged_path.is_none() {
                return Err(SahasraError::InvalidConfig(
                    "staged OTA binary path missing; re-stage the update".to_owned(),
                ));
            }
            (staged_ver.clone(), inner.current_version.clone())
        };

        let (busy_sessions, busy_reason) = self.evaluate_busy_guard().await?;
        if busy_sessions > 0 && req.defer_while_busy && !req.force {
            {
                let mut inner = self.inner.write().await;
                inner.state = OtaState::PendingIdleSwap;
                inner.deferred_apply = true;
                inner.last_error = None;
            }
            if !req.dry_run {
                self.spawn_idle_swap_watcher();
            }
            let status = self.status().await?;
            return Ok(OtaApplyResponse {
                applied: false,
                deferred: true,
                dry_run: req.dry_run,
                restart_scheduled: false,
                active_version,
                target_version,
                busy_sessions,
                busy_reason,
                checkpoint_path: None,
                backup_path: None,
                status,
            });
        }

        let mut resp = self
            .execute_atomic_swap(req.dry_run, busy_sessions, busy_reason)
            .await?;
        if req.restart_after_apply && resp.applied && !req.dry_run {
            resp.restart_scheduled = true;
        }
        Ok(resp)
    }

    fn spawn_idle_swap_watcher(self: &Arc<Self>) {
        if self
            .idle_watcher_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE_WATCHER_POLL_INTERVAL).await;
                let still_pending = {
                    let inner = manager.inner.read().await;
                    inner.deferred_apply && inner.state == OtaState::PendingIdleSwap
                };
                if !still_pending {
                    break;
                }
                match manager.evaluate_busy_guard().await {
                    Ok((0, _)) => {
                        if let Err(err) = manager.execute_atomic_swap(false, 0, None).await {
                            tracing::error!(error = %err, "deferred OTA idle swap failed");
                            let mut inner = manager.inner.write().await;
                            inner.state = OtaState::Error;
                            inner.deferred_apply = false;
                            inner.last_error = Some(err.to_string());
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "failed checking busy guard during idle OTA watch");
                    }
                }
            }
            manager.idle_watcher_running.store(false, Ordering::SeqCst);
        });
    }

    async fn prepare_atomic_swap(&self, dry_run: bool) -> SahasraResult<PreparedAtomicSwap> {
        let mut inner = self.inner.write().await;
        let Some(target_version) = inner.staged_version.clone() else {
            return Err(SahasraError::InvalidConfig(
                "no staged OTA version available for apply".to_owned(),
            ));
        };
        let Some(staged_path) = inner.staged_path.clone() else {
            return Err(SahasraError::InvalidConfig(
                "staged OTA binary path missing".to_owned(),
            ));
        };
        let expected_daemon_sha256 = inner
            .staged_binary_sha256
            .clone()
            .or_else(|| inner.staged_sha256.clone());
        let staged_cli_path = inner.staged_cli_path.clone();
        let expected_cli_sha256 = inner.staged_cli_sha256.clone();
        if !dry_run {
            inner.state = OtaState::Applying;
            inner.deferred_apply = false;
            inner.last_error = None;
        }
        Ok(PreparedAtomicSwap {
            from_version: inner.current_version.clone(),
            target_version,
            staged_path,
            expected_daemon_sha256,
            staged_cli_path,
            expected_cli_sha256,
        })
    }

    async fn execute_atomic_swap(
        &self,
        dry_run: bool,
        busy_sessions: usize,
        busy_reason: Option<String>,
    ) -> SahasraResult<OtaApplyResponse> {
        let prep = self.prepare_atomic_swap(dry_run).await?;

        recheck_staged_binary_integrity(&prep.staged_path, prep.expected_daemon_sha256.as_deref())
            .await?;
        if let Some(ref cli_staged) = prep.staged_cli_path {
            recheck_staged_binary_integrity(cli_staged, prep.expected_cli_sha256.as_deref())
                .await?;
        }

        // Write atomic Hot-Upgrade Checkpoint & flush schedules state to disk.
        let checkpoint_path = self
            .write_hot_upgrade_checkpoint(&prep.from_version, &prep.target_version)
            .await?;
        self.scheduler.persist_state().await?;

        if dry_run {
            let status = self.status().await?;
            return Ok(OtaApplyResponse {
                applied: false,
                deferred: false,
                dry_run: true,
                restart_scheduled: false,
                active_version: prep.from_version,
                target_version: prep.target_version,
                busy_sessions,
                busy_reason,
                checkpoint_path: Some(checkpoint_path.display().to_string()),
                backup_path: None,
                status,
            });
        }

        let target_binary = self.resolve_target_binary_path()?;
        let backup_path = backup_path_for(&target_binary);
        let cli_swap_plan = prep.staged_cli_path.and_then(|cli_staged| {
            sibling_cli_target_path(&target_binary).map(|cli_target| {
                let cli_backup = backup_path_for(&cli_target);
                (cli_staged, cli_target, cli_backup)
            })
        });

        let cli_backup_created = match swap_daemon_and_optional_cli(
            prep.staged_path,
            target_binary.clone(),
            backup_path.clone(),
            cli_swap_plan,
        )
        .await
        {
            Ok(cli_backup) => cli_backup,
            Err(err) => {
                let mut inner = self.inner.write().await;
                inner.state = OtaState::Error;
                inner.last_error = Some(err.to_string());
                return Err(err);
            }
        };

        {
            let mut inner = self.inner.write().await;
            inner.previous_version = Some(prep.from_version.clone());
            inner.current_version.clone_from(&prep.target_version);
            inner.state = OtaState::Idle;
            inner.available_version = None;
            inner.deferred_apply = false;
            inner.rollback_available = true;
            inner.previous_binary_path = Some(backup_path.clone());
            inner
                .previous_cli_binary_path
                .clone_from(&cli_backup_created);
            inner.last_error = None;
        }

        let default_enclave = self.backend.current_config().default_enclave;
        let _ = self
            .backend
            .record_system_audit(
                "system.ota.apply".to_owned(),
                default_enclave,
                serde_json::json!({
                    "from_version": prep.from_version,
                    "to_version": prep.target_version,
                    "target_binary": target_binary.display().to_string(),
                    "backup_path": backup_path.display().to_string(),
                    "cli_backup_path": cli_backup_created.as_ref().map(|p| p.display().to_string()),
                    "checkpoint_path": checkpoint_path.display().to_string(),
                }),
            )
            .await;

        let status = self.status().await?;
        Ok(OtaApplyResponse {
            applied: true,
            deferred: false,
            dry_run: false,
            restart_scheduled: false,
            active_version: prep.target_version.clone(),
            target_version: prep.target_version,
            busy_sessions,
            busy_reason: None,
            checkpoint_path: Some(checkpoint_path.display().to_string()),
            backup_path: Some(backup_path.display().to_string()),
            status,
        })
    }

    /// Atomically restores `<target>.prev` (and sibling CLI `.prev` when backed up) back to `<target>`
    /// and records a rollback audit event.
    pub async fn rollback(&self) -> SahasraResult<OtaRollbackResponse> {
        let (backup_path, cli_backup_path, restored_version, active_version) = {
            let inner = self.inner.read().await;
            let Some(backup) = inner.previous_binary_path.clone() else {
                return Err(SahasraError::InvalidConfig(
                    "no previous binary backup available for OTA rollback".to_owned(),
                ));
            };
            let restored = inner
                .previous_version
                .clone()
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
            (
                backup,
                inner.previous_cli_binary_path.clone(),
                restored,
                inner.current_version.clone(),
            )
        };

        if !backup_path.is_file() {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA rollback backup `{}` does not exist",
                backup_path.display()
            )));
        }
        if let Some(ref cli_backup) = cli_backup_path
            && !cli_backup.is_file()
        {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA CLI rollback backup `{}` does not exist",
                cli_backup.display()
            )));
        }

        let target_binary = self.resolve_target_binary_path()?;
        let cli_restore_plan = cli_backup_path.as_ref().and_then(|cli_backup| {
            sibling_cli_target_path(&target_binary)
                .map(|cli_target| (cli_backup.clone(), cli_target))
        });

        let target_copy = target_binary.clone();
        let backup_copy = backup_path.clone();

        tokio::task::spawn_blocking(move || -> SahasraResult<()> {
            atomic_install_binary(&backup_copy, &target_copy)?;
            if let Some((cli_backup, cli_target)) = cli_restore_plan {
                atomic_install_binary(&cli_backup, &cli_target)?;
            }
            Ok(())
        })
        .await
        .map_err(|err| SahasraError::Internal(format!("OTA rollback join error: {err}")))??;

        {
            let mut inner = self.inner.write().await;
            inner.current_version.clone_from(&restored_version);
            inner.state = OtaState::RolledBack;
            inner.deferred_apply = false;
            inner.last_error = None;
        }

        let default_enclave = self.backend.current_config().default_enclave;
        let _ = self
            .backend
            .record_system_audit(
                "system.ota.rollback".to_owned(),
                default_enclave,
                serde_json::json!({
                    "from_version": active_version,
                    "restored_version": restored_version,
                    "backup_path": backup_path.display().to_string(),
                    "cli_backup_path": cli_backup_path.as_ref().map(|p| p.display().to_string()),
                }),
            )
            .await;

        let status = self.status().await?;
        Ok(OtaRollbackResponse {
            rolled_back: true,
            restored_version,
            backup_path: backup_path.display().to_string(),
            status,
        })
    }

    /// Hot-reloads `sahasrad.toml` / `config.toml` and enclave `.toml` policies in-place with
    /// zero process restart and zero dropped Hands or WebSockets.
    pub async fn reload_config(
        &self,
        req: ConfigReloadRequest,
    ) -> SahasraResult<ConfigReloadResponse> {
        let config_path = req
            .config_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| self.default_config_path.clone());

        let new_config = if let Some(ref path) = config_path {
            if req.config_path.is_some() || path.exists() {
                let raw = tokio::fs::read_to_string(path).await.map_err(|err| {
                    SahasraError::InvalidConfig(format!(
                        "failed to read reload config `{}`: {err}",
                        path.display()
                    ))
                })?;
                GlobalConfig::from_toml_str(&raw)?
            } else {
                self.backend.current_config()
            }
        } else {
            self.backend.current_config()
        };

        let enclaves_dir = req
            .enclaves_dir
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| self.default_enclaves_dir.clone());

        let enclaves = if let Some(ref dir) = enclaves_dir {
            if req.enclaves_dir.is_some() && !dir.exists() {
                return Err(SahasraError::InvalidConfig(format!(
                    "enclaves_dir `{}` does not exist",
                    dir.display()
                )));
            }
            load_enclaves_from_dir(dir)?
        } else {
            Vec::new()
        };

        let enclaves_loaded = self
            .backend
            .reload_config(new_config.clone(), enclaves)
            .await?;

        let scripts_loaded = if let Some(ref scripts) = self.scripts {
            scripts.reload_from_disk().await?
        } else {
            0
        };

        let hands = self.backend.list_hands(HandListFilter::default()).await?;
        let active_hands_preserved = hands.iter().filter(|h| !h.state.is_terminal()).count();
        let reload_count = self.hot_reloads_count.fetch_add(1, Ordering::SeqCst) + 1;

        Ok(ConfigReloadResponse {
            reloaded: true,
            max_ram_mb: new_config.max_ram_mb,
            max_concurrent_hands: new_config.max_concurrent_hands,
            enclaves_loaded,
            scripts_loaded,
            reload_count,
            active_hands_preserved,
            reloaded_at: Utc::now(),
        })
    }

    async fn evaluate_busy_guard(&self) -> SahasraResult<(usize, Option<String>)> {
        let hands = self.backend.list_hands(HandListFilter::default()).await?;
        let takeover_hands = hands
            .iter()
            .filter(|h| !h.state.is_terminal() && h.interaction_mode == InteractionMode::Takeover)
            .count();
        let busy_schedules = self.scheduler.busy_task_count().await;
        let total = takeover_hands.saturating_add(busy_schedules);
        let reason = match (takeover_hands, busy_schedules) {
            (0, 0) => None,
            (h, 0) => Some(format!("{h} active Takeover hand(s)")),
            (0, s) => Some(format!(
                "{s} active payment/verification/executing schedule(s)"
            )),
            (h, s) => Some(format!(
                "{h} active Takeover hand(s) and {s} active payment/verification/executing schedule(s)"
            )),
        };
        Ok((total, reason))
    }

    async fn write_hot_upgrade_checkpoint(
        &self,
        from_version: &str,
        to_version: &str,
    ) -> SahasraResult<PathBuf> {
        let hands = self.backend.list_hands(HandListFilter::default()).await?;
        let active_hands = hands
            .into_iter()
            .filter(|h| !h.state.is_terminal())
            .map(|h| CheckpointedHandMeta {
                hand_id: h.hand_id,
                name: Some(h.name),
                enclave: h.enclave,
                url: h.url,
                engine_mode: h.engine_mode,
                state: h.state,
                interaction_mode: h.interaction_mode,
            })
            .collect();
        let schedules = self
            .scheduler
            .list_schedules()
            .await
            .into_iter()
            .filter(|s| !s.state.is_terminal())
            .collect();

        let checkpoint = HotUpgradeCheckpoint {
            created_at: Utc::now(),
            from_version: from_version.to_owned(),
            to_version: to_version.to_owned(),
            hands: active_hands,
            schedules,
        };
        let encoded = serde_json::to_vec_pretty(&checkpoint).map_err(|err| {
            SahasraError::Internal(format!("failed to serialize hot-upgrade checkpoint: {err}"))
        })?;
        let path = self.ota_dir.join("hot_upgrade_checkpoint.json");
        let path_copy = path.clone();
        tokio::task::spawn_blocking(move || atomic_write_file(&path_copy, &encoded))
            .await
            .map_err(|err| {
                SahasraError::Internal(format!("checkpoint write join error: {err}"))
            })??;
        Ok(path)
    }

    fn resolve_target_binary_path(&self) -> SahasraResult<PathBuf> {
        if let Some(ref explicit) = self.target_binary_override {
            return Ok(explicit.clone());
        }
        std::env::current_exe().map_err(|err| {
            SahasraError::Internal(format!(
                "failed to resolve current sahasrad executable: {err}"
            ))
        })
    }

    fn build_status_response(
        &self,
        inner: &OtaInnerState,
        busy_sessions: usize,
        busy_reason: Option<String>,
    ) -> OtaStatusResponse {
        OtaStatusResponse {
            current_version: inner.current_version.clone(),
            channel: inner.channel,
            state: inner.state,
            available_version: inner.available_version.clone(),
            staged_version: inner.staged_version.clone(),
            staged_path: inner.staged_path.as_ref().map(|p| p.display().to_string()),
            staged_sha256: inner.staged_sha256.clone(),
            signature_verified: inner.signature_verified,
            busy_sessions,
            busy_reason,
            deferred_apply: inner.deferred_apply,
            rollback_available: inner.rollback_available,
            previous_binary_path: inner
                .previous_binary_path
                .as_ref()
                .map(|p| p.display().to_string()),
            last_checked_at: inner.last_checked_at,
            last_error: inner.last_error.clone(),
            hot_reloads_count: self.hot_reloads_count.load(Ordering::Relaxed),
            last_recovery: inner.last_recovery.clone(),
        }
    }

    async fn fetch_and_parse_manifest(&self, manifest_url: &str) -> SahasraResult<OtaManifest> {
        let bytes = self.fetch_bytes(manifest_url, MAX_MANIFEST_BYTES).await?;
        parse_manifest_bytes(&bytes)
    }

    async fn fetch_bytes(&self, url: &str, max_bytes: usize) -> SahasraResult<Vec<u8>> {
        let trimmed = url.trim();
        if let Some(file_path) = parse_file_url(trimmed) {
            let bytes = tokio::fs::read(&file_path).await.map_err(|err| {
                SahasraError::InvalidConfig(format!(
                    "failed to read local OTA file `{}`: {err}",
                    file_path.display()
                ))
            })?;
            if bytes.len() > max_bytes {
                return Err(SahasraError::InvalidConfig(format!(
                    "OTA file `{}` exceeds size limit of {max_bytes} bytes",
                    file_path.display()
                )));
            }
            return Ok(bytes);
        }

        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let mut current_url = trimmed.to_owned();
            let started_https = current_url.starts_with("https://");
            let initial_authority = current_url
                .parse::<Uri>()
                .ok()
                .and_then(|u| u.authority().map(|a| a.as_str().to_owned()));
            let bearer_token = std::env::var("SAHASRA_OTA_AUTH_TOKEN")
                .ok()
                .or_else(|| std::env::var("GITHUB_TOKEN").ok())
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());

            for _hop in 0..=MAX_OTA_REDIRECTS {
                let uri: Uri = current_url.parse().map_err(|err| {
                    SahasraError::InvalidConfig(format!(
                        "invalid OTA HTTP(S) URL `{current_url}`: {err}"
                    ))
                })?;
                let same_origin_https = current_url.starts_with("https://")
                    && initial_authority.as_deref()
                        == uri.authority().map(hyper::http::uri::Authority::as_str);
                let mut builder = Request::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .header(
                        "user-agent",
                        concat!("sahasrad/", env!("CARGO_PKG_VERSION")),
                    )
                    .header(
                        "accept",
                        "application/vnd.github+json, application/json, application/octet-stream, */*",
                    );
                if same_origin_https && let Some(token) = bearer_token.as_deref() {
                    builder = builder.header("authorization", format!("Bearer {token}"));
                }
                let mut req = builder.body(Full::new(Bytes::new())).map_err(|err| {
                    SahasraError::ProtocolError(format!("build OTA request: {err}"))
                })?;
                apply_http_proxy_auth_if_needed(&mut req, None);

                let resp = tokio::time::timeout(HTTP_FETCH_TIMEOUT, self.http_client.request(req))
                    .await
                    .map_err(|_| {
                        SahasraError::ProtocolError(format!(
                            "OTA HTTP(S) fetch timed out for `{current_url}`"
                        ))
                    })?
                    .map_err(|err| {
                        SahasraError::ProtocolError(format!(
                            "OTA HTTP(S) fetch failed for `{current_url}`: {}",
                            format_error_chain(&err)
                        ))
                    })?;

                let status = resp.status();
                if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                    let Some(location) = resp
                        .headers()
                        .get(hyper::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return Err(SahasraError::ProtocolError(format!(
                            "OTA redirect from `{current_url}` missing Location header"
                        )));
                    };
                    if started_https && location.starts_with("http://") {
                        return Err(SahasraError::ProtocolError(format!(
                            "refusing insecure HTTPS->HTTP redirect during OTA fetch: `{location}`"
                        )));
                    }
                    if location.starts_with("http://") || location.starts_with("https://") {
                        current_url = location.to_owned();
                    } else if location.starts_with('/') {
                        let base: Uri = current_url.parse().map_err(|err| {
                            SahasraError::ProtocolError(format!(
                                "invalid redirect base `{current_url}`: {err}"
                            ))
                        })?;
                        let scheme = base.scheme_str().unwrap_or("https");
                        let authority = base
                            .authority()
                            .map(hyper::http::uri::Authority::as_str)
                            .ok_or_else(|| {
                            SahasraError::ProtocolError(format!(
                                "redirect base `{current_url}` missing authority"
                            ))
                        })?;
                        current_url = format!("{scheme}://{authority}{location}");
                    } else {
                        return Err(SahasraError::ProtocolError(format!(
                            "unsupported OTA redirect target `{location}`"
                        )));
                    }
                    continue;
                }

                if !status.is_success() {
                    return Err(SahasraError::ProtocolError(format!(
                        "OTA HTTP(S) fetch `{current_url}` returned HTTP {}",
                        status.as_u16()
                    )));
                }
                let collected = resp
                    .into_body()
                    .collect()
                    .await
                    .map_err(|err| {
                        SahasraError::ProtocolError(format!(
                            "failed reading OTA HTTP(S) body `{current_url}`: {err}"
                        ))
                    })?
                    .to_bytes();
                if collected.len() > max_bytes {
                    return Err(SahasraError::InvalidConfig(format!(
                        "OTA payload from `{current_url}` exceeds size limit of {max_bytes} bytes"
                    )));
                }
                return Ok(collected.to_vec());
            }

            return Err(SahasraError::ProtocolError(format!(
                "OTA fetch exceeded {MAX_OTA_REDIRECTS} redirects for `{trimmed}`"
            )));
        }

        Err(SahasraError::InvalidConfig(format!(
            "unsupported OTA URL scheme `{trimmed}`; expected http://, https://, or file://"
        )))
    }
}

async fn stage_verified_artifact(
    bytes: Vec<u8>,
    staged_dir: PathBuf,
    tmp_daemon_path: PathBuf,
    final_daemon_path: PathBuf,
    tmp_cli_path: PathBuf,
    final_cli_path: PathBuf,
) -> SahasraResult<(String, Option<PathBuf>, Option<String>, u64)> {
    tokio::task::spawn_blocking(move || -> SahasraResult<_> {
        let extracted = match detect_artifact_format(&bytes) {
            ArtifactFormat::TarGz => extract_tar_gz_binaries(&bytes)?,
            ArtifactFormat::Zip => extract_zip_binaries(&bytes)?,
            ArtifactFormat::RawBinary => ExtractedReleaseBinaries {
                daemon_bytes: bytes,
                cli_bytes: None,
            },
        };

        let daemon_sha = sha256_hex(&extracted.daemon_bytes);
        let cli_sha = extracted.cli_bytes.as_deref().map(sha256_hex);

        fs::create_dir_all(&staged_dir).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create OTA staging dir `{}`: {err}",
                staged_dir.display()
            ))
        })?;

        atomic_write_executable(
            &tmp_daemon_path,
            &final_daemon_path,
            &extracted.daemon_bytes,
        )?;

        let staged_cli = if let Some(ref cli_bytes) = extracted.cli_bytes {
            if let Err(err) = atomic_write_executable(&tmp_cli_path, &final_cli_path, cli_bytes) {
                let _ = fs::remove_file(&final_daemon_path);
                return Err(err);
            }
            Some(final_cli_path)
        } else {
            if final_cli_path.exists() {
                let _ = fs::remove_file(&final_cli_path);
            }
            None
        };

        let total_bytes = extracted
            .daemon_bytes
            .len()
            .saturating_add(extracted.cli_bytes.as_ref().map_or(0, Vec::len));
        let written = u64::try_from(total_bytes).unwrap_or(u64::MAX);
        Ok((daemon_sha, staged_cli, cli_sha, written))
    })
    .await
    .map_err(|err| SahasraError::Internal(format!("OTA extract/stage join error: {err}")))?
}

async fn swap_daemon_and_optional_cli(
    staged_daemon: PathBuf,
    target_daemon: PathBuf,
    backup_daemon: PathBuf,
    cli_swap_plan: Option<(PathBuf, PathBuf, PathBuf)>,
) -> SahasraResult<Option<PathBuf>> {
    tokio::task::spawn_blocking(move || -> SahasraResult<Option<PathBuf>> {
        let daemon_existed = target_daemon.exists();
        atomic_backup_and_swap(&target_daemon, &staged_daemon, &backup_daemon)?;

        let Some((cli_staged, cli_target, cli_backup)) = cli_swap_plan else {
            return Ok(None);
        };
        let cli_existed = cli_target.exists();
        if let Err(cli_err) = atomic_backup_and_swap(&cli_target, &cli_staged, &cli_backup) {
            // Roll back daemon binary automatically so dual-binary swap stays all-or-nothing.
            if daemon_existed && backup_daemon.is_file() {
                let _ = atomic_install_binary(&backup_daemon, &target_daemon);
            } else if !daemon_existed {
                let _ = fs::remove_file(&target_daemon);
            }
            return Err(cli_err);
        }
        Ok(if cli_existed && cli_backup.is_file() {
            Some(cli_backup)
        } else {
            None
        })
    })
    .await
    .map_err(|err| SahasraError::Internal(format!("OTA swap join error: {err}")))?
}

struct PreparedAtomicSwap {
    from_version: String,
    target_version: String,
    staged_path: PathBuf,
    expected_daemon_sha256: Option<String>,
    staged_cli_path: Option<PathBuf>,
    expected_cli_sha256: Option<String>,
}

struct StagedReleaseOutcome {
    artifact_sha256: String,
    daemon_sha256: String,
    cli_path: Option<PathBuf>,
    cli_sha256: Option<String>,
    bytes_written: u64,
    signature_verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtifactFormat {
    TarGz,
    Zip,
    RawBinary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveTargetBinary {
    Daemon,
    Cli,
}

struct ExtractedReleaseBinaries {
    daemon_bytes: Vec<u8>,
    cli_bytes: Option<Vec<u8>>,
}

const fn detect_artifact_format(bytes: &[u8]) -> ArtifactFormat {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        ArtifactFormat::TarGz
    } else if bytes.len() >= 4
        && bytes[0] == b'P'
        && bytes[1] == b'K'
        && bytes[2] == 3
        && bytes[3] == 4
    {
        ArtifactFormat::Zip
    } else {
        ArtifactFormat::RawBinary
    }
}

fn validate_and_classify_archive_path(
    raw_path: &str,
) -> SahasraResult<Option<ArchiveTargetBinary>> {
    if raw_path.contains('\0') {
        return Err(SahasraError::InvalidConfig(
            "OTA archive entry path contains NUL byte".to_owned(),
        ));
    }
    if raw_path.starts_with('/') || raw_path.starts_with('\\') {
        return Err(SahasraError::InvalidConfig(format!(
            "OTA archive entry path must not be absolute: `{raw_path}`"
        )));
    }
    let raw_bytes = raw_path.as_bytes();
    if raw_bytes.len() >= 2 && raw_bytes[0].is_ascii_alphabetic() && raw_bytes[1] == b':' {
        return Err(SahasraError::InvalidConfig(format!(
            "OTA archive entry path must not contain drive prefix: `{raw_path}`"
        )));
    }
    for component in Path::new(raw_path).components() {
        if matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA archive entry path contains forbidden traversal component: `{raw_path}`"
            )));
        }
    }

    let mut segments = Vec::new();
    for segment in raw_path.split(['/', '\\']) {
        if segment == ".." {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA archive entry path contains `..` traversal segment: `{raw_path}`"
            )));
        }
        if !segment.is_empty() && segment != "." {
            segments.push(segment);
        }
    }

    if raw_path.ends_with('/') || raw_path.ends_with('\\') {
        return Ok(None);
    }

    let file_name = match segments.as_slice() {
        [name] => *name,
        [top_dir, name] if *top_dir != "__MACOSX" => *name,
        _ => return Ok(None),
    };

    if file_name.eq_ignore_ascii_case("sahasrad") || file_name.eq_ignore_ascii_case("sahasrad.exe")
    {
        Ok(Some(ArchiveTargetBinary::Daemon))
    } else if file_name.eq_ignore_ascii_case("sahasra")
        || file_name.eq_ignore_ascii_case("sahasra.exe")
    {
        Ok(Some(ArchiveTargetBinary::Cli))
    } else {
        Ok(None)
    }
}

fn read_bounded_entry<R: std::io::Read>(
    reader: R,
    max_bytes: usize,
    entry_name: &str,
) -> SahasraResult<Vec<u8>> {
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    reader.take(limit).read_to_end(&mut buf).map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "failed reading OTA archive entry `{entry_name}`: {err}"
        ))
    })?;
    if buf.len() > max_bytes {
        return Err(SahasraError::InvalidConfig(format!(
            "OTA archive entry `{entry_name}` exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    if buf.is_empty() {
        return Err(SahasraError::InvalidConfig(format!(
            "OTA archive binary `{entry_name}` is empty"
        )));
    }
    Ok(buf)
}

fn extract_tar_gz_binaries(archive_bytes: &[u8]) -> SahasraResult<ExtractedReleaseBinaries> {
    let gz = GzDecoder::new(Cursor::new(archive_bytes)).take(MAX_ARCHIVE_STREAM_BYTES);
    let mut archive = TarArchive::new(gz);
    let entries = archive.entries().map_err(|err| {
        SahasraError::InvalidConfig(format!("failed to read OTA .tar.gz entries: {err}"))
    })?;

    let mut daemon_bytes: Option<Vec<u8>> = None;
    let mut cli_bytes: Option<Vec<u8>> = None;

    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            SahasraError::InvalidConfig(format!("corrupt entry in OTA .tar.gz archive: {err}"))
        })?;
        let raw_path = {
            let path_bytes = entry.path_bytes();
            if path_bytes.contains(&0) {
                return Err(SahasraError::InvalidConfig(
                    "OTA .tar.gz entry path contains NUL byte".to_owned(),
                ));
            }
            std::str::from_utf8(&path_bytes)
                .map_err(|err| {
                    SahasraError::InvalidConfig(format!(
                        "OTA .tar.gz entry path is not valid UTF-8: {err}"
                    ))
                })?
                .to_owned()
        };

        let target = validate_and_classify_archive_path(&raw_path)?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink()
            || entry_type.is_hard_link()
            || entry_type.is_fifo()
            || entry_type.is_character_special()
            || entry_type.is_block_special()
        {
            return Err(SahasraError::InvalidConfig(format!(
                "refusing unsafe non-regular tar entry `{raw_path}` ({entry_type:?})"
            )));
        }
        if entry_type.is_dir()
            || entry_type.is_pax_global_extensions()
            || entry_type.is_pax_local_extensions()
        {
            continue;
        }
        if !entry_type.is_file() {
            return Err(SahasraError::InvalidConfig(format!(
                "refusing unsupported tar entry type `{raw_path}` ({entry_type:?})"
            )));
        }

        let Some(target_kind) = target else {
            continue;
        };

        let declared_size = entry.header().size().map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "OTA .tar.gz entry `{raw_path}` has invalid size header: {err}"
            ))
        })?;
        if declared_size > MAX_ARTIFACT_BYTES_U64 {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA .tar.gz entry `{raw_path}` exceeds maximum size of {MAX_ARTIFACT_BYTES} bytes"
            )));
        }

        let extracted = read_bounded_entry(entry, MAX_ARTIFACT_BYTES, &raw_path)?;
        match target_kind {
            ArchiveTargetBinary::Daemon => {
                if daemon_bytes.is_some() {
                    return Err(SahasraError::InvalidConfig(
                        "OTA .tar.gz archive contains duplicate `sahasrad` binaries".to_owned(),
                    ));
                }
                daemon_bytes = Some(extracted);
            }
            ArchiveTargetBinary::Cli => {
                if cli_bytes.is_some() {
                    return Err(SahasraError::InvalidConfig(
                        "OTA .tar.gz archive contains duplicate `sahasra` binaries".to_owned(),
                    ));
                }
                cli_bytes = Some(extracted);
            }
        }
    }

    let daemon_bytes = daemon_bytes.ok_or_else(|| {
        SahasraError::InvalidConfig(
            "OTA .tar.gz archive does not contain a `sahasrad` executable".to_owned(),
        )
    })?;
    Ok(ExtractedReleaseBinaries {
        daemon_bytes,
        cli_bytes,
    })
}

fn extract_zip_binaries(archive_bytes: &[u8]) -> SahasraResult<ExtractedReleaseBinaries> {
    let mut archive = ZipArchive::new(Cursor::new(archive_bytes)).map_err(|err| {
        SahasraError::InvalidConfig(format!("failed to open OTA .zip archive: {err}"))
    })?;
    archive.validate_header_consistency().map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "OTA .zip archive failed header consistency verification: {err}"
        ))
    })?;

    let mut daemon_bytes: Option<Vec<u8>> = None;
    let mut cli_bytes: Option<Vec<u8>> = None;

    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed reading OTA .zip entry #{idx}: {err}"))
        })?;
        if entry.name_raw().contains(&0) {
            return Err(SahasraError::InvalidConfig(
                "OTA .zip entry path contains NUL byte".to_owned(),
            ));
        }
        let raw_path = entry
            .name()
            .map_err(|err| {
                SahasraError::InvalidConfig(format!(
                    "OTA .zip entry #{idx} has invalid filename: {err}"
                ))
            })?
            .into_owned();

        let target = validate_and_classify_archive_path(&raw_path)?;
        if entry.is_symlink() {
            return Err(SahasraError::InvalidConfig(format!(
                "refusing unsafe symlink entry `{raw_path}` in OTA .zip archive"
            )));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170_000;
            if file_type != 0 && file_type != 0o100_000 && file_type != 0o040_000 {
                return Err(SahasraError::InvalidConfig(format!(
                    "refusing unsafe special file mode {file_type:#o} for `{raw_path}` in OTA .zip archive"
                )));
            }
        }
        if entry.is_dir() {
            continue;
        }
        if !entry.is_file() {
            return Err(SahasraError::InvalidConfig(format!(
                "refusing non-regular entry `{raw_path}` in OTA .zip archive"
            )));
        }

        let Some(target_kind) = target else {
            continue;
        };

        if entry.size() > MAX_ARTIFACT_BYTES_U64 {
            return Err(SahasraError::InvalidConfig(format!(
                "OTA .zip entry `{raw_path}` exceeds maximum size of {MAX_ARTIFACT_BYTES} bytes"
            )));
        }

        let extracted = read_bounded_entry(entry, MAX_ARTIFACT_BYTES, &raw_path)?;
        match target_kind {
            ArchiveTargetBinary::Daemon => {
                if daemon_bytes.is_some() {
                    return Err(SahasraError::InvalidConfig(
                        "OTA .zip archive contains duplicate `sahasrad` binaries".to_owned(),
                    ));
                }
                daemon_bytes = Some(extracted);
            }
            ArchiveTargetBinary::Cli => {
                if cli_bytes.is_some() {
                    return Err(SahasraError::InvalidConfig(
                        "OTA .zip archive contains duplicate `sahasra` binaries".to_owned(),
                    ));
                }
                cli_bytes = Some(extracted);
            }
        }
    }

    let daemon_bytes = daemon_bytes.ok_or_else(|| {
        SahasraError::InvalidConfig(
            "OTA .zip archive does not contain a `sahasrad` executable".to_owned(),
        )
    })?;
    Ok(ExtractedReleaseBinaries {
        daemon_bytes,
        cli_bytes,
    })
}

fn atomic_write_executable(tmp_path: &Path, final_path: &Path, bytes: &[u8]) -> SahasraResult<()> {
    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create OTA staging dir `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    let write_res = (|| -> SahasraResult<()> {
        let mut file = fs::File::create(tmp_path).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create OTA temp file `{}`: {err}",
                tmp_path.display()
            ))
        })?;
        file.write_all(bytes).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to write OTA temp file `{}`: {err}",
                tmp_path.display()
            ))
        })?;
        file.sync_all().map_err(|err| {
            SahasraError::Internal(format!(
                "failed to sync OTA temp file `{}`: {err}",
                tmp_path.display()
            ))
        })?;
        drop(file);
        set_executable_permissions(tmp_path)?;
        fs::rename(tmp_path, final_path).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to atomically promote staged binary `{}` to `{}`: {err}",
                tmp_path.display(),
                final_path.display()
            ))
        })?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(tmp_path);
    }
    write_res
}

struct ResolvedStageInput {
    version: String,
    artifact_url: String,
    expected_sha256: Option<String>,
    signature_b64: Option<String>,
    explicit_pubkey_b64: Option<String>,
    verify_pubkey_b64: Option<String>,
}

fn parse_trusted_public_key_env(raw: Option<&str>) -> (Option<String>, bool) {
    let Some(trimmed) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return (None, false);
    };
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("disabled") {
        return (None, true);
    }
    (Some(trimmed.to_owned()), false)
}

async fn persist_recovery_and_remove_checkpoint(
    ota_dir: &Path,
    checkpoint_path: &Path,
    report: &HotUpgradeRecoveryReport,
) -> SahasraResult<()> {
    let report_encoded = serde_json::to_vec_pretty(report).map_err(|err| {
        SahasraError::Internal(format!("failed to serialize recovery report: {err}"))
    })?;
    let report_path = ota_dir.join(LAST_RECOVERY_FILE);
    let checkpoint_remove = checkpoint_path.to_path_buf();
    tokio::task::spawn_blocking(move || -> SahasraResult<()> {
        atomic_write_file(&report_path, &report_encoded)?;
        if checkpoint_remove.exists() {
            fs::remove_file(&checkpoint_remove).map_err(|err| {
                SahasraError::Internal(format!(
                    "failed removing consumed hot-upgrade checkpoint `{}`: {err}",
                    checkpoint_remove.display()
                ))
            })?;
        }
        Ok(())
    })
    .await
    .map_err(|err| SahasraError::Internal(format!("recovery persist join error: {err}")))?
}

fn load_policy_from_disk(ota_dir: &Path) -> OtaAutoPolicy {
    let path = ota_dir.join(OTA_POLICY_FILE);
    if !path.is_file() {
        return OtaAutoPolicy::default();
    }
    if let Some(mut policy) = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<OtaAutoPolicy>(&raw).ok())
    {
        policy.check_interval_secs = policy.check_interval_secs.max(MIN_CHECK_INTERVAL_SECS);
        policy
    } else {
        tracing::warn!(
            path = %path.display(),
            "failed parsing persisted OTA policy; falling back to defaults"
        );
        OtaAutoPolicy::default()
    }
}

fn load_last_recovery_from_disk(ota_dir: &Path) -> Option<HotUpgradeRecoveryReport> {
    let path = ota_dir.join(LAST_RECOVERY_FILE);
    if !path.is_file() {
        return None;
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<HotUpgradeRecoveryReport>(&raw).ok())
}

async fn recheck_staged_binary_integrity(
    staged_path: &Path,
    expected_sha256: Option<&str>,
) -> SahasraResult<()> {
    let staged_bytes = tokio::fs::read(staged_path).await.map_err(|err| {
        SahasraError::Internal(format!(
            "failed to read staged binary `{}` before apply: {err}",
            staged_path.display()
        ))
    })?;
    let rechecked_sha = sha256_hex(&staged_bytes);
    if let Some(recorded) = expected_sha256
        && !ct_eq(rechecked_sha.as_bytes(), recorded.as_bytes())
    {
        return Err(SahasraError::PolicyDenied(format!(
            "staged binary tampered on disk before apply (expected `{recorded}`, got `{rechecked_sha}`)"
        )));
    }
    Ok(())
}

/// Canonical Ed25519 signing payload for OTA artifacts: `sahasra-ota-v1:{version}:{sha256_hex}`.
pub fn canonical_ota_signing_message(version: &str, sha256_hex_str: &str) -> String {
    format!(
        "sahasra-ota-v1:{}:{}",
        normalize_version(version),
        sha256_hex_str.trim().to_ascii_lowercase()
    )
}

/// Verifies an Ed25519 signature over [`canonical_ota_signing_message`] using
/// `ed25519_dalek::VerifyingKey::verify_strict`.
pub fn verify_ota_ed25519_signature(
    version: &str,
    sha256_hex_str: &str,
    signature_b64: &str,
    public_key_b64: &str,
) -> SahasraResult<()> {
    let pubkey_raw = decode_flexible_base64(public_key_b64).map_err(|err| {
        SahasraError::PolicyDenied(format!("invalid base64 OTA Ed25519 public key: {err}"))
    })?;
    let pubkey_bytes: [u8; 32] = pubkey_raw.try_into().map_err(|_| {
        SahasraError::PolicyDenied("OTA Ed25519 public key must be exactly 32 bytes".to_owned())
    })?;
    let verifying_key = VerifyingKey::from_bytes(&pubkey_bytes).map_err(|err| {
        SahasraError::PolicyDenied(format!("invalid OTA Ed25519 public key point: {err}"))
    })?;

    let sig_raw = decode_flexible_base64(signature_b64).map_err(|err| {
        SahasraError::PolicyDenied(format!("invalid base64 OTA Ed25519 signature: {err}"))
    })?;
    let sig_bytes: [u8; 64] = sig_raw.try_into().map_err(|_| {
        SahasraError::PolicyDenied("OTA Ed25519 signature must be exactly 64 bytes".to_owned())
    })?;
    let signature = Signature::from_bytes(&sig_bytes);

    let message = canonical_ota_signing_message(version, sha256_hex_str);
    verifying_key
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|err| {
            SahasraError::PolicyDenied(format!("OTA Ed25519 signature verification failed: {err}"))
        })
}

fn decode_flexible_base64(raw: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let trimmed = raw.trim();
    STANDARD
        .decode(trimmed)
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| URL_SAFE_NO_PAD.decode(trimmed))
}

fn resolve_manifest_url(explicit: Option<&str>) -> String {
    if let Some(url) = explicit.map(str::trim).filter(|u| !u.is_empty()) {
        return url.to_owned();
    }
    if let Ok(env_url) = std::env::var(OTA_MANIFEST_URL_ENV) {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    DEFAULT_GITHUB_RELEASE_URL.to_owned()
}

fn parse_file_url(raw: &str) -> Option<PathBuf> {
    let rest = raw.strip_prefix("file://")?;
    let path_str = rest.strip_prefix("localhost").unwrap_or(rest);
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

fn parse_manifest_bytes(bytes: &[u8]) -> SahasraResult<OtaManifest> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|err| {
        SahasraError::InvalidConfig(format!("failed to parse OTA manifest JSON: {err}"))
    })?;

    // Normalize GitHub Releases API payloads (`tag_name` + `assets[]`).
    if value.get("tag_name").is_some() && value.get("version").is_none() {
        let tag_name = value["tag_name"]
            .as_str()
            .map(normalize_version)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                SahasraError::InvalidConfig(
                    "GitHub release payload missing non-empty `tag_name`".to_owned(),
                )
            })?;
        let release_notes = value["body"].as_str().map(ToOwned::to_owned);
        let published_at = value["published_at"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let channel = if value["prerelease"].as_bool() == Some(true) {
            Some(OtaChannel::Beta)
        } else {
            Some(OtaChannel::Stable)
        };
        let artifact_url = select_github_asset_url(&value);

        return Ok(OtaManifest {
            version: tag_name,
            channel,
            release_notes,
            artifact_url,
            sha256: None,
            signature_b64: None,
            published_at,
            artifacts: BTreeMap::new(),
        });
    }

    let mut manifest: OtaManifest = serde_json::from_value(value).map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid OTA manifest schema: {err}"))
    })?;
    manifest.version = normalize_version(&manifest.version);
    if manifest.version.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "OTA manifest `version` must not be empty".to_owned(),
        ));
    }
    Ok(manifest)
}

fn is_desktop_installer_asset(lower_name: &str) -> bool {
    lower_name.contains("sahasra-desk")
        || Path::new(lower_name).extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("dmg")
                || ext.eq_ignore_ascii_case("msi")
                || ext.eq_ignore_ascii_case("deb")
                || ext.eq_ignore_ascii_case("appimage")
        })
        || lower_name.ends_with("-setup.exe")
}

fn select_github_asset_url(value: &serde_json::Value) -> Option<String> {
    let assets = value.get("assets")?.as_array()?;
    select_github_asset_url_for(assets, std::env::consts::OS, std::env::consts::ARCH)
}

fn select_github_asset_url_for(
    assets: &[serde_json::Value],
    target_os: &str,
    target_arch: &str,
) -> Option<String> {
    let matches_platform = |asset: &&serde_json::Value, exclude_desk: bool| -> bool {
        let name = asset["name"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let os_match = name.contains(target_os)
            || (target_os == "macos" && (name.contains("darwin") || name.contains("apple")));
        let arch_match = name.contains(target_arch)
            || (target_arch == "aarch64" && name.contains("arm64"))
            || (target_arch == "x86_64" && (name.contains("amd64") || name.contains("x64")));
        let is_metadata_sidecar = Path::new(&name).extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("sha256")
                || ext.eq_ignore_ascii_case("sig")
                || ext.eq_ignore_ascii_case("json")
                || ext.eq_ignore_ascii_case("txt")
        });
        os_match
            && arch_match
            && !is_metadata_sidecar
            && (!exclude_desk || !is_desktop_installer_asset(&name))
    };

    let matching = assets
        .iter()
        .find(|asset| matches_platform(asset, true))
        .or_else(|| assets.iter().find(|asset| matches_platform(asset, false)));

    matching
        .or_else(|| assets.first())
        .and_then(|asset| asset["browser_download_url"].as_str())
        .map(ToOwned::to_owned)
}

fn candidate_platform_keys_for(os: &str, arch: &str) -> Vec<String> {
    let mut keys = Vec::new();
    match (os, arch) {
        ("macos", "aarch64") => {
            keys.push("aarch64-apple-darwin".to_owned());
            keys.push("darwin-arm64".to_owned());
            keys.push("macos-aarch64".to_owned());
            keys.push("macos-arm64".to_owned());
        }
        ("macos", "x86_64") => {
            keys.push("x86_64-apple-darwin".to_owned());
            keys.push("darwin-x86_64".to_owned());
            keys.push("macos-x86_64".to_owned());
        }
        ("linux", "x86_64") => {
            keys.push("x86_64-unknown-linux-gnu".to_owned());
            keys.push("linux-x86_64".to_owned());
            keys.push("linux-amd64".to_owned());
        }
        ("linux", "aarch64") => {
            keys.push("aarch64-unknown-linux-gnu".to_owned());
            keys.push("linux-aarch64".to_owned());
            keys.push("linux-arm64".to_owned());
        }
        ("windows", "x86_64") => {
            keys.push("x86_64-pc-windows-msvc".to_owned());
            keys.push("windows-x86_64".to_owned());
            keys.push("windows-amd64".to_owned());
        }
        ("windows", "aarch64") => {
            keys.push("aarch64-pc-windows-msvc".to_owned());
            keys.push("windows-aarch64".to_owned());
            keys.push("windows-arm64".to_owned());
        }
        _ => {}
    }
    let generic = format!("{os}-{arch}");
    if !keys.contains(&generic) {
        keys.push(generic);
    }
    keys
}

fn resolve_manifest_artifact(
    manifest: &OtaManifest,
) -> (Option<String>, Option<String>, Option<String>) {
    resolve_manifest_artifact_for(manifest, std::env::consts::OS, std::env::consts::ARCH)
}

fn resolve_manifest_artifact_for(
    manifest: &OtaManifest,
    os: &str,
    arch: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    for key in candidate_platform_keys_for(os, arch) {
        if let Some(entry) = manifest.artifacts.get(&key) {
            return (
                Some(entry.url.clone()),
                entry.sha256.clone().or_else(|| manifest.sha256.clone()),
                entry
                    .signature_b64
                    .clone()
                    .or_else(|| manifest.signature_b64.clone()),
            );
        }
    }
    (
        manifest.artifact_url.clone(),
        manifest.sha256.clone(),
        manifest.signature_b64.clone(),
    )
}

fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_owned()
}

fn validate_safe_version_segment(version: &str) -> SahasraResult<()> {
    if version.is_empty()
        || version.contains('/')
        || version.contains('\\')
        || version.contains("..")
        || version
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(SahasraError::InvalidConfig(format!(
            "invalid OTA version identifier `{version}`"
        )));
    }
    Ok(())
}

fn parse_semver_tuple(version: &str) -> Option<(u64, u64, u64, bool)> {
    let normalized = normalize_version(version);
    let (core, is_prerelease) = match normalized.split_once('-') {
        Some((prefix, _)) => (prefix, true),
        None => (normalized.as_str(), false),
    };
    let core = core.split_once('+').map_or(core, |(prefix, _)| prefix);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, is_prerelease))
}

fn is_newer_version(current: &str, candidate: &str) -> bool {
    let cur = normalize_version(current);
    let cand = normalize_version(candidate);
    if cur == cand {
        return false;
    }
    match (parse_semver_tuple(&cur), parse_semver_tuple(&cand)) {
        (Some((c_maj, c_min, c_pat, c_pre)), Some((n_maj, n_min, n_pat, n_pre))) => {
            match (n_maj, n_min, n_pat).cmp(&(c_maj, c_min, c_pat)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => c_pre && !n_pre,
            }
        }
        _ => cand > cur,
    }
}

fn backup_path_for(target_binary: &Path) -> PathBuf {
    PathBuf::from(format!("{}.prev", target_binary.display()))
}

fn sibling_cli_target_path(target_binary: &Path) -> Option<PathBuf> {
    let parent = target_binary.parent()?;
    let uses_exe = target_binary
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        || cfg!(windows);
    let cli_name = if uses_exe { "sahasra.exe" } else { "sahasra" };
    let candidate = parent.join(cli_name);
    if candidate == target_binary {
        None
    } else {
        Some(candidate)
    }
}

fn is_replace_in_use_error(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        if matches!(err.raw_os_error(), Some(5 | 32 | 183)) {
            return true;
        }
    }
    false
}

fn next_old_displace_path(dst: &Path) -> PathBuf {
    let primary = PathBuf::from(format!("{}.old.tmp", dst.display()));
    if !primary.exists() || fs::remove_file(&primary).is_ok() {
        return primary;
    }
    let pid = std::process::id();
    let nanos = Utc::now().timestamp_nanos_opt().unwrap_or_default();
    PathBuf::from(format!("{}.old.{pid}.{nanos}.tmp", dst.display()))
}

fn replace_file_windows_safe(tmp_path: &Path, dst: &Path) -> SahasraResult<()> {
    match fs::rename(tmp_path, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if dst.exists() && is_replace_in_use_error(&rename_err) {
                let old_tmp = next_old_displace_path(dst);
                if let Err(displace_err) = fs::rename(dst, &old_tmp) {
                    let _ = fs::remove_file(tmp_path);
                    return Err(SahasraError::Internal(format!(
                        "failed to displace `{}` to `{}` before atomic replace: {displace_err} (initial rename error: {rename_err})",
                        dst.display(),
                        old_tmp.display()
                    )));
                }
                if let Err(promote_err) = fs::rename(tmp_path, dst) {
                    let _ = fs::rename(&old_tmp, dst);
                    let _ = fs::remove_file(tmp_path);
                    return Err(SahasraError::Internal(format!(
                        "failed to replace `{}` with `{}` after displacement: {promote_err}",
                        dst.display(),
                        tmp_path.display()
                    )));
                }
                // Best-effort cleanup; on Windows a running `.exe` stays locked until exit.
                let _ = fs::remove_file(&old_tmp);
                return Ok(());
            }
            let _ = fs::remove_file(tmp_path);
            Err(SahasraError::Internal(format!(
                "failed to atomically replace `{}` with `{}`: {rename_err}",
                dst.display(),
                tmp_path.display()
            )))
        }
    }
}

fn atomic_backup_and_swap(
    target_binary: &Path,
    staged_binary: &Path,
    backup_path: &Path,
) -> SahasraResult<()> {
    if let Some(parent) = target_binary.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    let swap_tmp = PathBuf::from(format!("{}.swap.tmp", target_binary.display()));
    fs::copy(staged_binary, &swap_tmp).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to copy `{}` to `{}`: {err}",
            staged_binary.display(),
            swap_tmp.display()
        ))
    })?;
    if let Err(err) = set_executable_permissions(&swap_tmp) {
        let _ = fs::remove_file(&swap_tmp);
        return Err(err);
    }
    if target_binary.exists()
        && let Err(err) = atomic_install_binary(target_binary, backup_path)
    {
        let _ = fs::remove_file(&swap_tmp);
        return Err(err);
    }
    replace_file_windows_safe(&swap_tmp, target_binary)
}

fn atomic_install_binary(src: &Path, dst: &Path) -> SahasraResult<()> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    let tmp_path = PathBuf::from(format!("{}.swap.tmp", dst.display()));
    fs::copy(src, &tmp_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to copy `{}` to `{}`: {err}",
            src.display(),
            tmp_path.display()
        ))
    })?;
    if let Err(err) = set_executable_permissions(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    replace_file_windows_safe(&tmp_path, dst)
}

fn atomic_write_file(path: &Path, bytes: &[u8]) -> SahasraResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    let tmp_path = PathBuf::from(format!("{}.tmp", path.display()));
    let mut file = fs::File::create(&tmp_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create temp file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    file.write_all(bytes).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to write temp file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    file.sync_all().map_err(|err| {
        SahasraError::Internal(format!(
            "failed to sync temp file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    drop(file);
    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        SahasraError::Internal(format!(
            "failed to atomically rename `{}` to `{}`: {err}",
            tmp_path.display(),
            path.display()
        ))
    })?;
    Ok(())
}

fn set_executable_permissions(path: &Path) -> SahasraResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to set 0755 permissions on `{}`: {err}",
                path.display()
            ))
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Deterministically loads and validates all enclave `.toml` configs (`*.toml` and `*/enclave.toml`)
/// from `enclaves_dir`.
pub fn load_enclaves_from_dir(enclaves_dir: &Path) -> SahasraResult<Vec<EnclaveConfig>> {
    if !enclaves_dir.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(enclaves_dir).map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "failed to read enclaves directory `{}`: {err}",
            enclaves_dir.display()
        ))
    })?;

    let mut toml_paths = Vec::new();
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

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    #[test]
    fn semver_comparison_and_github_manifest_normalization() {
        assert!(is_newer_version("1.0.1", "1.0.2"));
        assert!(is_newer_version("v1.0.1", "v1.1.0"));
        assert!(is_newer_version("1.1.0-beta.1", "1.1.0"));
        assert!(!is_newer_version("1.0.1", "1.0.1"));
        assert!(!is_newer_version("1.0.2", "1.0.1"));

        let gh = serde_json::json!({
            "tag_name": "v1.2.0",
            "body": "Turbo Hybrid Protocol release",
            "prerelease": false,
            "published_at": "2026-12-01T00:00:00Z",
            "assets": [
                {
                    "name": "sahasrad-macos-aarch64",
                    "browser_download_url": "https://example.invalid/sahasrad-macos-aarch64"
                }
            ]
        });
        let manifest = parse_manifest_bytes(&serde_json::to_vec(&gh).expect("serialize"))
            .expect("parse github manifest");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.channel, Some(OtaChannel::Stable));
        assert!(manifest.artifact_url.is_some());
    }

    #[test]
    fn ed25519_ota_signature_verification_is_strict_and_fail_closed() {
        let signing_key = SigningKey::from_bytes(&[0x42_u8; 32]);
        let pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
        let sha = sha256_hex(b"sahasrad-v1.1.0-binary");
        let msg = canonical_ota_signing_message("1.1.0", &sha);
        let sig = signing_key.sign(msg.as_bytes());
        let sig_b64 = STANDARD.encode(sig.to_bytes());

        assert!(verify_ota_ed25519_signature("1.1.0", &sha, &sig_b64, &pubkey_b64).is_ok());
        // URL-safe no-pad also decodes cleanly.
        let sig_url = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        assert!(verify_ota_ed25519_signature("1.1.0", &sha, &sig_url, &pubkey_b64).is_ok());

        // Tampered version or hash must fail closed.
        assert!(verify_ota_ed25519_signature("1.1.1", &sha, &sig_b64, &pubkey_b64).is_err());
        assert!(
            verify_ota_ed25519_signature("1.1.0", &sha256_hex(b"tampered"), &sig_b64, &pubkey_b64)
                .is_err()
        );
    }

    #[test]
    fn github_asset_selector_prefers_daemon_archive_over_desktop_installer_and_matches_triples() {
        let assets = vec![
            serde_json::json!({
                "name": "SHA256SUMS.txt",
                "browser_download_url": "https://example.invalid/SHA256SUMS.txt"
            }),
            serde_json::json!({
                "name": "sahasra-desk-v1.1.0-darwin-arm64.dmg",
                "browser_download_url": "https://example.invalid/sahasra-desk-v1.1.0-darwin-arm64.dmg"
            }),
            serde_json::json!({
                "name": "sahasra-desk-v1.1.0-windows-x86_64.msi",
                "browser_download_url": "https://example.invalid/sahasra-desk-v1.1.0-windows-x86_64.msi"
            }),
            serde_json::json!({
                "name": "sahasra-v1.1.0-darwin-arm64.tar.gz",
                "browser_download_url": "https://example.invalid/sahasra-v1.1.0-darwin-arm64.tar.gz"
            }),
            serde_json::json!({
                "name": "sahasra-v1.1.0-linux-aarch64.tar.gz",
                "browser_download_url": "https://example.invalid/sahasra-v1.1.0-linux-aarch64.tar.gz"
            }),
            serde_json::json!({
                "name": "sahasra-v1.1.0-windows-x86_64.zip",
                "browser_download_url": "https://example.invalid/sahasra-v1.1.0-windows-x86_64.zip"
            }),
        ];

        assert_eq!(
            select_github_asset_url_for(&assets, "macos", "aarch64").as_deref(),
            Some("https://example.invalid/sahasra-v1.1.0-darwin-arm64.tar.gz")
        );
        assert_eq!(
            select_github_asset_url_for(&assets, "linux", "aarch64").as_deref(),
            Some("https://example.invalid/sahasra-v1.1.0-linux-aarch64.tar.gz")
        );
        assert_eq!(
            select_github_asset_url_for(&assets, "windows", "x86_64").as_deref(),
            Some("https://example.invalid/sahasra-v1.1.0-windows-x86_64.zip")
        );

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "aarch64-apple-darwin".to_owned(),
            OtaPlatformArtifact {
                url: "https://example.invalid/local-darwin.tar.gz".to_owned(),
                sha256: Some("abc123".to_owned()),
                signature_b64: None,
            },
        );
        let manifest = OtaManifest {
            version: "1.1.0".to_owned(),
            channel: Some(OtaChannel::Stable),
            release_notes: None,
            artifact_url: None,
            sha256: None,
            signature_b64: None,
            published_at: None,
            artifacts,
        };
        let (url, sha, _) = resolve_manifest_artifact_for(&manifest, "macos", "aarch64");
        assert_eq!(
            url.as_deref(),
            Some("https://example.invalid/local-darwin.tar.gz")
        );
        assert_eq!(sha.as_deref(), Some("abc123"));
    }

    #[test]
    fn official_embedded_ota_public_key_decodes_cleanly_and_enforces_strict_verification() {
        // 1. Official embedded verifying key must decode to a valid 32-byte Ed25519 point.
        let raw = decode_flexible_base64(OFFICIAL_OTA_PUBLIC_KEY_B64).expect("valid base64");
        let key_bytes: [u8; 32] = raw.try_into().expect("32-byte Ed25519 public key");
        assert!(VerifyingKey::from_bytes(&key_bytes).is_ok());

        // 2. Canonical v1.3.0 signing message & strict Ed25519 verification + tamper fail-closed.
        let signing_key = SigningKey::from_bytes(&[0x73_u8; 32]);
        let custom_pubkey_b64 = STANDARD.encode(signing_key.verifying_key().to_bytes());
        let sha = sha256_hex(b"sahasrad-v1.3.0-official-release-artifact");
        let msg = canonical_ota_signing_message("1.3.0", &sha);
        assert_eq!(msg, format!("sahasra-ota-v1:1.3.0:{sha}"));

        let sig_bytes = signing_key.sign(msg.as_bytes()).to_bytes();
        let sig_b64 = STANDARD.encode(sig_bytes);

        // Passes cleanly against its matching verifying key.
        assert!(verify_ota_ed25519_signature("1.3.0", &sha, &sig_b64, &custom_pubkey_b64).is_ok());

        // Tampered version, sha256, signature bytes, or wrong key (OFFICIAL_OTA_PUBLIC_KEY_B64)
        // must all fail closed.
        assert!(verify_ota_ed25519_signature("1.3.1", &sha, &sig_b64, &custom_pubkey_b64).is_err());
        assert!(
            verify_ota_ed25519_signature(
                "1.3.0",
                &sha256_hex(b"tampered-v1.3.0"),
                &sig_b64,
                &custom_pubkey_b64,
            )
            .is_err()
        );
        let mut flipped = sig_bytes;
        flipped[0] ^= 0xFF;
        let bad_sig_b64 = STANDARD.encode(flipped);
        assert!(
            verify_ota_ed25519_signature("1.3.0", &sha, &bad_sig_b64, &custom_pubkey_b64).is_err()
        );
        assert!(
            verify_ota_ed25519_signature("1.3.0", &sha, &sig_b64, OFFICIAL_OTA_PUBLIC_KEY_B64)
                .is_err()
        );

        // 3. Env parsing & unsigned dev mode sentinel handling.
        assert_eq!(parse_trusted_public_key_env(None), (None, false));
        assert_eq!(parse_trusted_public_key_env(Some("  ")), (None, false));
        assert_eq!(parse_trusted_public_key_env(Some("none")), (None, true));
        assert_eq!(parse_trusted_public_key_env(Some("DISABLED")), (None, true));
        assert_eq!(
            parse_trusted_public_key_env(Some(OFFICIAL_OTA_PUBLIC_KEY_B64)),
            (Some(OFFICIAL_OTA_PUBLIC_KEY_B64.to_owned()), false)
        );
    }

    #[test]
    fn archive_path_validator_and_sibling_cli_resolution() {
        assert_eq!(
            validate_and_classify_archive_path("sahasrad").expect("root daemon"),
            Some(ArchiveTargetBinary::Daemon)
        );
        assert_eq!(
            validate_and_classify_archive_path("./sahasra").expect("dot-slash cli"),
            Some(ArchiveTargetBinary::Cli)
        );
        assert_eq!(
            validate_and_classify_archive_path("sahasra-v1.3.0/sahasrad.exe")
                .expect("prefixed exe daemon"),
            Some(ArchiveTargetBinary::Daemon)
        );
        assert_eq!(
            validate_and_classify_archive_path("sahasra-v1.3.0/sahasra.exe")
                .expect("prefixed exe cli"),
            Some(ArchiveTargetBinary::Cli)
        );
        assert_eq!(
            validate_and_classify_archive_path("__MACOSX/sahasrad").expect("macosx resource fork"),
            None
        );
        assert_eq!(
            validate_and_classify_archive_path("a/b/sahasrad").expect("deep nested ignored"),
            None
        );

        assert!(validate_and_classify_archive_path("../../evil").is_err());
        assert!(validate_and_classify_archive_path("top/../../evil").is_err());
        assert!(validate_and_classify_archive_path("/etc/passwd").is_err());
        assert!(validate_and_classify_archive_path("\\Windows\\System32\\sahasrad.exe").is_err());
        assert!(validate_and_classify_archive_path("C:\\sahasrad.exe").is_err());
        assert!(validate_and_classify_archive_path("bad\0name").is_err());

        if !cfg!(windows) {
            assert_eq!(
                sibling_cli_target_path(Path::new("/tmp/bin/sahasrad")),
                Some(PathBuf::from("/tmp/bin/sahasra"))
            );
        }
        assert_eq!(
            sibling_cli_target_path(Path::new("/tmp/bin/sahasrad.exe")),
            Some(PathBuf::from("/tmp/bin/sahasra.exe"))
        );
    }
}
