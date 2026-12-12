//! Zero-Browser Scriptable Engine (`ScriptHand` + Multi-Step `ProtocolPipeline`)
//! and Hot-Reloadable Script Registry for `sahasrad`.
//!
//! Core paradigm — **Zero-Browser First**:
//! - Runs pure-Rust multi-step HTTP protocol pipelines ([`ScriptKind::ProtocolPipeline`]) and
//!   external script runtimes (`python3`, `bun`, `node`, `sh`) with **0 Chromium processes**
//!   (~2–8 MiB RAM).
//! - Materializes a pooled Full Chromium Hand **only** on demand when a step or script
//!   explicitly emits [`ScriptHandoffAction::HandoffPayment`] or
//!   [`ScriptHandoffAction::HaltVerification`] (and `materialize_browser_on_handoff == true`).
//! - **Non-negotiable safety & compliance**:
//!   - Every outbound HTTP request in `ProtocolPipeline` passes Enclave `NetPolicyGuard`
//!     domain/proxy policy before leaving the daemon.
//!   - Never attempts to solve, bypass, or defeat CAPTCHAs or anti-bot gates. Any HTTP `403`,
//!     challenge header (`cf-mitigated`, `x-captcha`, `x-captcha-required`, `x-bot-challenge`,
//!     `x-waf-challenge`), CAPTCHA keyword in body, or script `"action": "halt_verification"`
//!     halts immediately in fail-closed `HaltVerification` (`Takeover`).
//!   - Never auto-pays or submits payment credentials; payment handoffs always pause in
//!     zero-restart `Takeover`.
//!   - Secrets resolved via `{{env:...}}` or `{{hmac_sha256:...}}` are tracked and scrubbed to
//!     `"[REDACTED]"` in all telemetry, logs, and errors.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fmt::Write as _;
use std::fs;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Method, Request, Uri};
use sahasra_core::{
    CreateHandRequest, EngineMode, HandId, HandState, InteractionMode, PolicyAction, SahasraError,
    SahasraResult, TakeoverRequest, sha256_bytes, sha256_hex, validate_enclave_name,
};
use sahasra_net::{
    EnvProxyHttpsClient, apply_http_proxy_auth_if_needed, build_env_proxy_https_client,
    format_error_chain,
};
use sahasra_proto::CookieRecord;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::RwLock;

use crate::backend::{ControlPlaneBackend, NavigateAction, NavigateRequest, ResumeRequest};
use crate::integrations::NetPolicyGuard;
use crate::phase456::MigrateRequest;
use crate::scheduler::{
    DEFAULT_CAPTCHA_GUARD_KEYWORDS, detect_protocol_challenge, dispatch_desktop_notification,
    extract_json_path, parse_set_cookie_headers, resolve_relative_url,
};

const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 15_000;
const MIN_SCRIPT_TIMEOUT_MS: u64 = 100;
const MAX_SCRIPT_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_STEP_TIMEOUT_MS: u64 = 10_000;
const MAX_PIPELINE_BODY_BYTES: usize = 1024 * 1024;
const MAX_SCRIPT_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_TEMPLATE_DEPTH: usize = 16;

type ScriptHttpClient = EnvProxyHttpsClient<Full<Bytes>>;

static UUID_SEQ: AtomicU64 = AtomicU64::new(0);

const fn default_true() -> bool {
    true
}

fn default_get_method() -> String {
    "GET".to_owned()
}

const fn default_status_min() -> u16 {
    200
}

const fn default_status_max() -> u16 {
    299
}

/// Execution runtime for a managed or inline Sahasra script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKind {
    /// Zero-browser pure-Rust multi-step HTTP protocol pipeline.
    #[default]
    ProtocolPipeline,
    /// Python 3 script executed via `python3`.
    Python,
    /// TypeScript / JavaScript script executed via `bun`.
    Bun,
    /// JavaScript script executed via `node`.
    Node,
    /// POSIX shell script executed via `sh`.
    Shell,
}

impl ScriptKind {
    const fn interpreter(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::ProtocolPipeline => None,
            Self::Python => Some(("python3", "py")),
            Self::Bun => Some(("bun", "ts")),
            Self::Node => Some(("node", "js")),
            Self::Shell => Some(("sh", "sh")),
        }
    }
}

/// Provenance of a registered script in [`ScriptManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptSource {
    /// Built-in template shipped with `sahasrad`.
    Builtin,
    /// User-defined script stored under `<scripts_dir>/*.json`.
    User,
}

/// Structured handoff action returned by a `ProtocolPipeline` or external `ScriptHand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptHandoffAction {
    /// Completed without requiring human browser interaction.
    #[default]
    Done,
    /// Reached checkout/payment stage — pause for human review & payment in `Takeover`.
    HandoffPayment,
    /// Detected CAPTCHA/anti-bot verification gate — halt fail-closed in `Takeover`.
    HaltVerification,
    /// Transient condition not yet met; caller/scheduler may retry later.
    Retry,
}

/// Single HTTP step inside a [`ProtocolPipelineSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolPipelineStep {
    pub name: String,
    #[serde(default = "default_get_method")]
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default = "default_status_min", alias = "expected_status_min")]
    pub expect_status_min: u16,
    #[serde(default = "default_status_max", alias = "expected_status_max")]
    pub expect_status_max: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Extracts JSON dot-paths from the response body: `var_name -> dot.path`.
    #[serde(default, alias = "extract")]
    pub extract_json: BTreeMap<String, String>,
    /// Extracts lowercased response headers: `var_name -> header-name`.
    #[serde(default)]
    pub extract_header: BTreeMap<String, String>,
    /// Extracts cookie values from `Set-Cookie` / jar: `var_name -> cookie-name`.
    #[serde(default)]
    pub extract_cookie: BTreeMap<String, String>,
}

/// Multi-step zero-browser HTTP pipeline specification with variable & cookie chaining.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolPipelineSpec {
    #[serde(
        default,
        alias = "checkout_url_var",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff_checkout_var: Option<String>,
    #[serde(
        default,
        alias = "order_id_var",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff_order_id_var: Option<String>,
    #[serde(default = "default_true")]
    pub materialize_browser_on_handoff: bool,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    pub steps: Vec<ProtocolPipelineStep>,
}

/// Summary DTO returned by `GET /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSummary {
    pub name: String,
    pub kind: ScriptKind,
    pub description: String,
    pub source: ScriptSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub hot_reloaded: bool,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Full script record returned by `GET /v1/scripts/{name}` and `POST /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRecord {
    pub name: String,
    pub kind: ScriptKind,
    pub description: String,
    pub source: ScriptSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<ProtocolPipelineSpec>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// Request DTO for `POST /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertScriptRequest {
    pub name: String,
    pub kind: ScriptKind,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub pipeline: Option<ProtocolPipelineSpec>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Response DTO for `DELETE /v1/scripts/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteScriptResponse {
    pub name: String,
    pub deleted: bool,
}

/// Request DTO for `POST /v1/hands/script/run`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScriptRunRequest {
    #[serde(default)]
    pub script_name: Option<String>,
    #[serde(default)]
    pub kind: Option<ScriptKind>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub pipeline: Option<ProtocolPipelineSpec>,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub source_hand_id: Option<HandId>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub materialize_browser_on_handoff: Option<bool>,
    #[serde(default)]
    pub notify_desktop: Option<bool>,
}

/// Per-step telemetry recorded during [`ScriptKind::ProtocolPipeline`] execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStepTelemetry {
    pub name: String,
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    #[serde(default)]
    pub extracted_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Execution telemetry & handoff result returned by `POST /v1/hands/script/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRunResult {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    pub kind: ScriptKind,
    pub enclave: String,
    pub ok: bool,
    pub browser_launched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<HandId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_token: Option<String>,
    pub handoff_action: ScriptHandoffAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default)]
    pub extracted_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub steps: Vec<PipelineStepTelemetry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub total_latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct StoredScript {
    record: ScriptRecord,
    hot_reloaded: bool,
}

/// Hot-reloadable registry and zero-browser execution engine for `ProtocolPipeline` and `ScriptHand`.
pub struct ScriptManager {
    backend: Arc<dyn ControlPlaneBackend>,
    http_client: ScriptHttpClient,
    scripts_dir: PathBuf,
    builtins: BTreeMap<String, ScriptRecord>,
    user_scripts: RwLock<BTreeMap<String, StoredScript>>,
    run_seq: AtomicU64,
    temp_seq: AtomicU64,
}

impl std::fmt::Debug for ScriptManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptManager")
            .field("scripts_dir", &self.scripts_dir)
            .field("builtins_count", &self.builtins.len())
            .field("run_seq", &self.run_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl ScriptManager {
    /// Creates a new [`ScriptManager`] backed by `scripts_dir`, pre-registering built-in
    /// templates and loading any persisted user scripts from `<scripts_dir>/*.json`.
    pub fn new(backend: Arc<dyn ControlPlaneBackend>, scripts_dir: PathBuf) -> Self {
        let http_client = build_script_http_client();
        let builtins = builtin_script_templates();
        let initial_user =
            load_user_scripts_sync(&scripts_dir, &builtins, false).unwrap_or_else(|err| {
                tracing::warn!(
                    scripts_dir = %scripts_dir.display(),
                    error = %err,
                    "failed loading user scripts on startup; starting with built-in templates only"
                );
                BTreeMap::new()
            });

        Self {
            backend,
            http_client,
            scripts_dir,
            builtins,
            user_scripts: RwLock::new(initial_user),
            run_seq: AtomicU64::new(0),
            temp_seq: AtomicU64::new(0),
        }
    }

    /// Returns the filesystem directory storing user-defined `<name>.json` scripts.
    pub fn scripts_dir(&self) -> &Path {
        &self.scripts_dir
    }

    /// Hot-reloads all user scripts from `<scripts_dir>/*.json` with zero daemon restart,
    /// returning the total number of registered scripts (built-ins + user scripts).
    pub async fn reload_from_disk(&self) -> SahasraResult<usize> {
        let dir = self.scripts_dir.clone();
        let builtins_snapshot = self.builtins.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            load_user_scripts_sync(&dir, &builtins_snapshot, true)
        })
        .await
        .map_err(|err| SahasraError::Internal(format!("script reload join error: {err}")))??;

        let total = self.builtins.len().saturating_add(loaded.len());
        *self.user_scripts.write().await = loaded;
        Ok(total)
    }

    /// Lists all built-in and user scripts in deterministic alphabetical order.
    pub async fn list_scripts(&self) -> Vec<ScriptSummary> {
        let user = self.user_scripts.read().await;
        let mut summaries = BTreeMap::new();
        for (name, rec) in &self.builtins {
            summaries.insert(name.clone(), summary_from_record(rec, false));
        }
        for (name, stored) in user.iter() {
            summaries.insert(
                name.clone(),
                summary_from_record(&stored.record, stored.hot_reloaded),
            );
        }
        summaries.into_values().collect()
    }

    /// Returns a full [`ScriptRecord`] by name.
    pub async fn get_script(&self, name: &str) -> SahasraResult<ScriptRecord> {
        validate_script_name(name)?;
        if let Some(builtin) = self.builtins.get(name) {
            return Ok(builtin.clone());
        }
        let user = self.user_scripts.read().await;
        user.get(name)
            .map(|stored| stored.record.clone())
            .ok_or_else(|| SahasraError::HandNotFound(format!("script `{name}` not found")))
    }

    /// Creates or updates a user script in `<scripts_dir>/<name>.json` and the live registry.
    pub async fn upsert_script(&self, req: UpsertScriptRequest) -> SahasraResult<ScriptRecord> {
        let name = req.name.trim().to_owned();
        validate_script_name(&name)?;
        if self.builtins.contains_key(&name) {
            return Err(SahasraError::InvalidConfig(format!(
                "cannot overwrite built-in script template `{name}`"
            )));
        }
        validate_upsert_payload(req.kind, req.content.as_deref(), req.pipeline.as_ref())?;

        let file_path = self.scripts_dir.join(format!("{name}.json"));
        let tags: Vec<String> = req
            .tags
            .into_iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let record = ScriptRecord {
            name: name.clone(),
            kind: req.kind,
            description: req
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("User script")
                .to_owned(),
            source: ScriptSource::User,
            path: Some(file_path.display().to_string()),
            content: req.content,
            pipeline: req.pipeline,
            tags,
            updated_at: Utc::now(),
        };

        let encoded = serde_json::to_vec_pretty(&record).map_err(|err| {
            SahasraError::Internal(format!("failed to serialize script `{name}`: {err}"))
        })?;
        let target_path = file_path.clone();
        tokio::task::spawn_blocking(move || atomic_write_script_file(&target_path, &encoded))
            .await
            .map_err(|err| SahasraError::Internal(format!("script save join error: {err}")))??;

        self.user_scripts.write().await.insert(
            name,
            StoredScript {
                record: record.clone(),
                hot_reloaded: false,
            },
        );

        Ok(record)
    }

    /// Deletes a user script from the registry and `<scripts_dir>/<name>.json`.
    pub async fn delete_script(&self, name: &str) -> SahasraResult<DeleteScriptResponse> {
        validate_script_name(name)?;
        if self.builtins.contains_key(name) {
            return Err(SahasraError::InvalidConfig(format!(
                "cannot delete built-in script template `{name}`"
            )));
        }

        let removed = self.user_scripts.write().await.remove(name);
        let file_path = self.scripts_dir.join(format!("{name}.json"));
        let disk_removed = tokio::task::spawn_blocking(move || {
            if file_path.exists() {
                fs::remove_file(&file_path).is_ok()
            } else {
                false
            }
        })
        .await
        .map_err(|err| SahasraError::Internal(format!("script delete join error: {err}")))?;

        if removed.is_none() && !disk_removed {
            return Err(SahasraError::HandNotFound(format!(
                "script `{name}` not found"
            )));
        }

        Ok(DeleteScriptResponse {
            name: name.to_owned(),
            deleted: true,
        })
    }

    /// Executes a named or inline `ProtocolPipeline` or external `ScriptHand` (`python3`, `bun`,
    /// `node`, `sh`), materializing a pooled Full Chromium Hand only when handoff requires it.
    pub async fn run_script(&self, req: ScriptRunRequest) -> SahasraResult<ScriptRunResult> {
        let run_seq = self.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let run_id = format!("scr-{run_seq}");
        let enclave = req
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || self.backend.current_config().default_enclave,
                ToOwned::to_owned,
            );
        validate_enclave_name(&enclave)?;
        self.backend
            .check_enclave_policy(&enclave, PolicyAction::CreateHand)
            .await?;

        let source_hand_id = match req.source_hand_id {
            Some(ref source_id) => {
                let source_hand = self.backend.get_hand(source_id).await?;
                if source_hand.enclave != enclave {
                    return Err(SahasraError::PolicyDenied(format!(
                        "source hand `{}` belongs to enclave `{}` and cannot be used from enclave `{enclave}`",
                        source_hand.hand_id, source_hand.enclave
                    )));
                }
                Some(source_hand.hand_id)
            }
            None => None,
        };
        let notify_desktop = req.notify_desktop.unwrap_or(false);

        let resolved = self.resolve_execution_target(&req).await?;
        let started = Instant::now();

        let mut result = match resolved {
            ResolvedExecutionTarget::Pipeline {
                script_name,
                spec,
                materialize,
            } => {
                self.execute_protocol_pipeline(PipelineExecParams {
                    run_id,
                    script_name,
                    enclave: enclave.clone(),
                    spec,
                    override_vars: req.vars,
                    source_hand_id,
                    timeout_ms: req.timeout_ms,
                    materialize_browser: materialize,
                    notify_desktop,
                    started,
                })
                .await?
            }
            ResolvedExecutionTarget::External {
                script_name,
                kind,
                content,
                materialize,
            } => {
                self.execute_external_script(ExternalExecParams {
                    run_id,
                    script_name,
                    kind,
                    content,
                    enclave: enclave.clone(),
                    vars: req.vars,
                    source_hand_id,
                    timeout_ms: req.timeout_ms,
                    materialize_browser: materialize,
                    notify_desktop,
                    started,
                })
                .await?
            }
        };

        result.total_latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let _ = self
            .backend
            .record_system_audit(
                "hand.script.run".to_owned(),
                enclave,
                serde_json::json!({
                    "run_id": result.run_id,
                    "script_name": result.script_name,
                    "kind": result.kind,
                    "ok": result.ok,
                    "browser_launched": result.browser_launched,
                    "handoff_action": result.handoff_action,
                    "hand_id": result.hand_id,
                    "order_id": result.order_id,
                    "steps": result.steps.len(),
                    "total_latency_ms": result.total_latency_ms,
                }),
            )
            .await;

        Ok(result)
    }

    async fn resolve_execution_target(
        &self,
        req: &ScriptRunRequest,
    ) -> SahasraResult<ResolvedExecutionTarget> {
        if let Some(ref raw_name) = req.script_name {
            let name = raw_name.trim();
            validate_script_name(name)?;
            let record = self.get_script(name).await?;
            return match record.kind {
                ScriptKind::ProtocolPipeline => {
                    let spec = req.pipeline.clone().or(record.pipeline).ok_or_else(|| {
                        SahasraError::InvalidConfig(format!(
                            "script `{name}` is missing a protocol pipeline specification"
                        ))
                    })?;
                    validate_pipeline_spec(&spec)?;
                    let materialize = req
                        .materialize_browser_on_handoff
                        .unwrap_or(spec.materialize_browser_on_handoff);
                    Ok(ResolvedExecutionTarget::Pipeline {
                        script_name: Some(name.to_owned()),
                        spec,
                        materialize,
                    })
                }
                other_kind => {
                    let content = req.content.clone().or(record.content).ok_or_else(|| {
                        SahasraError::InvalidConfig(format!(
                            "script `{name}` is missing executable script content"
                        ))
                    })?;
                    if content.trim().is_empty() {
                        return Err(SahasraError::InvalidConfig(format!(
                            "script `{name}` content must not be empty"
                        )));
                    }
                    let materialize = req.materialize_browser_on_handoff.unwrap_or(true);
                    Ok(ResolvedExecutionTarget::External {
                        script_name: Some(name.to_owned()),
                        kind: other_kind,
                        content,
                        materialize,
                    })
                }
            };
        }

        if let Some(spec) = req.pipeline.clone() {
            validate_pipeline_spec(&spec)?;
            let materialize = req
                .materialize_browser_on_handoff
                .unwrap_or(spec.materialize_browser_on_handoff);
            return Ok(ResolvedExecutionTarget::Pipeline {
                script_name: None,
                spec,
                materialize,
            });
        }

        if let (Some(kind), Some(content)) = (req.kind, req.content.clone()) {
            if kind == ScriptKind::ProtocolPipeline {
                return Err(SahasraError::InvalidConfig(
                    "protocol_pipeline execution requires `pipeline` specification".to_owned(),
                ));
            }
            if content.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "inline script `content` must not be empty".to_owned(),
                ));
            }
            let materialize = req.materialize_browser_on_handoff.unwrap_or(true);
            return Ok(ResolvedExecutionTarget::External {
                script_name: None,
                kind,
                content,
                materialize,
            });
        }

        Err(SahasraError::InvalidConfig(
            "script run requires `script_name`, `pipeline`, or (`kind` + `content`)".to_owned(),
        ))
    }

    async fn execute_protocol_pipeline(
        &self,
        params: PipelineExecParams,
    ) -> SahasraResult<ScriptRunResult> {
        let mut runtime = PipelineRunState {
            vars: {
                let mut v = params.spec.vars.clone();
                v.extend(params.override_vars.clone());
                v
            },
            extracted_vars: BTreeMap::new(),
            redacted_secrets: Vec::new(),
            cookie_jar: self
                .seed_initial_cookies(&params.enclave, params.source_hand_id.as_ref())
                .await?,
            steps_telemetry: Vec::with_capacity(params.spec.steps.len()),
            last_step_url: String::new(),
        };
        let captcha_keywords: Vec<String> = DEFAULT_CAPTCHA_GUARD_KEYWORDS
            .iter()
            .map(|kw| (*kw).to_owned())
            .collect();
        let default_timeout = params
            .timeout_ms
            .unwrap_or(DEFAULT_STEP_TIMEOUT_MS)
            .clamp(MIN_SCRIPT_TIMEOUT_MS, MAX_SCRIPT_TIMEOUT_MS);

        let mut outcome = PipelineLoopOutcome::Completed;
        for step in &params.spec.steps {
            match self
                .run_single_pipeline_step(
                    step,
                    &params.enclave,
                    params.source_hand_id.as_ref(),
                    default_timeout,
                    &captcha_keywords,
                    &mut runtime,
                )
                .await?
            {
                PipelineStepControl::Continue => {}
                PipelineStepControl::Stop(stop_outcome) => {
                    outcome = stop_outcome;
                    break;
                }
            }
        }

        self.finalize_pipeline_result(&params, runtime, outcome)
            .await
    }

    async fn run_single_pipeline_step(
        &self,
        step: &ProtocolPipelineStep,
        enclave: &str,
        source_hand_id: Option<&HandId>,
        default_timeout: u64,
        captcha_keywords: &[String],
        runtime: &mut PipelineRunState,
    ) -> SahasraResult<PipelineStepControl> {
        let step_start = Instant::now();
        let resolved = match resolve_pipeline_step(
            step,
            &runtime.vars,
            &mut runtime.redacted_secrets,
            default_timeout,
        ) {
            Ok(r) => r,
            Err(err) => {
                let safe_err = redact_secrets(&err.to_string(), &runtime.redacted_secrets);
                let safe_url = redact_secrets(&step.url, &runtime.redacted_secrets);
                push_failed_step_telemetry(
                    &mut runtime.steps_telemetry,
                    step,
                    safe_url,
                    None,
                    step_start,
                    Vec::new(),
                    safe_err.clone(),
                );
                return Ok(PipelineStepControl::Stop(PipelineLoopOutcome::Failed(
                    safe_err,
                )));
            }
        };
        runtime.last_step_url.clone_from(&resolved.url);
        let safe_url = redact_secrets(&resolved.url, &runtime.redacted_secrets);

        // Non-negotiable: EVERY outbound HTTP step must pass Enclave NetPolicyGuard.
        if let Err(err) = self
            .backend
            .check_enclave_url_policy(enclave, &resolved.url, source_hand_id.cloned())
            .await
        {
            let safe_err = redact_secrets(&err.to_string(), &runtime.redacted_secrets);
            push_failed_step_telemetry(
                &mut runtime.steps_telemetry,
                step,
                safe_url,
                None,
                step_start,
                Vec::new(),
                safe_err.clone(),
            );
            if matches!(err, SahasraError::NetworkBlocked(_)) {
                return Err(SahasraError::NetworkBlocked(safe_err));
            }
            return Ok(PipelineStepControl::Stop(PipelineLoopOutcome::Failed(
                safe_err,
            )));
        }

        let resp =
            match send_pipeline_http_request(&self.http_client, &resolved, &runtime.cookie_jar)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    let safe_err = redact_secrets(&err.to_string(), &runtime.redacted_secrets);
                    push_failed_step_telemetry(
                        &mut runtime.steps_telemetry,
                        step,
                        safe_url,
                        None,
                        step_start,
                        Vec::new(),
                        safe_err.clone(),
                    );
                    return Ok(PipelineStepControl::Stop(PipelineLoopOutcome::Failed(
                        safe_err,
                    )));
                }
            };

        let step_cookies = parse_set_cookie_headers(&resolved.url, &resp.set_cookies);
        upsert_cookie_jar(&mut runtime.cookie_jar, &step_cookies);
        Ok(evaluate_pipeline_step_response(
            step,
            &resp,
            &step_cookies,
            safe_url,
            step_start,
            captcha_keywords,
            runtime,
        ))
    }

    async fn finalize_pipeline_result(
        &self,
        params: &PipelineExecParams,
        runtime: PipelineRunState,
        outcome: PipelineLoopOutcome,
    ) -> SahasraResult<ScriptRunResult> {
        let order_id = params
            .spec
            .handoff_order_id_var
            .as_deref()
            .and_then(|key| runtime.vars.get(key))
            .map(|val| redact_secrets(val, &runtime.redacted_secrets));
        let checkout_url = params
            .spec
            .handoff_checkout_var
            .as_deref()
            .and_then(|key| runtime.vars.get(key))
            .map(|raw| {
                let resolved = if runtime.last_step_url.is_empty() {
                    raw.clone()
                } else {
                    resolve_relative_url(&runtime.last_step_url, raw)
                };
                redact_secrets(&resolved, &runtime.redacted_secrets)
            });

        let (ok, handoff_action, error) = match outcome {
            PipelineLoopOutcome::Completed => {
                let action = if checkout_url.is_some() {
                    ScriptHandoffAction::HandoffPayment
                } else {
                    ScriptHandoffAction::Done
                };
                (true, action, None)
            }
            PipelineLoopOutcome::HaltedVerification(reason) => {
                (false, ScriptHandoffAction::HaltVerification, Some(reason))
            }
            PipelineLoopOutcome::Failed(err) => (false, ScriptHandoffAction::Done, Some(err)),
        };

        let mut browser_launched = false;
        let mut hand_id = None;
        let mut takeover_token = None;

        if params.materialize_browser
            && matches!(
                handoff_action,
                ScriptHandoffAction::HandoffPayment | ScriptHandoffAction::HaltVerification
            )
        {
            let target_url = checkout_url.clone().or_else(|| {
                (!runtime.last_step_url.is_empty()).then_some(runtime.last_step_url.clone())
            });
            let handoff_reason = build_handoff_reason(
                handoff_action,
                params.script_name.as_deref().unwrap_or("inline-pipeline"),
                error.as_deref(),
            );
            let materialized = self
                .materialize_handoff_browser(MaterializeHandoffParams {
                    enclave: &params.enclave,
                    label: params.script_name.as_deref().unwrap_or("script-pipeline"),
                    source_hand_id: params.source_hand_id.as_ref(),
                    cookies: runtime.cookie_jar,
                    target_url,
                    reason: handoff_reason,
                    notify_desktop: params.notify_desktop,
                })
                .await?;
            browser_launched = true;
            hand_id = Some(materialized.hand_id);
            takeover_token = Some(materialized.takeover_token);
        }

        let safe_extracted = redact_map(&runtime.extracted_vars, &runtime.redacted_secrets);
        Ok(ScriptRunResult {
            run_id: params.run_id.clone(),
            script_name: params.script_name.clone(),
            kind: ScriptKind::ProtocolPipeline,
            enclave: params.enclave.clone(),
            ok,
            browser_launched,
            hand_id,
            takeover_token,
            handoff_action,
            checkout_url,
            order_id,
            extracted_vars: safe_extracted,
            steps: runtime.steps_telemetry,
            stdout: None,
            stderr: None,
            exit_code: None,
            total_latency_ms: elapsed_ms(params.started),
            error,
        })
    }

    async fn execute_external_script(
        &self,
        params: ExternalExecParams,
    ) -> SahasraResult<ScriptRunResult> {
        let Some((interpreter, ext)) = params.kind.interpreter() else {
            return Err(SahasraError::InvalidConfig(
                "protocol_pipeline must not execute via external interpreter".to_owned(),
            ));
        };

        let timeout_ms = params
            .timeout_ms
            .unwrap_or(DEFAULT_SCRIPT_TIMEOUT_MS)
            .clamp(MIN_SCRIPT_TIMEOUT_MS, MAX_SCRIPT_TIMEOUT_MS);

        let seeded_cookies = self
            .seed_initial_cookies(&params.enclave, params.source_hand_id.as_ref())
            .await?;

        let proc_out = self
            .spawn_and_collect_external_process(
                interpreter,
                ext,
                &params,
                &seeded_cookies,
                timeout_ms,
            )
            .await?;

        self.finalize_external_script_result(
            &params,
            interpreter,
            timeout_ms,
            seeded_cookies,
            proc_out,
        )
        .await
    }

    async fn spawn_and_collect_external_process(
        &self,
        interpreter: &str,
        ext: &str,
        params: &ExternalExecParams,
        seeded_cookies: &[CookieRecord],
        timeout_ms: u64,
    ) -> SahasraResult<ExternalProcessOutput> {
        let cookie_seq = self.temp_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let script_seq = self.temp_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let pid = std::process::id();
        let tmp_dir = std::env::temp_dir();
        let cookie_path = tmp_dir.join(format!("sahasra-script-cookies-{pid}-{cookie_seq}.json"));
        let script_path = tmp_dir.join(format!("sahasra-script-src-{pid}-{script_seq}.{ext}"));

        let cookie_json = serde_json::to_vec(seeded_cookies).map_err(|err| {
            SahasraError::Internal(format!("failed to serialize session cookies: {err}"))
        })?;
        let cookie_path_write = cookie_path.clone();
        let script_path_write = script_path.clone();
        let script_bytes = params.content.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || -> SahasraResult<()> {
            write_private_temp_file(&cookie_path_write, &cookie_json)?;
            write_private_temp_file(&script_path_write, &script_bytes)?;
            Ok(())
        })
        .await
        .map_err(|err| SahasraError::Internal(format!("script temp file join error: {err}")))??;

        let _cookie_guard = TempFileGuard::new(cookie_path.clone());
        let _script_guard = TempFileGuard::new(script_path.clone());

        let vars_json = serde_json::to_string(&params.vars).map_err(|err| {
            SahasraError::Internal(format!("failed to serialize script vars: {err}"))
        })?;

        let mut cmd = tokio::process::Command::new(interpreter);
        cmd.arg(&script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("SAHASRA_SESSION_COOKIES_FILE", &cookie_path)
            .env("SAHASRA_ENCLAVE", &params.enclave)
            .env("SAHASRA_VARS_JSON", &vars_json);

        if let Ok(proxy) = self.backend.enclave_proxy_status(&params.enclave).await
            && proxy.running
            && let Some(addr) = proxy.listen_addr
        {
            let proxy_url = format!("http://{addr}");
            cmd.env("HTTP_PROXY", &proxy_url)
                .env("HTTPS_PROXY", &proxy_url)
                .env("http_proxy", &proxy_url)
                .env("https_proxy", &proxy_url)
                .env("NO_PROXY", "")
                .env("no_proxy", "");
        }

        let mut child = cmd.spawn().map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed to launch script interpreter `{interpreter}`: {err}"
            ))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_task = tokio::spawn(async move {
            match stdout_pipe {
                Some(pipe) => read_bounded_stream(pipe, MAX_SCRIPT_OUTPUT_BYTES).await,
                None => Ok(Vec::new()),
            }
        });
        let stderr_task = tokio::spawn(async move {
            match stderr_pipe {
                Some(pipe) => read_bounded_stream(pipe, MAX_SCRIPT_OUTPUT_BYTES).await,
                None => Ok(Vec::new()),
            }
        });

        let (exit_code, timed_out) =
            match tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await {
                Ok(Ok(status)) => (status.code(), false),
                Ok(Err(err)) => {
                    let _ = child.kill().await;
                    return Err(SahasraError::ProtocolError(format!(
                        "failed waiting on `{interpreter}` script: {err}"
                    )));
                }
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    (None, true)
                }
            };

        let stdout_bytes = stdout_task
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let stderr_bytes = stderr_task
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        Ok(ExternalProcessOutput {
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
            exit_code,
            timed_out,
        })
    }

    async fn finalize_external_script_result(
        &self,
        params: &ExternalExecParams,
        interpreter: &str,
        timeout_ms: u64,
        mut merged_cookies: Vec<CookieRecord>,
        proc_out: ExternalProcessOutput,
    ) -> SahasraResult<ScriptRunResult> {
        if proc_out.timed_out {
            return Ok(ScriptRunResult {
                run_id: params.run_id.clone(),
                script_name: params.script_name.clone(),
                kind: params.kind,
                enclave: params.enclave.clone(),
                ok: false,
                browser_launched: false,
                hand_id: None,
                takeover_token: None,
                handoff_action: ScriptHandoffAction::Done,
                checkout_url: None,
                order_id: None,
                extracted_vars: BTreeMap::new(),
                steps: Vec::new(),
                stdout: non_empty_string(proc_out.stdout),
                stderr: non_empty_string(proc_out.stderr),
                exit_code: None,
                total_latency_ms: elapsed_ms(params.started),
                error: Some(format!("script execution timed out after {timeout_ms} ms")),
            });
        }

        let parsed = parse_structured_handoff(&proc_out.stdout);
        let handoff_action = parsed
            .as_ref()
            .map_or(ScriptHandoffAction::Done, |p| p.action);
        let checkout_url = parsed.as_ref().and_then(|p| p.checkout_url.clone());
        let order_id = parsed.as_ref().and_then(|p| p.order_id.clone());
        let extracted_vars = parsed.as_ref().map(|p| p.vars.clone()).unwrap_or_default();
        if let Some(ref p) = parsed {
            upsert_cookie_jar(&mut merged_cookies, &p.cookies);
        }

        let (ok, error) = classify_external_script_outcome(
            handoff_action,
            proc_out.exit_code,
            &proc_out.stderr,
            interpreter,
            parsed.as_ref().and_then(|p| p.reason.as_deref()),
        );

        let mut browser_launched = false;
        let mut hand_id = None;
        let mut takeover_token = None;

        if params.materialize_browser
            && matches!(
                handoff_action,
                ScriptHandoffAction::HandoffPayment | ScriptHandoffAction::HaltVerification
            )
        {
            if let Some(ref url) = checkout_url {
                self.backend
                    .check_enclave_url_policy(&params.enclave, url, params.source_hand_id.clone())
                    .await?;
            }
            let handoff_reason = build_handoff_reason(
                handoff_action,
                params.script_name.as_deref().unwrap_or("inline-script"),
                error.as_deref(),
            );
            let materialized = self
                .materialize_handoff_browser(MaterializeHandoffParams {
                    enclave: &params.enclave,
                    label: params.script_name.as_deref().unwrap_or("script-hand"),
                    source_hand_id: params.source_hand_id.as_ref(),
                    cookies: merged_cookies,
                    target_url: checkout_url.clone(),
                    reason: handoff_reason,
                    notify_desktop: params.notify_desktop,
                })
                .await?;
            browser_launched = true;
            hand_id = Some(materialized.hand_id);
            takeover_token = Some(materialized.takeover_token);
        }

        Ok(ScriptRunResult {
            run_id: params.run_id.clone(),
            script_name: params.script_name.clone(),
            kind: params.kind,
            enclave: params.enclave.clone(),
            ok,
            browser_launched,
            hand_id,
            takeover_token,
            handoff_action,
            checkout_url,
            order_id,
            extracted_vars,
            steps: Vec::new(),
            stdout: non_empty_string(proc_out.stdout),
            stderr: non_empty_string(proc_out.stderr),
            exit_code: proc_out.exit_code,
            total_latency_ms: elapsed_ms(params.started),
            error,
        })
    }

    async fn seed_initial_cookies(
        &self,
        enclave: &str,
        source_hand_id: Option<&HandId>,
    ) -> SahasraResult<Vec<CookieRecord>> {
        if let Some(hand_id) = source_hand_id {
            let hand = self.backend.get_hand(hand_id).await?;
            if hand.enclave != enclave {
                return Err(SahasraError::PolicyDenied(format!(
                    "source hand `{}` belongs to enclave `{}` and cannot seed cookies into enclave `{enclave}`",
                    hand.hand_id, hand.enclave
                )));
            }
            return self.backend.export_hand_cookies(&hand.hand_id).await;
        }
        Ok(self
            .backend
            .export_enclave_cookies(enclave)
            .await
            .unwrap_or_default())
    }

    async fn materialize_handoff_browser(
        &self,
        params: MaterializeHandoffParams<'_>,
    ) -> SahasraResult<MaterializedHandoff> {
        let hand_id = if let Some(existing_id) = params.source_hand_id {
            let hand = self.backend.get_hand(existing_id).await?;
            if hand.enclave != params.enclave {
                return Err(SahasraError::PolicyDenied(format!(
                    "source hand `{}` belongs to enclave `{}` and cannot be materialized in enclave `{}`",
                    hand.hand_id, hand.enclave, params.enclave
                )));
            }
            let canonical_id = hand.hand_id;
            if hand.state == HandState::Hibernated {
                let _ = self
                    .backend
                    .resume(
                        &canonical_id,
                        ResumeRequest {
                            human_note: Some(format!("woken by script `{}`", params.label)),
                            snapshot: false,
                        },
                    )
                    .await?;
            }
            if hand.engine_mode == EngineMode::Eco {
                let _ = self
                    .backend
                    .migrate_hand(
                        &canonical_id,
                        MigrateRequest {
                            target_mode: EngineMode::Full,
                            target_engine: None,
                            reason: Some(
                                "upgrade Eco Hand to Full Chromium for script human handoff"
                                    .to_owned(),
                            ),
                        },
                    )
                    .await?;
            }
            canonical_id
        } else {
            let created = self
                .backend
                .create_hand(CreateHandRequest {
                    name: format!("script-{}", params.label),
                    enclave: params.enclave.to_owned(),
                    url: params.target_url.clone(),
                    engine_mode: EngineMode::Full,
                    engine: None,
                    interaction_mode: InteractionMode::Headless,
                })
                .await?;
            created.hand_id
        };

        if !params.cookies.is_empty() {
            let _ = self
                .backend
                .inject_hand_cookies(&hand_id, params.cookies)
                .await?;
        }

        if let Some(ref url) = params.target_url {
            let _ = self
                .backend
                .navigate(
                    &hand_id,
                    NavigateRequest {
                        url: Some(url.clone()),
                        action: NavigateAction::Goto,
                    },
                )
                .await?;
        }

        let takeover = self
            .backend
            .takeover(
                &hand_id,
                TakeoverRequest {
                    reason: Some(params.reason.clone()),
                },
            )
            .await?;

        if params.notify_desktop {
            dispatch_desktop_notification(params.label, &params.reason).await;
        }

        Ok(MaterializedHandoff {
            hand_id,
            takeover_token: takeover.takeover_token,
        })
    }
}

enum ResolvedExecutionTarget {
    Pipeline {
        script_name: Option<String>,
        spec: ProtocolPipelineSpec,
        materialize: bool,
    },
    External {
        script_name: Option<String>,
        kind: ScriptKind,
        content: String,
        materialize: bool,
    },
}

struct PipelineExecParams {
    run_id: String,
    script_name: Option<String>,
    enclave: String,
    spec: ProtocolPipelineSpec,
    override_vars: BTreeMap<String, String>,
    source_hand_id: Option<HandId>,
    timeout_ms: Option<u64>,
    materialize_browser: bool,
    notify_desktop: bool,
    started: Instant,
}

struct ExternalExecParams {
    run_id: String,
    script_name: Option<String>,
    kind: ScriptKind,
    content: String,
    enclave: String,
    vars: BTreeMap<String, String>,
    source_hand_id: Option<HandId>,
    timeout_ms: Option<u64>,
    materialize_browser: bool,
    notify_desktop: bool,
    started: Instant,
}

struct MaterializeHandoffParams<'a> {
    enclave: &'a str,
    label: &'a str,
    source_hand_id: Option<&'a HandId>,
    cookies: Vec<CookieRecord>,
    target_url: Option<String>,
    reason: String,
    notify_desktop: bool,
}

struct MaterializedHandoff {
    hand_id: HandId,
    takeover_token: String,
}

struct PipelineRunState {
    vars: BTreeMap<String, String>,
    extracted_vars: BTreeMap<String, String>,
    redacted_secrets: Vec<String>,
    cookie_jar: Vec<CookieRecord>,
    steps_telemetry: Vec<PipelineStepTelemetry>,
    last_step_url: String,
}

enum PipelineStepControl {
    Continue,
    Stop(PipelineLoopOutcome),
}

struct ExternalProcessOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    timed_out: bool,
}

fn evaluate_pipeline_step_response(
    step: &ProtocolPipelineStep,
    resp: &PipelineHttpResponse,
    step_cookies: &[CookieRecord],
    safe_url: String,
    step_start: Instant,
    captcha_keywords: &[String],
    runtime: &mut PipelineRunState,
) -> PipelineStepControl {
    if let Some(challenge) = detect_protocol_challenge(
        resp.status,
        &resp.headers,
        &resp.body_text,
        captcha_keywords,
    ) {
        let safe_reason = redact_secrets(
            &format!(
                "step `{}` halted by anti-bot/verification guard: {challenge}",
                step.name
            ),
            &runtime.redacted_secrets,
        );
        push_failed_step_telemetry(
            &mut runtime.steps_telemetry,
            step,
            safe_url,
            Some(resp.status),
            step_start,
            Vec::new(),
            safe_reason.clone(),
        );
        return PipelineStepControl::Stop(PipelineLoopOutcome::HaltedVerification(safe_reason));
    }

    let extracted_keys = extract_step_outputs(
        step,
        resp,
        step_cookies,
        &runtime.cookie_jar,
        &mut runtime.vars,
        &mut runtime.extracted_vars,
    );

    if resp.status < step.expect_status_min || resp.status > step.expect_status_max {
        let safe_err = redact_secrets(
            &format!(
                "step `{}` returned HTTP {} (expected {}..={})",
                step.name, resp.status, step.expect_status_min, step.expect_status_max
            ),
            &runtime.redacted_secrets,
        );
        push_failed_step_telemetry(
            &mut runtime.steps_telemetry,
            step,
            safe_url,
            Some(resp.status),
            step_start,
            extracted_keys,
            safe_err.clone(),
        );
        return PipelineStepControl::Stop(PipelineLoopOutcome::Failed(safe_err));
    }

    runtime.steps_telemetry.push(PipelineStepTelemetry {
        name: step.name.clone(),
        method: step.method.clone(),
        url: safe_url,
        status_code: Some(resp.status),
        latency_ms: elapsed_ms(step_start),
        extracted_keys,
        error: None,
    });
    PipelineStepControl::Continue
}

fn push_failed_step_telemetry(
    telemetry: &mut Vec<PipelineStepTelemetry>,
    step: &ProtocolPipelineStep,
    safe_url: String,
    status_code: Option<u16>,
    step_start: Instant,
    extracted_keys: Vec<String>,
    error: String,
) {
    telemetry.push(PipelineStepTelemetry {
        name: step.name.clone(),
        method: step.method.clone(),
        url: safe_url,
        status_code,
        latency_ms: elapsed_ms(step_start),
        extracted_keys,
        error: Some(error),
    });
}

fn build_handoff_reason(action: ScriptHandoffAction, label: &str, error: Option<&str>) -> String {
    match action {
        ScriptHandoffAction::HandoffPayment => {
            format!("Script `{label}` reached checkout — waiting for human review & payment")
        }
        ScriptHandoffAction::HaltVerification => error.map_or_else(
            || format!("Script `{label}` halted fail-closed for human verification"),
            ToOwned::to_owned,
        ),
        ScriptHandoffAction::Done | ScriptHandoffAction::Retry => String::new(),
    }
}

fn classify_external_script_outcome(
    handoff_action: ScriptHandoffAction,
    exit_code: Option<i32>,
    stderr: &str,
    interpreter: &str,
    reason: Option<&str>,
) -> (bool, Option<String>) {
    match handoff_action {
        ScriptHandoffAction::HaltVerification => (
            false,
            Some(reason.map_or_else(
                || "script halted fail-closed for human verification".to_owned(),
                ToOwned::to_owned,
            )),
        ),
        ScriptHandoffAction::HandoffPayment
        | ScriptHandoffAction::Done
        | ScriptHandoffAction::Retry => {
            if exit_code == Some(0) {
                (true, None)
            } else {
                let msg = if stderr.trim().is_empty() {
                    format!(
                        "script `{interpreter}` exited with code {}",
                        exit_code.map_or_else(|| "signal".to_owned(), |c| c.to_string())
                    )
                } else {
                    stderr.trim().to_owned()
                };
                (false, Some(msg))
            }
        }
    }
}

enum PipelineLoopOutcome {
    Completed,
    HaltedVerification(String),
    Failed(String),
}

struct ResolvedPipelineStep {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    timeout: Duration,
}

struct PipelineHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    set_cookies: Vec<String>,
    body_text: String,
    body_bytes: Vec<u8>,
}

struct ParsedHandoffPayload {
    action: ScriptHandoffAction,
    checkout_url: Option<String>,
    order_id: Option<String>,
    reason: Option<String>,
    cookies: Vec<CookieRecord>,
    vars: BTreeMap<String, String>,
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Computes pure-Rust RFC 2104 HMAC-SHA256 using `sahasra_core::sha256_bytes` and returns a
/// 64-character lowercase hexadecimal digest.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    let mut block_key = [0_u8; 64];
    if key.len() > 64 {
        let hashed = sha256_bytes(key);
        block_key[..32].copy_from_slice(&hashed);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }

    let mut ipad = Vec::with_capacity(64 + message.len());
    for byte in block_key {
        ipad.push(byte ^ 0x36);
    }
    ipad.extend_from_slice(message);
    let inner_digest = sha256_bytes(&ipad);

    let mut opad = [0_u8; 96];
    for (idx, byte) in block_key.into_iter().enumerate() {
        opad[idx] = byte ^ 0x5c;
    }
    opad[64..96].copy_from_slice(&inner_digest);
    let outer_digest = sha256_bytes(&opad);
    encode_lower_hex(&outer_digest)
}

/// Interpolates `{{var}}`, `{{unix_ms}}`, `{{unix_s}}`, `{{uuid}}`, `{{sha256:...}}`,
/// `{{hmac_sha256:ENV_VAR_NAME:payload}}`, `{{base64:...}}`, and `{{env:ENV_VAR_NAME}}`
/// expressions, recording every secret resolved from environment variables into `redacted_secrets`.
pub fn interpolate_template(
    input: &str,
    vars: &BTreeMap<String, String>,
    redacted_secrets: &mut Vec<String>,
) -> SahasraResult<String> {
    interpolate_template_depth(input, vars, redacted_secrets, 0)
}

fn interpolate_template_depth(
    input: &str,
    vars: &BTreeMap<String, String>,
    redacted_secrets: &mut Vec<String>,
    depth: usize,
) -> SahasraResult<String> {
    if depth > MAX_TEMPLATE_DEPTH {
        return Err(SahasraError::InvalidConfig(
            "template interpolation exceeded maximum nesting depth".to_owned(),
        ));
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        let Some(rel_open) = input[cursor..].find("{{") else {
            out.push_str(&input[cursor..]);
            break;
        };
        let open_pos = cursor + rel_open;
        out.push_str(&input[cursor..open_pos]);

        let expr_start = open_pos + 2;
        let Some(expr_end) = find_matching_template_close(input, expr_start) else {
            return Err(SahasraError::InvalidConfig(format!(
                "unclosed template expression starting at byte offset {open_pos}"
            )));
        };
        let expr = &input[expr_start..expr_end];
        let evaluated = evaluate_template_expr(expr, vars, redacted_secrets, depth + 1)?;
        out.push_str(&evaluated);
        cursor = expr_end + 2;
    }

    Ok(out)
}

fn find_matching_template_close(input: &str, expr_start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut stack: Vec<bool> = vec![true];
    let mut idx = expr_start;

    while idx < len {
        if idx + 1 < len && bytes[idx] == b'{' && bytes[idx + 1] == b'{' {
            stack.push(true);
            idx += 2;
            continue;
        }
        if bytes[idx] == b'{' {
            stack.push(false);
            idx += 1;
            continue;
        }
        if idx + 1 < len && bytes[idx] == b'}' && bytes[idx + 1] == b'}' {
            if stack.last() == Some(&true) {
                let _ = stack.pop();
                if stack.is_empty() {
                    return Some(idx);
                }
                idx += 2;
                continue;
            }
            if stack.last() == Some(&false) {
                if idx + 2 < len && bytes[idx + 2] == b'}' {
                    let _ = stack.pop();
                    idx += 1;
                    continue;
                }
                while stack.last() == Some(&false) {
                    let _ = stack.pop();
                }
                if stack.last() == Some(&true) {
                    let _ = stack.pop();
                    if stack.is_empty() {
                        return Some(idx);
                    }
                }
                idx += 2;
                continue;
            }
        }
        if bytes[idx] == b'}' && stack.last() == Some(&false) {
            let _ = stack.pop();
            idx += 1;
            continue;
        }
        idx += 1;
    }

    None
}

fn evaluate_template_expr(
    raw_expr: &str,
    vars: &BTreeMap<String, String>,
    redacted_secrets: &mut Vec<String>,
    depth: usize,
) -> SahasraResult<String> {
    let expr = raw_expr.trim();
    if expr == "unix_ms" {
        return Ok(Utc::now().timestamp_millis().to_string());
    }
    if expr == "unix_s" {
        return Ok(Utc::now().timestamp().to_string());
    }
    if expr == "uuid" {
        return Ok(generate_uuid_v4());
    }
    if let Some(env_name) = expr.strip_prefix("env:") {
        let trimmed = env_name.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "template `{{env:...}}` requires a non-empty environment variable name".to_owned(),
            ));
        }
        let val = std::env::var(trimmed).map_err(|_| {
            SahasraError::InvalidConfig(format!(
                "template environment variable `{trimmed}` is not set"
            ))
        })?;
        track_secret(redacted_secrets, &val);
        return Ok(val);
    }
    if let Some(raw_payload) = expr.strip_prefix("sha256:") {
        let payload = interpolate_template_depth(raw_payload, vars, redacted_secrets, depth)?;
        return Ok(sha256_hex(payload.as_bytes()));
    }
    if let Some(raw_payload) = expr.strip_prefix("base64:") {
        let payload = interpolate_template_depth(raw_payload, vars, redacted_secrets, depth)?;
        return Ok(STANDARD.encode(payload.as_bytes()));
    }
    if let Some(rest) = expr.strip_prefix("hmac_sha256:") {
        let Some((env_name, raw_payload)) = rest.split_once(':') else {
            return Err(SahasraError::InvalidConfig(
                "template `{{hmac_sha256:ENV_VAR_NAME:payload}}` requires `ENV_VAR_NAME:payload`"
                    .to_owned(),
            ));
        };
        let env_trimmed = env_name.trim();
        if env_trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "template `{{hmac_sha256:...}}` requires a non-empty environment variable name"
                    .to_owned(),
            ));
        }
        let secret = std::env::var(env_trimmed).map_err(|_| {
            SahasraError::InvalidConfig(format!(
                "HMAC signing environment variable `{env_trimmed}` is not set"
            ))
        })?;
        track_secret(redacted_secrets, &secret);
        let payload = interpolate_template_depth(raw_payload, vars, redacted_secrets, depth)?;
        return Ok(hmac_sha256_hex(secret.as_bytes(), payload.as_bytes()));
    }

    vars.get(expr).cloned().ok_or_else(|| {
        SahasraError::InvalidConfig(format!("undefined pipeline template variable `{expr}`"))
    })
}

fn track_secret(redacted_secrets: &mut Vec<String>, secret: &str) {
    if !secret.is_empty() && !redacted_secrets.iter().any(|existing| existing == secret) {
        redacted_secrets.push(secret.to_owned());
    }
}

/// Scrubs every tracked secret value to `"[REDACTED]"` in diagnostics, logs, and error messages.
pub fn redact_secrets(input: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || input.is_empty() {
        return input.to_owned();
    }
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut sanitized = input.to_owned();
    for secret in ordered {
        sanitized = sanitized.replace(secret, "[REDACTED]");
    }
    sanitized
}

fn redact_map(map: &BTreeMap<String, String>, secrets: &[String]) -> BTreeMap<String, String> {
    if secrets.is_empty() {
        return map.clone();
    }
    map.iter()
        .map(|(k, v)| (k.clone(), redact_secrets(v, secrets)))
        .collect()
}

fn generate_uuid_v4() -> String {
    let mut seed = Vec::with_capacity(48);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&std::process::id().to_le_bytes());
    seed.extend_from_slice(&UUID_SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    for _ in 0..2 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write(&seed);
        seed.extend_from_slice(&hasher.finish().to_le_bytes());
    }
    let digest = sha256_bytes(&seed);
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn non_empty_string(s: String) -> Option<String> {
    if s.is_empty() { None } else { Some(s) }
}

fn build_script_http_client() -> ScriptHttpClient {
    build_env_proxy_https_client()
}

fn resolve_pipeline_step(
    step: &ProtocolPipelineStep,
    vars: &BTreeMap<String, String>,
    redacted_secrets: &mut Vec<String>,
    default_timeout_ms: u64,
) -> SahasraResult<ResolvedPipelineStep> {
    let method = Method::from_bytes(step.method.trim().as_bytes()).map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "invalid HTTP method `{}` on step `{}`: {err}",
            step.method, step.name
        ))
    })?;

    let url = interpolate_template(step.url.trim(), vars, redacted_secrets)?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(SahasraError::InvalidConfig(format!(
            "pipeline step `{}` URL must start with http:// or https://",
            step.name
        )));
    }
    let _ = url.parse::<Uri>().map_err(|err| {
        SahasraError::InvalidConfig(format!("invalid URL on step `{}`: {err}", step.name))
    })?;

    let mut headers = Vec::with_capacity(step.headers.len());
    for (k, v) in &step.headers {
        let rendered = interpolate_template(v, vars, redacted_secrets)?;
        headers.push((k.clone(), rendered));
    }

    let body = match step.body.as_deref() {
        Some(raw) => Some(interpolate_template(raw, vars, redacted_secrets)?),
        None => None,
    };

    let timeout_ms = step
        .timeout_ms
        .unwrap_or(default_timeout_ms)
        .clamp(MIN_SCRIPT_TIMEOUT_MS, MAX_SCRIPT_TIMEOUT_MS);

    Ok(ResolvedPipelineStep {
        method,
        url,
        headers,
        body,
        timeout: Duration::from_millis(timeout_ms),
    })
}

async fn send_pipeline_http_request(
    client: &ScriptHttpClient,
    step: &ResolvedPipelineStep,
    cookie_jar: &[CookieRecord],
) -> SahasraResult<PipelineHttpResponse> {
    let uri: Uri = step
        .url
        .parse()
        .map_err(|err| SahasraError::InvalidConfig(format!("invalid step URI: {err}")))?;

    let mut builder = Request::builder()
        .method(step.method.clone())
        .uri(uri)
        .header("connection", "keep-alive")
        .header(
            "user-agent",
            concat!("sahasrad/", env!("CARGO_PKG_VERSION")),
        );

    let mut has_content_type = false;
    let mut explicit_cookie: Option<String> = None;

    for (k, v) in &step.headers {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid header name `{k}`: {err}"))
        })?;
        if name.as_str().eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        if name.as_str().eq_ignore_ascii_case("cookie") {
            explicit_cookie = Some(v.clone());
            continue;
        }
        let val = HeaderValue::from_str(v).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid header value for `{k}`: {err}"))
        })?;
        builder = builder.header(name, val);
    }

    let cookie_header =
        build_cookie_header_for_url(&step.url, cookie_jar, explicit_cookie.as_deref());
    if let Some(cookie_val) = cookie_header {
        let val = HeaderValue::from_str(&cookie_val).map_err(|err| {
            SahasraError::InvalidConfig(format!("invalid Cookie header value: {err}"))
        })?;
        builder = builder.header("cookie", val);
    }

    let body_bytes = if let Some(ref text) = step.body {
        if !has_content_type {
            let trimmed = text.trim_start();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                builder = builder.header("content-type", "application/json");
            }
        }
        Bytes::copy_from_slice(text.as_bytes())
    } else {
        Bytes::new()
    };

    let mut req = builder
        .body(Full::new(body_bytes))
        .map_err(|err| SahasraError::ProtocolError(format!("build pipeline request: {err}")))?;
    apply_http_proxy_auth_if_needed(&mut req, None);

    let resp = tokio::time::timeout(step.timeout, client.request(req))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!(
                "pipeline HTTP request timed out after {} ms",
                step.timeout.as_millis()
            ))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!(
                "pipeline HTTP request failed: {}",
                format_error_chain(&err)
            ))
        })?;

    let status = resp.status().as_u16();
    let (headers, set_cookies) = collect_pipeline_headers(resp.headers());

    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|err| {
            SahasraError::ProtocolError(format!("failed reading pipeline response body: {err}"))
        })?
        .to_bytes();

    let bounded = if collected.len() > MAX_PIPELINE_BODY_BYTES {
        collected[..MAX_PIPELINE_BODY_BYTES].to_vec()
    } else {
        collected.to_vec()
    };
    let body_text = String::from_utf8_lossy(&bounded).into_owned();

    Ok(PipelineHttpResponse {
        status,
        headers,
        set_cookies,
        body_text,
        body_bytes: bounded,
    })
}

fn collect_pipeline_headers(header_map: &hyper::HeaderMap) -> (Vec<(String, String)>, Vec<String>) {
    let mut headers = Vec::with_capacity(header_map.len());
    let mut set_cookies = Vec::new();
    for (name, value) in header_map {
        let key = name.as_str().to_ascii_lowercase();
        if let Ok(val_str) = value.to_str() {
            if key == "set-cookie" {
                set_cookies.push(val_str.to_owned());
            }
            headers.push((key, val_str.to_owned()));
        }
    }
    (headers, set_cookies)
}

fn upsert_cookie_jar(jar: &mut Vec<CookieRecord>, incoming: &[CookieRecord]) {
    for cookie in incoming {
        if let Some(existing) = jar
            .iter_mut()
            .find(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        {
            existing.clone_from(cookie);
        } else {
            jar.push(cookie.clone());
        }
    }
}

fn build_cookie_header_for_url(
    url: &str,
    jar: &[CookieRecord],
    explicit_cookie: Option<&str>,
) -> Option<String> {
    let is_https = url.starts_with("https://");
    let host = NetPolicyGuard::parse_url_host_port(url)
        .map(|(h, _)| h.to_ascii_lowercase())
        .unwrap_or_default();
    let req_path = url
        .parse::<Uri>()
        .ok()
        .map_or_else(|| "/".to_owned(), |u| u.path().to_owned());

    let mut pairs: BTreeMap<String, String> = BTreeMap::new();
    for cookie in jar {
        if cookie.secure && !is_https {
            continue;
        }
        let c_domain = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
        let domain_matches =
            c_domain.is_empty() || host == c_domain || host.ends_with(&format!(".{c_domain}"));
        let c_path = if cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };
        let path_matches = req_path.starts_with(c_path);
        if domain_matches && path_matches {
            pairs.insert(cookie.name.clone(), cookie.value.clone());
        }
    }

    if let Some(raw) = explicit_cookie {
        for part in raw.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                let k_trim = k.trim();
                if !k_trim.is_empty() {
                    pairs.insert(k_trim.to_owned(), v.trim().to_owned());
                }
            }
        }
    }

    if pairs.is_empty() {
        return None;
    }

    let joined: Vec<String> = pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    Some(joined.join("; "))
}

fn extract_step_outputs(
    step: &ProtocolPipelineStep,
    resp: &PipelineHttpResponse,
    step_cookies: &[CookieRecord],
    cookie_jar: &[CookieRecord],
    vars: &mut BTreeMap<String, String>,
    extracted_vars: &mut BTreeMap<String, String>,
) -> Vec<String> {
    let mut keys = Vec::new();

    if !step.extract_json.is_empty()
        && let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&resp.body_bytes)
    {
        for (var_name, dot_path) in &step.extract_json {
            if let Some(val) = extract_json_path(&parsed, dot_path) {
                vars.insert(var_name.clone(), val.clone());
                extracted_vars.insert(var_name.clone(), val);
                keys.push(var_name.clone());
            }
        }
    }

    for (var_name, header_name) in &step.extract_header {
        let wanted = header_name.trim().to_ascii_lowercase();
        if let Some((_, val)) = resp.headers.iter().find(|(k, _)| k == &wanted) {
            vars.insert(var_name.clone(), val.clone());
            extracted_vars.insert(var_name.clone(), val.clone());
            keys.push(var_name.clone());
        }
    }

    for (var_name, cookie_name) in &step.extract_cookie {
        let wanted = cookie_name.trim();
        let found = step_cookies
            .iter()
            .rev()
            .find(|c| c.name == wanted)
            .or_else(|| cookie_jar.iter().rev().find(|c| c.name == wanted));
        if let Some(cookie) = found {
            vars.insert(var_name.clone(), cookie.value.clone());
            extracted_vars.insert(var_name.clone(), cookie.value.clone());
            keys.push(var_name.clone());
        }
    }

    keys
}

fn parse_structured_handoff(stdout: &str) -> Option<ParsedHandoffPayload> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }

    let last_line = trimmed
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty());

    let parsed_val = last_line
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|val| {
            val.as_object()
                .is_some_and(|obj| obj.contains_key("action"))
        })
        .or_else(|| {
            serde_json::from_str::<serde_json::Value>(trimmed)
                .ok()
                .filter(|val| {
                    val.as_object()
                        .is_some_and(|obj| obj.contains_key("action"))
                })
        })?;

    let obj = parsed_val.as_object()?;
    let action_str = obj.get("action")?.as_str()?;
    let action = match action_str.trim().to_ascii_lowercase().as_str() {
        "handoff_payment" => ScriptHandoffAction::HandoffPayment,
        "halt_verification" => ScriptHandoffAction::HaltVerification,
        "done" => ScriptHandoffAction::Done,
        "retry" => ScriptHandoffAction::Retry,
        _ => return None,
    };

    let checkout_url = obj
        .get("checkout_url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let order_id = obj
        .get("order_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let reason = obj
        .get("reason")
        .or_else(|| obj.get("message"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let default_domain = checkout_url
        .as_deref()
        .and_then(NetPolicyGuard::parse_url_host_port)
        .map(|(h, _)| h)
        .unwrap_or_default();

    let cookies = parse_handoff_cookies(obj, &default_domain);
    let vars = parse_handoff_vars(obj);

    Some(ParsedHandoffPayload {
        action,
        checkout_url,
        order_id,
        reason,
        cookies,
        vars,
    })
}

fn parse_handoff_cookies(
    obj: &serde_json::Map<String, serde_json::Value>,
    default_domain: &str,
) -> Vec<CookieRecord> {
    let mut cookies = Vec::new();
    let Some(arr) = obj.get("cookies").and_then(serde_json::Value::as_array) else {
        return cookies;
    };
    for item in arr {
        if let Ok(full) = serde_json::from_value::<CookieRecord>(item.clone()) {
            cookies.push(full);
        } else if let Some(c_obj) = item.as_object()
            && let Some(name) = c_obj.get("name").and_then(serde_json::Value::as_str)
            && let Some(value) = c_obj.get("value").and_then(serde_json::Value::as_str)
        {
            cookies.push(CookieRecord {
                name: name.to_owned(),
                value: value.to_owned(),
                domain: c_obj
                    .get("domain")
                    .and_then(serde_json::Value::as_str)
                    .map_or_else(|| default_domain.to_owned(), ToOwned::to_owned),
                path: c_obj
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .map_or_else(|| "/".to_owned(), ToOwned::to_owned),
                secure: c_obj
                    .get("secure")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                http_only: c_obj
                    .get("http_only")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                same_site: c_obj
                    .get("same_site")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned),
                expires: c_obj.get("expires").and_then(serde_json::Value::as_f64),
            });
        }
    }
    cookies
}

fn parse_handoff_vars(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let Some(vars_obj) = obj.get("vars").and_then(serde_json::Value::as_object) else {
        return vars;
    };
    for (k, v) in vars_obj {
        let rendered = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Null => continue,
            other => other.to_string(),
        };
        vars.insert(k.clone(), rendered);
    }
    vars
}

async fn read_bounded_stream<R: AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> std::io::Result<Vec<u8>> {
    let mut collected = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        if collected.len() < max_bytes {
            let remaining = max_bytes - collected.len();
            let take = read.min(remaining);
            collected.extend_from_slice(&chunk[..take]);
        }
    }
    Ok(collected)
}

fn write_private_temp_file(path: &Path, bytes: &[u8]) -> SahasraResult<()> {
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt as _;
        fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create private temp file `{}`: {err}",
                    path.display()
                ))
            })?
    };
    #[cfg(not(unix))]
    let mut file = fs::File::create(path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create temp file `{}`: {err}",
            path.display()
        ))
    })?;

    file.write_all(bytes).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to write temp file `{}`: {err}",
            path.display()
        ))
    })?;
    file.sync_all().map_err(|err| {
        SahasraError::Internal(format!(
            "failed to sync temp file `{}`: {err}",
            path.display()
        ))
    })?;
    Ok(())
}

fn atomic_write_script_file(path: &Path, bytes: &[u8]) -> SahasraResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create scripts directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    let tmp_path = PathBuf::from(format!("{}.tmp", path.display()));
    let mut file = fs::File::create(&tmp_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create temp script file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    file.write_all(bytes).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to write temp script file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    file.sync_all().map_err(|err| {
        SahasraError::Internal(format!(
            "failed to sync temp script file `{}`: {err}",
            tmp_path.display()
        ))
    })?;
    drop(file);
    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        SahasraError::Internal(format!(
            "failed to atomically promote `{}` to `{}`: {err}",
            tmp_path.display(),
            path.display()
        ))
    })?;
    Ok(())
}

/// Validates that a script name is a safe path-traversal-free identifier.
pub fn validate_script_name(name: &str) -> SahasraResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "invalid script name `{name}`; expected safe ASCII identifier without path traversal"
        )));
    }
    Ok(())
}

fn validate_upsert_payload(
    kind: ScriptKind,
    content: Option<&str>,
    pipeline: Option<&ProtocolPipelineSpec>,
) -> SahasraResult<()> {
    match kind {
        ScriptKind::ProtocolPipeline => {
            let Some(spec) = pipeline else {
                return Err(SahasraError::InvalidConfig(
                    "protocol_pipeline script requires a `pipeline` specification".to_owned(),
                ));
            };
            validate_pipeline_spec(spec)
        }
        ScriptKind::Python | ScriptKind::Bun | ScriptKind::Node | ScriptKind::Shell => {
            if content.is_none_or(|c| c.trim().is_empty()) {
                return Err(SahasraError::InvalidConfig(
                    "external script requires non-empty `content`".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

/// Validates a [`ProtocolPipelineSpec`] before registration or execution.
pub fn validate_pipeline_spec(spec: &ProtocolPipelineSpec) -> SahasraResult<()> {
    if spec.steps.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "protocol pipeline must contain at least one step".to_owned(),
        ));
    }
    for (idx, step) in spec.steps.iter().enumerate() {
        if step.name.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(format!(
                "pipeline step #{idx} name must not be empty"
            )));
        }
        let method = step.method.trim();
        if method.is_empty() || Method::from_bytes(method.as_bytes()).is_err() {
            return Err(SahasraError::InvalidConfig(format!(
                "pipeline step `{}` has invalid HTTP method `{method}`",
                step.name
            )));
        }
        let url = step.url.trim();
        if url.is_empty()
            || !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("{{"))
        {
            return Err(SahasraError::InvalidConfig(format!(
                "pipeline step `{}` URL must start with http://, https://, or a template variable",
                step.name
            )));
        }
        if step.expect_status_min < 100
            || step.expect_status_max > 599
            || step.expect_status_min > step.expect_status_max
        {
            return Err(SahasraError::InvalidConfig(format!(
                "pipeline step `{}` has invalid expected status range {}..={}",
                step.name, step.expect_status_min, step.expect_status_max
            )));
        }
    }
    Ok(())
}

fn load_user_scripts_sync(
    scripts_dir: &Path,
    builtins: &BTreeMap<String, ScriptRecord>,
    hot_reloaded: bool,
) -> SahasraResult<BTreeMap<String, StoredScript>> {
    if !scripts_dir.exists() {
        return Ok(BTreeMap::new());
    }
    let entries = fs::read_dir(scripts_dir).map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "failed to read scripts directory `{}`: {err}",
            scripts_dir.display()
        ))
    })?;

    let mut json_paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed inspecting entry in scripts dir `{}`: {err}",
                scripts_dir.display()
            ))
        })?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            json_paths.push(path);
        }
    }
    json_paths.sort();

    let mut loaded = BTreeMap::new();
    for path in json_paths {
        let raw = fs::read_to_string(&path).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed reading script file `{}`: {err}",
                path.display()
            ))
        })?;
        let mut record: ScriptRecord = serde_json::from_str(&raw).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "invalid script JSON in `{}`: {err}",
                path.display()
            ))
        })?;
        validate_script_name(&record.name)?;
        if builtins.contains_key(&record.name) {
            continue;
        }
        validate_upsert_payload(
            record.kind,
            record.content.as_deref(),
            record.pipeline.as_ref(),
        )?;
        record.source = ScriptSource::User;
        record.path = Some(path.display().to_string());
        loaded.insert(
            record.name.clone(),
            StoredScript {
                record,
                hot_reloaded,
            },
        );
    }

    Ok(loaded)
}

fn summary_from_record(rec: &ScriptRecord, hot_reloaded: bool) -> ScriptSummary {
    ScriptSummary {
        name: rec.name.clone(),
        kind: rec.kind,
        description: rec.description.clone(),
        source: rec.source,
        path: rec.path.clone(),
        hot_reloaded,
        updated_at: rec.updated_at,
        tags: rec.tags.clone(),
    }
}

fn builtin_script_templates() -> BTreeMap<String, ScriptRecord> {
    let now = Utc::now();
    let mut map = BTreeMap::new();
    for rec in [
        builtin_order_pipeline_template(now),
        builtin_restock_probe_template(now),
        builtin_webhook_monitor_template(now),
    ] {
        map.insert(rec.name.clone(), rec);
    }
    map
}

fn builtin_order_pipeline_template(now: DateTime<Utc>) -> ScriptRecord {
    let mut session_extract = BTreeMap::new();
    session_extract.insert("csrf".to_owned(), "csrf".to_owned());
    let mut reserve_headers = BTreeMap::new();
    reserve_headers.insert("X-CSRF".to_owned(), "{{csrf}}".to_owned());
    reserve_headers.insert("X-Request-Id".to_owned(), "{{uuid}}".to_owned());
    let mut order_extract = BTreeMap::new();
    order_extract.insert("order_id".to_owned(), "data.order_id".to_owned());
    order_extract.insert("checkout_url".to_owned(), "data.checkout_url".to_owned());
    let mut vars = BTreeMap::new();
    vars.insert("base_url".to_owned(), "https://shop.example".to_owned());
    vars.insert("sku".to_owned(), "SKU-DEMO".to_owned());

    ScriptRecord {
        name: "builtin-order-pipeline".to_owned(),
        kind: ScriptKind::ProtocolPipeline,
        description: "Zero-browser 3-step session -> reserve -> order pipeline with automatic cookie/CSRF chaining and human payment Takeover handoff".to_owned(),
        source: ScriptSource::Builtin,
        path: None,
        content: None,
        pipeline: Some(ProtocolPipelineSpec {
            steps: vec![
                ProtocolPipelineStep {
                    name: "session".to_owned(),
                    method: "GET".to_owned(),
                    url: "{{base_url}}/api/session".to_owned(),
                    headers: BTreeMap::new(),
                    body: None,
                    extract_json: session_extract,
                    extract_header: BTreeMap::new(),
                    extract_cookie: BTreeMap::new(),
                    expect_status_min: 200,
                    expect_status_max: 299,
                    timeout_ms: Some(5_000),
                },
                ProtocolPipelineStep {
                    name: "reserve".to_owned(),
                    method: "POST".to_owned(),
                    url: "{{base_url}}/api/reserve".to_owned(),
                    headers: reserve_headers,
                    body: Some(r#"{"sku":"{{sku}}","ts":"{{unix_ms}}"}"#.to_owned()),
                    extract_json: BTreeMap::new(),
                    extract_header: BTreeMap::new(),
                    extract_cookie: BTreeMap::new(),
                    expect_status_min: 200,
                    expect_status_max: 299,
                    timeout_ms: Some(5_000),
                },
                ProtocolPipelineStep {
                    name: "order".to_owned(),
                    method: "POST".to_owned(),
                    url: "{{base_url}}/api/order".to_owned(),
                    headers: BTreeMap::new(),
                    body: Some(r#"{"sku":"{{sku}}"}"#.to_owned()),
                    extract_json: order_extract,
                    extract_header: BTreeMap::new(),
                    extract_cookie: BTreeMap::new(),
                    expect_status_min: 200,
                    expect_status_max: 299,
                    timeout_ms: Some(5_000),
                },
            ],
            vars,
            handoff_checkout_var: Some("checkout_url".to_owned()),
            handoff_order_id_var: Some("order_id".to_owned()),
            materialize_browser_on_handoff: true,
        }),
        tags: vec![
            "builtin".to_owned(),
            "zero-browser".to_owned(),
            "order".to_owned(),
        ],
        updated_at: now,
    }
}

fn builtin_restock_probe_template(now: DateTime<Utc>) -> ScriptRecord {
    let mut extract = BTreeMap::new();
    extract.insert("in_stock".to_owned(), "in_stock".to_owned());
    extract.insert("price".to_owned(), "price".to_owned());
    let mut vars = BTreeMap::new();
    vars.insert(
        "probe_url".to_owned(),
        "https://shop.example/api/stock".to_owned(),
    );

    ScriptRecord {
        name: "builtin-restock-probe".to_owned(),
        kind: ScriptKind::ProtocolPipeline,
        description: "Zero-browser inventory & price restock probe extracting availability JSON fields without launching Chromium".to_owned(),
        source: ScriptSource::Builtin,
        path: None,
        content: None,
        pipeline: Some(ProtocolPipelineSpec {
            steps: vec![ProtocolPipelineStep {
                name: "probe_stock".to_owned(),
                method: "GET".to_owned(),
                url: "{{probe_url}}".to_owned(),
                headers: BTreeMap::new(),
                body: None,
                extract_json: extract,
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            }],
            vars,
            handoff_checkout_var: None,
            handoff_order_id_var: None,
            materialize_browser_on_handoff: false,
        }),
        tags: vec![
            "builtin".to_owned(),
            "zero-browser".to_owned(),
            "restock".to_owned(),
        ],
        updated_at: now,
    }
}

fn builtin_webhook_monitor_template(now: DateTime<Utc>) -> ScriptRecord {
    let mut extract = BTreeMap::new();
    extract.insert("status".to_owned(), "status".to_owned());
    let mut vars = BTreeMap::new();
    vars.insert(
        "target_url".to_owned(),
        "https://status.example/health".to_owned(),
    );

    ScriptRecord {
        name: "builtin-webhook-monitor".to_owned(),
        kind: ScriptKind::ProtocolPipeline,
        description: "Zero-browser HTTP endpoint & webhook health monitor pipeline".to_owned(),
        source: ScriptSource::Builtin,
        path: None,
        content: None,
        pipeline: Some(ProtocolPipelineSpec {
            steps: vec![ProtocolPipelineStep {
                name: "check_endpoint".to_owned(),
                method: "GET".to_owned(),
                url: "{{target_url}}".to_owned(),
                headers: BTreeMap::new(),
                body: None,
                extract_json: extract,
                extract_header: BTreeMap::new(),
                extract_cookie: BTreeMap::new(),
                expect_status_min: 200,
                expect_status_max: 299,
                timeout_ms: Some(5_000),
            }],
            vars,
            handoff_checkout_var: None,
            handoff_order_id_var: None,
            materialize_browser_on_handoff: false,
        }),
        tags: vec![
            "builtin".to_owned(),
            "zero-browser".to_owned(),
            "monitor".to_owned(),
        ],
        updated_at: now,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn rfc4231_hmac_sha256_vectors_match_exactly() {
        // RFC 4231 Test Case 1
        let key1 = [0x0b_u8; 20];
        assert_eq!(
            hmac_sha256_hex(&key1, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // RFC 4231 Test Case 2
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 4231 Test Case 6 (key > 64 bytes -> hashed first)
        let key6 = [0xaa_u8; 131];
        assert_eq!(
            hmac_sha256_hex(
                &key6,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn template_interpolation_handles_builtins_nested_json_and_secret_redaction() {
        let mut vars = BTreeMap::new();
        vars.insert("csrf".to_owned(), "tok-99".to_owned());
        vars.insert("sku".to_owned(), "GPU".to_owned());
        let mut secrets = Vec::new();

        let rendered = interpolate_template(
            r#"{"a":{"csrf":"{{csrf}}","hash":"{{sha256:{{sku}}:{{csrf}}}}","b64":"{{base64:{{sku}}}}"}}"#,
            &vars,
            &mut secrets,
        )
        .expect("interpolate nested");
        let expected_hash = sha256_hex(b"GPU:tok-99");
        let expected_b64 = STANDARD.encode(b"GPU");
        assert!(rendered.contains("\"csrf\":\"tok-99\""));
        assert!(rendered.contains(&format!("\"hash\":\"{expected_hash}\"")));
        assert!(rendered.contains(&format!("\"b64\":\"{expected_b64}\"")));

        let uuid = interpolate_template("{{uuid}}", &vars, &mut secrets).expect("uuid");
        assert_eq!(uuid.len(), 36);
        assert_eq!(&uuid[14..15], "4");

        let redacted = redact_secrets(
            "failed calling https://api.test/?secret=topsecret123&k=abc",
            &["topsecret123".to_owned()],
        );
        assert_eq!(
            redacted,
            "failed calling https://api.test/?secret=[REDACTED]&k=abc"
        );
    }

    #[test]
    fn rejects_path_traversal_script_names() {
        assert!(validate_script_name("valid-script_01.v2").is_ok());
        for bad in ["", "../escape", "a/b", "a\\b", ".hidden", "foo..bar", "a b"] {
            assert!(
                validate_script_name(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn parses_structured_handoff_from_last_json_line() {
        let stdout = "debug line\n{\"action\":\"handoff_payment\",\"checkout_url\":\"http://127.0.0.1/pay\",\"order_id\":\"PY-1\",\"vars\":{\"stage\":\"done\"}}\n";
        let parsed = parse_structured_handoff(stdout).expect("handoff parsed");
        assert_eq!(parsed.action, ScriptHandoffAction::HandoffPayment);
        assert_eq!(parsed.checkout_url.as_deref(), Some("http://127.0.0.1/pay"));
        assert_eq!(parsed.order_id.as_deref(), Some("PY-1"));
        assert_eq!(parsed.vars.get("stage").map(String::as_str), Some("done"));
    }
}
