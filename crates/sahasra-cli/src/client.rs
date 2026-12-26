//! Async HTTP/1.1 client over Unix Domain Socket (`sahasrad.sock`) using `hyper` + `tokio`.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use sahasra_core::browser_dialogs::{
    BrowserDialogResolution, BrowserDialogStatus, ResolveBrowserDialog,
};
use sahasra_core::downloads::{
    BrowserDownload, BrowserDownloadCommand, BrowserDownloadContent, BrowserDownloadList,
};
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, BrowserEngine, CloudNodeHealth,
    CloudNodeSpec, CommercialFeature, ConsoleLogResponse, ConsoleQuery, CreateHandRequest, Edition,
    EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, FleetPlacementDecision, FleetSnapshot,
    HandId, HandState, HandSummary, HealthResponse, InteractionMode, IsolationLevel,
    LicenseStatusResponse, NavigateRequest, NavigateResponse, NetworkLogResponse, NetworkQuery,
    OverflowMode, PdfExportRequest, PdfExportResponse, RbacRole, RoutingMode, ScreenshotRequest,
    ScreenshotResponse, SnapshotRequest, SnapshotResponse, SwarmRunRequest, SwarmRunStatus,
    TakeoverRequest,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::{Notify, watch};

use crate::error::CliError;

const HEADER_SAHASRA_CLIENT: HeaderName = HeaderName::from_static("x-sahasra-client");
const HEADER_SAHASRA_CALLER: HeaderName = HeaderName::from_static("x-sahasra-caller");

const fn default_true() -> bool {
    true
}

/// Request payload for `POST /v1/shutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownRequest {
    pub force: bool,
}

/// Request payload for `POST /v1/hands/{id}/resume`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResumeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default = "default_true")]
    pub snapshot: bool,
}

/// Normalized Enclave summary returned by [`DaemonClient::list_enclaves`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnclaveInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "policy", alias = "policy_mode")]
    pub mode: EnclavePolicyMode,
    #[serde(default)]
    pub isolation_level: IsolationLevel,
    #[serde(default)]
    pub active_hands: Option<usize>,
}

/// Wire compatibility wrapper accepting either full [`EnclaveConfig`] or flat [`EnclaveInfo`].
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum EnclaveWireItem {
    Config(Box<EnclaveConfig>),
    Summary(EnclaveInfo),
}

impl From<EnclaveWireItem> for EnclaveInfo {
    fn from(item: EnclaveWireItem) -> Self {
        match item {
            EnclaveWireItem::Config(cfg) => Self {
                name: cfg.enclave.name,
                description: cfg.enclave.description,
                mode: cfg.policy.mode,
                isolation_level: cfg.network.isolation_level,
                active_hands: None,
            },
            EnclaveWireItem::Summary(summary) => summary,
        }
    }
}

/// Request payload for `POST /v1/hands/{id}/hibernate`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HibernateHandRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Response payload for `POST /v1/hands/{id}/takeover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverHandResponse {
    pub hand_id: HandId,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
    #[serde(default)]
    pub takeover_token: String,
    #[serde(default = "default_true")]
    pub agent_queue_frozen: bool,
    #[serde(default = "default_true")]
    pub zero_restart: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<HandSummary>,
}

/// Wire compatibility wrapper accepting either a plain [`HandSummary`] (mock/legacy)
/// or a rich daemon `TakeoverResponse` from `POST /v1/hands/{id}/takeover`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TakeoverWireResponse {
    Summary(Box<HandSummary>),
    Rich(Box<TakeoverHandResponse>),
}

impl From<TakeoverWireResponse> for TakeoverHandResponse {
    fn from(wire: TakeoverWireResponse) -> Self {
        match wire {
            TakeoverWireResponse::Rich(resp) => *resp,
            TakeoverWireResponse::Summary(hand) => Self {
                hand_id: hand.hand_id.clone(),
                state: hand.state,
                interaction_mode: hand.interaction_mode,
                takeover_token: String::new(),
                agent_queue_frozen: hand.state == HandState::Paused,
                zero_restart: true,
                reason: None,
                url: hand.url.clone(),
                hand: Some(*hand),
            },
        }
    }
}

/// Response payload for `POST /v1/hands/{id}/resume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeHandResponse {
    pub hand_id: HandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<BrowserEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_state: Option<HandState>,
    pub state: HandState,
    pub interaction_mode: InteractionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub snapshot_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_note: Option<String>,
    #[serde(default)]
    pub agent_queue_frozen: bool,
    #[serde(default)]
    pub restored_from_checkpoint: bool,
    #[serde(default)]
    pub cookies_restored: usize,
    #[serde(default)]
    pub local_storage_restored: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<HandSummary>,
}

/// Wire compatibility wrapper accepting either a plain [`HandSummary`] (mock/legacy)
/// or a rich daemon `ResumeResponse` from `POST /v1/hands/{id}/resume`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ResumeWireResponse {
    Summary(Box<HandSummary>),
    Rich(Box<ResumeHandResponse>),
}

impl From<ResumeWireResponse> for ResumeHandResponse {
    fn from(wire: ResumeWireResponse) -> Self {
        match wire {
            ResumeWireResponse::Rich(resp) => *resp,
            ResumeWireResponse::Summary(hand) => Self {
                hand_id: hand.hand_id.clone(),
                engine: Some(hand.engine),
                previous_state: None,
                state: hand.state,
                interaction_mode: hand.interaction_mode,
                url: hand.url.clone(),
                snapshot_rev: hand.snapshot_rev,
                human_note: None,
                agent_queue_frozen: false,
                restored_from_checkpoint: false,
                cookies_restored: 0,
                local_storage_restored: 0,
                hand: Some(*hand),
            },
        }
    }
}

/// Response payload for `POST /v1/hands/{id}/hibernate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HibernateHandResponse {
    pub hand_id: HandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_state: Option<HandState>,
    pub state: HandState,
    #[serde(default)]
    pub child_processes: usize,
    #[serde(default)]
    pub rss_mb: u64,
    #[serde(default)]
    pub checkpoint_saved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub cookies_saved: usize,
    #[serde(default)]
    pub local_storage_keys: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<HandSummary>,
}

/// Wire compatibility wrapper accepting either a plain [`HandSummary`] (mock/legacy)
/// or a rich daemon `HibernateResponse` from `POST /v1/hands/{id}/hibernate`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum HibernateWireResponse {
    Summary(Box<HandSummary>),
    Rich(Box<HibernateHandResponse>),
}

impl From<HibernateWireResponse> for HibernateHandResponse {
    fn from(wire: HibernateWireResponse) -> Self {
        match wire {
            HibernateWireResponse::Rich(resp) => *resp,
            HibernateWireResponse::Summary(hand) => Self {
                hand_id: hand.hand_id.clone(),
                previous_state: None,
                state: hand.state,
                child_processes: 0,
                rss_mb: hand.rss_mb,
                checkpoint_saved: hand.state == HandState::Hibernated,
                url: hand.url.clone(),
                cookies_saved: 0,
                local_storage_keys: 0,
                hand: Some(*hand),
            },
        }
    }
}

/// Request payload for `POST /v1/hands/{id}/migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateHandRequest {
    pub target_mode: EngineMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Response payload for `POST /v1/hands/{id}/migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateHandResponse {
    pub hand_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_mode: Option<EngineMode>,
    pub to_mode: EngineMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_engine: Option<BrowserEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_engine: Option<BrowserEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_preserved: Option<bool>,
    #[serde(default)]
    pub migrated_cookies: usize,
    #[serde(default)]
    pub migrated_storage_keys: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<HandSummary>,
}

/// Wire compatibility wrapper accepting either a rich [`MigrateHandResponse`]
/// or a plain [`HandSummary`] payload from `POST /v1/hands/{id}/migrate`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MigrateWireResponse {
    Rich(Box<MigrateHandResponse>),
    Summary(Box<HandSummary>),
}

impl From<MigrateWireResponse> for MigrateHandResponse {
    fn from(wire: MigrateWireResponse) -> Self {
        match wire {
            MigrateWireResponse::Rich(mut resp) => {
                if let Some(engine) = resp.to_engine {
                    resp.target_engine = Some(engine.as_str().to_owned());
                }
                *resp
            }
            MigrateWireResponse::Summary(hand) => Self {
                hand_id: hand.hand_id.as_str().to_owned(),
                from_mode: None,
                to_mode: hand.engine_mode,
                from_engine: None,
                to_engine: Some(hand.engine),
                target_engine: Some(hand.engine.as_str().to_owned()),
                url_preserved: None,
                migrated_cookies: 0,
                migrated_storage_keys: 0,
                warnings: Vec::new(),
                hand: Some(*hand),
            },
        }
    }
}

/// Request payload for `POST /v1/dags/runs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DagRunRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,
    pub nodes: Vec<serde_json::Value>,
}

/// Per-node execution summary nested inside [`DagRunSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeSummary {
    #[serde(alias = "node_id")]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Summary of a workflow DAG run returned by `/v1/dags/runs` endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DagRunSummary {
    pub run_id: String,
    #[serde(default, alias = "name")]
    pub workflow_name: String,
    pub state: serde_json::Value,
    #[serde(default)]
    pub enclaves: Vec<String>,
    #[serde(default)]
    pub pending_gates: Vec<String>,
    #[serde(default)]
    pub completed_nodes: usize,
    #[serde(default)]
    pub total_nodes: usize,
    #[serde(default)]
    pub nodes: Vec<DagNodeSummary>,
}

/// [`SwarmRunStatus`] paired with optional participating Enclave scope metadata from `sahasrad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmStatusWithScope {
    pub status: SwarmRunStatus,
    pub enclaves: Vec<String>,
}

impl DagRunSummary {
    /// Returns a human-readable state label supporting both plain string states (e.g. `"completed"`)
    /// and tagged objects (e.g. `{"state": "paused_for_approval", ...}`).
    pub fn state_label(&self) -> String {
        match &self.state {
            serde_json::Value::String(label) => label.clone(),
            serde_json::Value::Object(map) => {
                if let Some(label) = map
                    .get("state")
                    .or_else(|| map.get("status"))
                    .and_then(serde_json::Value::as_str)
                {
                    label.to_owned()
                } else {
                    self.state.to_string()
                }
            }
            serde_json::Value::Null => "unknown".to_owned(),
            other => other.to_string(),
        }
    }
}

/// Request payload for `POST /v1/dags/runs/{id}/approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagApproveRequest {
    pub node_id: String,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Request payload for `POST /v1/dags/runs/{id}/resume`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DagResumeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
}

/// Request payload for `POST /v1/multicursor/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSyncGroupRequest {
    pub leader: String,
    pub followers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_ms: Option<u64>,
}

/// Summary of a Multi-Cursor synchronization group returned by `/v1/multicursor/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncGroupSummary {
    pub group_id: String,
    pub leader: String,
    #[serde(default)]
    pub followers: Vec<String>,
    #[serde(default)]
    pub jitter_ms: u64,
    #[serde(default)]
    pub active: bool,
}

/// Request payload for `POST /v1/multicursor/groups/{id}/broadcast`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBroadcastRequest {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// Delivery receipt returned by `POST /v1/multicursor/groups/{id}/broadcast`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBroadcastResponse {
    pub group_id: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub delivered: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub failed: usize,
    #[serde(default)]
    pub total_followers: usize,
}

/// Enclave loopback proxy status returned by `GET /v1/enclaves/{name}/proxy/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnclaveProxyStatus {
    pub enclave: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default, alias = "addr", alias = "proxy_url")]
    pub listen_addr: Option<String>,
    #[serde(default)]
    pub isolation_level: IsolationLevel,
}

/// Capability, provenance, and licensing entry nested inside [`EngineMatrixReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct EngineMatrixEntry {
    pub engine_id: String,
    #[serde(default)]
    pub engine: Option<BrowserEngine>,
    pub engine_mode: EngineMode,
    pub available: bool,
    pub built_in: bool,
    pub byob_agpl_external: bool,
    #[serde(default)]
    pub binary_path: Option<PathBuf>,
    #[serde(default)]
    pub discovery_source: Option<String>,
    pub license: String,
    pub supports_zero_restart_takeover: bool,
    pub cold_start_class: String,
    pub notes: String,
}

/// Multi-engine host capability matrix returned by `GET /v1/engines`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineMatrixReport {
    pub host_os: String,
    pub host_arch: String,
    pub default_full_engine: String,
    pub default_eco_engine: String,
    #[serde(default)]
    pub entries: Vec<EngineMatrixEntry>,
}

/// Host L3 capability probe DTO nested inside [`EnclaveIsolationReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct L3CapabilityProbeDto {
    pub os: String,
    pub arch: String,
    pub backend: String,
    pub kernel_enforcement_ready: bool,
    pub requires_privileged_helper: bool,
    #[serde(default)]
    pub unprivileged_userns_available: Option<bool>,
    #[serde(default)]
    pub nft_binary_available: bool,
    #[serde(default)]
    pub unshare_binary_available: bool,
    #[serde(default)]
    pub container_runtime_available: Option<String>,
    #[serde(default)]
    pub advisory_notes: Vec<String>,
}

/// Individual isolation preflight check item nested inside [`PreflightCheckReportDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightCheckItemDto {
    pub id: String,
    pub status: String,
    pub message: String,
    #[serde(default)]
    pub remediation: Option<String>,
}

/// Isolation preflight check report DTO nested inside [`EnclaveIsolationReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreflightCheckReportDto {
    pub os: String,
    pub arch: String,
    pub isolation_level: IsolationLevel,
    pub routing_mode: RoutingMode,
    #[serde(default)]
    pub host_isolation: serde_json::Value,
    #[serde(default)]
    pub items: Vec<PreflightCheckItemDto>,
}

/// Cross-platform L3 isolation plan DTO nested inside [`EnclaveIsolationReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct L3IsolationPlanDto {
    pub enclave_name: String,
    pub isolation_level: IsolationLevel,
    pub routing_mode: RoutingMode,
    pub strict_isolation: bool,
    pub backend: String,
    pub loopback_proxy_addr: String,
    #[serde(default)]
    pub linux_nftables_table: String,
    #[serde(default)]
    pub linux_nftables_ruleset: String,
    #[serde(default)]
    pub linux_unshare_args: Vec<String>,
    #[serde(default)]
    pub macos_advisory: serde_json::Value,
    #[serde(default)]
    pub windows_wfp_advisory: Option<String>,
}

/// Enclave isolation capability, preflight, and L3 plan report returned by `GET /v1/enclaves/{name}/isolation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnclaveIsolationReport {
    pub enclave: String,
    pub isolation_level: IsolationLevel,
    pub host_capabilities: L3CapabilityProbeDto,
    pub preflight: PreflightCheckReportDto,
    pub l3_plan: L3IsolationPlanDto,
}

/// Response payload returned by `GET /v1/audit/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditExportResponse {
    pub format: String,
    pub count: usize,
    pub chain_valid: bool,
    #[serde(default)]
    pub head_hash: Option<String>,
    pub content: String,
}

/// HTTP method supported by `POST /v1/hands/api/invoke`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ApiHttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl ApiHttpMethod {
    /// Returns the canonical uppercase HTTP method string (e.g. `"GET"`, `"POST"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
        }
    }
}

impl fmt::Display for ApiHttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured HTTP/REST/GraphQL request specification nested inside [`InvokeApiHandRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiRequestSpec {
    pub method: ApiHttpMethod,
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql_variables: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_response_bytes: Option<usize>,
}

/// Request payload for `POST /v1/hands/api/invoke`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeApiHandRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<String>,
    pub request: ApiRequestSpec,
}

/// Response payload returned by `POST /v1/hands/api/invoke`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiResponseResult {
    pub hand_id: String,
    pub enclave: String,
    pub method: ApiHttpMethod,
    pub url: String,
    pub status_code: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_text: String,
    #[serde(default)]
    pub body_json: Option<serde_json::Value>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub latency_ms: u64,
}

/// Request payload for `POST /v1/hands/mcp/call`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallMcpHandRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
}

/// Response payload returned by `POST /v1/hands/mcp/call`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolCallResult {
    pub hand_id: String,
    pub tool_name: String,
    pub is_error: bool,
    pub content: serde_json::Value,
    #[serde(default)]
    pub latency_ms: u64,
}

/// Screen-space bounding rectangle of a desktop window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Visible desktop application window metadata returned inside [`DesktopActionResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindowInfo {
    pub window_id: String,
    pub app_name: String,
    pub title: String,
    pub bounds: DesktopRect,
    pub focused: bool,
}

/// Internally tagged desktop GUI inspection or input action nested inside [`DesktopActionRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DesktopAction {
    ListWindows,
    FocusWindow {
        app_name: String,
    },
    Click {
        x: i32,
        y: i32,
        button: String,
    },
    TypeText {
        text: String,
    },
    PressKey {
        key: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    ReadAccessibilityTree {
        app_name: String,
        max_depth: u32,
    },
}

/// Request payload for `POST /v1/hands/desktop/action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopActionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_mock: Option<bool>,
    pub action: DesktopAction,
}

/// Response payload returned by `POST /v1/hands/desktop/action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopActionResult {
    pub hand_id: String,
    pub action_kind: String,
    pub ok: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub windows: Vec<DesktopWindowInfo>,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub latency_ms: u64,
}

/// Request payload for `POST /v1/license/activate` and `POST /v1/license/verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseKeyRequest {
    pub license_key: String,
}

/// Response payload returned by `POST /v1/license/verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseVerifyResponse {
    pub valid: bool,
    #[serde(default)]
    pub edition: Option<Edition>,
    #[serde(default)]
    pub license_id: Option<String>,
    #[serde(default)]
    pub holder: Option<String>,
    #[serde(default)]
    pub seats: Option<u32>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub enabled_features: Vec<CommercialFeature>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Response payload returned by `GET /v1/rbac/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacStatusResponse {
    pub enabled: bool,
    pub mode: String,
    pub token_count: usize,
    pub current_principal: String,
    #[serde(default)]
    pub current_roles: Vec<String>,
}

/// Request payload for `POST /v1/rbac/tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintTokenRequest {
    pub principal: String,
    pub role: RbacRole,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_enclaves: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

/// Response payload returned by `POST /v1/rbac/tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintTokenResponse {
    pub token_id: String,
    pub principal: String,
    pub role: RbacRole,
    pub token: String,
    pub created_at: String,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// Response payload returned by `DELETE /v1/rbac/tokens/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeTokenResponse {
    pub token_id: String,
    pub revoked: bool,
}

/// Request payload for `POST /v1/fleet/nodes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterFleetNodeRequest {
    pub node_id: String,
    pub region: String,
    pub endpoint_url: String,
    pub total_ram_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_ram_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_hands: Option<u32>,
    pub max_hands: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_engines: Vec<BrowserEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<CloudNodeHealth>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// Response payload returned by `DELETE /v1/fleet/nodes/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveFleetNodeResponse {
    pub removed: bool,
    pub node_id: String,
}

/// Trigger configuration for `POST /v1/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchTriggerDto {
    At {
        run_at: String,
        #[serde(default)]
        prewarm_secs: u64,
    },
    Poll {
        #[serde(default)]
        interval_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_attempts: Option<u32>,
        #[serde(default)]
        watch_mode: EngineMode,
        #[serde(default)]
        condition: WatchConditionDto,
    },
}

/// Condition evaluated against live snapshots during `poll` watching.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchConditionDto {
    #[default]
    Always,
    TextContains {
        needle: String,
        #[serde(default)]
        case_sensitive: bool,
    },
    TextAbsent {
        needle: String,
        #[serde(default)]
        case_sensitive: bool,
    },
    ElementPresent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        name_contains: String,
    },
}

/// Pre-payment automation step executed after trigger fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchActionStepDto {
    Navigate {
        url: String,
    },
    ClickText {
        name_contains: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    TypeInto {
        name_contains: String,
        text: String,
        #[serde(default)]
        submit: bool,
    },
    PressKey {
        key: String,
    },
    WaitMs {
        ms: u64,
    },
}

/// Execution profile controlling browser/protocol speed vs. compatibility for scheduled tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleExecutionProfileDto {
    /// Standard browser automation workflow (default).
    #[default]
    #[serde(alias = "standard")]
    StandardBrowser,
    /// Low-latency pre-warmed browser execution with calibrated clock and fast triggers.
    #[serde(alias = "turbo")]
    TurboBrowser,
    /// Protocol-level probe/action paired with zero-restart browser payment handoff.
    #[serde(alias = "hybrid")]
    HybridProtocol,
    /// Zero-browser script or protocol pipeline execution with optional human payment handoff.
    #[serde(alias = "script")]
    ScriptPipeline,
}

impl ScheduleExecutionProfileDto {
    /// Returns the canonical snake_case wire profile identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StandardBrowser => "standard_browser",
            Self::TurboBrowser => "turbo_browser",
            Self::HybridProtocol => "hybrid_protocol",
            Self::ScriptPipeline => "script_pipeline",
        }
    }
}

impl fmt::Display for ScheduleExecutionProfileDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lightweight HTTP/JSON availability probe configuration for `hybrid_protocol` watches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolProbeDto {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respect_etag: Option<bool>,
}

/// Protocol-level pre-payment action configuration for `hybrid_protocol` watches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolActionDto {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_checkout_url_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_order_id_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_status_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_status_max: Option<u16>,
}

/// Request payload for `POST /v1/schedules`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateScheduleRequestDto {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_hand_id: Option<String>,
    pub trigger: WatchTriggerDto,
    #[serde(default)]
    pub pre_payment_actions: Vec<WatchActionStepDto>,
    #[serde(default = "default_handoff_mode")]
    pub handoff_mode: String,
    #[serde(default = "default_true")]
    pub notify_desktop: bool,
    #[serde(default)]
    pub captcha_guard_keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_profile: Option<ScheduleExecutionProfileDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibrate_server_clock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_probe: Option<ProtocolProbeDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_action: Option<ProtocolActionDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_pipeline: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub script_vars: BTreeMap<String, String>,
}

fn default_handoff_mode() -> String {
    "wait_for_human_payment".to_owned()
}

/// Request payload for `POST /v1/schedules/{id}/complete`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompleteScheduleRequestDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub resume_after_verification: bool,
}

/// Status summary returned by `/v1/schedules*` endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleTaskSummaryDto {
    pub schedule_id: String,
    pub name: String,
    pub enclave: String,
    pub url: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_token: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub countdown_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub notify_desktop: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_offset_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_rtt_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dispatch_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dispatch_latency_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persisted: Option<bool>,
}

/// Response payload for `DELETE /v1/schedules/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelScheduleResponseDto {
    pub cancelled: bool,
    pub schedule_id: String,
}

/// OTA release channel accepted by `POST /v1/system/update/check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaChannelDto {
    /// Production stable release channel.
    #[default]
    Stable,
    /// Pre-release beta channel.
    Beta,
    /// Bleeding-edge nightly channel.
    Nightly,
}

impl OtaChannelDto {
    /// Returns the canonical lowercase channel identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Nightly => "nightly",
        }
    }
}

impl fmt::Display for OtaChannelDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Post-upgrade session recovery report nested inside [`OtaStatusResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HotUpgradeRecoveryReport {
    #[serde(default)]
    pub recovered: bool,
    #[serde(default)]
    pub from_version: String,
    #[serde(default)]
    pub to_version: String,
    #[serde(default)]
    pub hands_restored: usize,
    #[serde(default)]
    pub hands_failed: usize,
    #[serde(default)]
    pub schedules_restored: usize,
    #[serde(default)]
    pub recovered_at: String,
}

const fn default_ota_check_interval_secs() -> u64 {
    3_600
}

/// Auto-OTA background update policy returned by and posted to `/v1/system/update/policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct OtaAutoPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_ota_check_interval_secs")]
    pub check_interval_secs: u64,
    #[serde(default)]
    pub auto_stage: bool,
    #[serde(default)]
    pub auto_apply_when_idle: bool,
    #[serde(default)]
    pub channel: OtaChannelDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_url: Option<String>,
    #[serde(default = "default_true")]
    pub require_ed25519_signature: bool,
}

impl Default for OtaAutoPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            check_interval_secs: default_ota_check_interval_secs(),
            auto_stage: false,
            auto_apply_when_idle: false,
            channel: OtaChannelDto::Stable,
            manifest_url: None,
            require_ed25519_signature: true,
        }
    }
}

/// Response payload returned by `GET /v1/system/update/status`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStatusResponse {
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub available_version: Option<String>,
    #[serde(default)]
    pub staged_version: Option<String>,
    #[serde(default)]
    pub staged_path: Option<String>,
    #[serde(default)]
    pub staged_sha256: Option<String>,
    #[serde(default)]
    pub signature_verified: bool,
    #[serde(default)]
    pub busy_sessions: usize,
    #[serde(default)]
    pub busy_reason: Option<String>,
    #[serde(default)]
    pub deferred_apply: bool,
    #[serde(default)]
    pub rollback_available: bool,
    #[serde(default)]
    pub previous_binary_path: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub hot_reloads_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recovery: Option<HotUpgradeRecoveryReport>,
}

/// Request payload for `POST /v1/system/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaCheckRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<OtaChannelDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_url: Option<String>,
}

/// Deserializes `status` on OTA action responses accepting either a canonical
/// `sahasrad` [`OtaStatusResponse`] object (extracting its `state` label) or a
/// plain status string.
fn deserialize_ota_status_label<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(value) = value else {
        return Ok(String::new());
    };
    match value {
        serde_json::Value::String(label) => Ok(label),
        serde_json::Value::Object(map) => Ok(map
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()),
        serde_json::Value::Null => Ok(String::new()),
        other => Ok(other.to_string()),
    }
}

/// Response payload returned by `POST /v1/system/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaCheckResponse {
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub artifact_url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub signature_b64: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_ota_status_label")]
    pub status: String,
}

/// Request payload for `POST /v1/system/update/stage`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStageRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key_b64: Option<String>,
}

/// Response payload returned by `POST /v1/system/update/stage`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStageResponse {
    #[serde(default)]
    pub staged_version: String,
    #[serde(default)]
    pub staged_path: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub bytes_written: u64,
    #[serde(default)]
    pub signature_verified: bool,
    #[serde(default, deserialize_with = "deserialize_ota_status_label")]
    pub status: String,
}

/// Request payload for `POST /v1/system/update/apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaApplyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer_while_busy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

/// Response payload returned by `POST /v1/system/update/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaApplyResponse {
    #[serde(default)]
    pub applied: bool,
    #[serde(default)]
    pub deferred: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub active_version: String,
    #[serde(default)]
    pub target_version: Option<String>,
    #[serde(default)]
    pub busy_sessions: usize,
    #[serde(default)]
    pub busy_reason: Option<String>,
    #[serde(default)]
    pub checkpoint_path: Option<String>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default, deserialize_with = "deserialize_ota_status_label")]
    pub status: String,
}

/// Response payload returned by `POST /v1/system/update/rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaRollbackResponse {
    #[serde(default)]
    pub rolled_back: bool,
    #[serde(default)]
    pub restored_version: Option<String>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default, deserialize_with = "deserialize_ota_status_label")]
    pub status: String,
}

/// Request payload for `POST /v1/system/reload`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConfigReloadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclaves_dir: Option<String>,
}

/// Response payload returned by `POST /v1/system/reload`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConfigReloadResponse {
    #[serde(default)]
    pub reloaded: bool,
    #[serde(default)]
    pub max_ram_mb: u64,
    #[serde(default)]
    pub max_concurrent_hands: usize,
    #[serde(default)]
    pub enclaves_loaded: usize,
    #[serde(default)]
    pub reload_count: u64,
    #[serde(default)]
    pub active_hands_preserved: usize,
    #[serde(default)]
    pub reloaded_at: String,
    #[serde(default)]
    pub scripts_loaded: usize,
}

/// Script engine runtime kind supported by `/v1/scripts` and `POST /v1/hands/script/run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKindDto {
    /// Zero-browser declarative HTTP/TLS protocol pipeline (`protocol_pipeline`).
    #[default]
    #[serde(alias = "pipeline")]
    ProtocolPipeline,
    /// Local Python 3 script (`python`).
    Python,
    /// Local Bun runtime script (`bun`).
    Bun,
    /// Local Node.js runtime script (`node`).
    Node,
    /// Local POSIX shell script (`shell`).
    Shell,
}

impl ScriptKindDto {
    /// Returns the canonical snake_case wire script kind identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProtocolPipeline => "protocol_pipeline",
            Self::Python => "python",
            Self::Bun => "bun",
            Self::Node => "node",
            Self::Shell => "shell",
        }
    }
}

impl fmt::Display for ScriptKindDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compact script catalog entry returned by `GET /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSummary {
    pub name: String,
    pub kind: ScriptKindDto,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub hot_reloaded: bool,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Full script record returned by `GET /v1/scripts/{name}` and `POST /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptRecord {
    pub name: String,
    pub kind: ScriptKindDto,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<serde_json::Value>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

/// Request payload for `POST /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpsertScriptRequest {
    pub name: String,
    pub kind: ScriptKindDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Response payload returned by `DELETE /v1/scripts/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteScriptResponse {
    pub name: String,
    pub deleted: bool,
}

/// Request payload for `POST /v1/hands/script/run`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ScriptRunRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ScriptKindDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hand_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize_browser_on_handoff: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_desktop: Option<bool>,
}

/// Per-step execution telemetry nested inside [`ScriptRunResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptStepResult {
    pub name: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub extracted_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Execution result payload returned by `POST /v1/hands/script/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRunResult {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    pub kind: ScriptKindDto,
    #[serde(default)]
    pub enclave: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub browser_launched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_token: Option<String>,
    #[serde(default)]
    pub handoff_action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default)]
    pub extracted_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub steps: Vec<ScriptStepResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub total_latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Request payload for `POST /v1/hands/{id}/record/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartScriptRecordingRequest {
    #[serde(default)]
    pub include_hosts: Vec<String>,
    #[serde(default = "default_true")]
    pub ignore_static_assets: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<usize>,
}

impl Default for StartScriptRecordingRequest {
    fn default() -> Self {
        Self {
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: None,
        }
    }
}

/// Compact summary of a single HTTP/Fetch/XHR exchange captured during script recording.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapturedHttpExchangeSummary {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
}

/// Live Zero-Browser Recorder capture status returned by
/// `POST /v1/hands/{id}/record/start` and `GET /v1/hands/{id}/record/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRecordingStatus {
    #[serde(default)]
    pub hand_id: String,
    #[serde(default)]
    pub recording: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default)]
    pub captured_count: usize,
    #[serde(default)]
    pub ignored_static_count: usize,
    #[serde(default)]
    pub include_hosts: Vec<String>,
    #[serde(default = "default_true")]
    pub ignore_static_assets: bool,
    #[serde(default)]
    pub max_entries: usize,
    #[serde(default)]
    pub captured_requests: Vec<CapturedHttpExchangeSummary>,
}

impl Default for ScriptRecordingStatus {
    fn default() -> Self {
        Self {
            hand_id: String::new(),
            recording: false,
            started_at: None,
            captured_count: 0,
            ignored_static_count: 0,
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: 0,
            captured_requests: Vec::new(),
        }
    }
}

/// Request payload for `POST /v1/hands/{id}/record/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopScriptRecordingRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub save_script: bool,
    #[serde(default = "default_true")]
    pub save_cookies_to_vault: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_session_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_status: Option<u16>,
}

impl Default for StopScriptRecordingRequest {
    fn default() -> Self {
        Self {
            script_name: None,
            description: None,
            save_script: false,
            save_cookies_to_vault: true,
            vault_session_key: None,
            min_status: None,
            max_status: None,
        }
    }
}

/// Synthesis and Vault cookie capture report returned by `POST /v1/hands/{id}/record/stop`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StopScriptRecordingResponse {
    #[serde(default)]
    pub hand_id: String,
    #[serde(default)]
    pub enclave: String,
    #[serde(default)]
    pub captured_count: usize,
    #[serde(default)]
    pub synthesized_steps: usize,
    #[serde(default)]
    pub extracted_variables: Vec<String>,
    #[serde(default)]
    pub cookies_captured: usize,
    #[serde(default)]
    pub cookies_saved_to_vault: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_session_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_script_name: Option<String>,
    #[serde(default)]
    pub pipeline: serde_json::Value,
    #[serde(default)]
    pub pipeline_toml: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Request payload for `POST /v1/fleet/plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPlanRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclave: Option<String>,
    pub estimated_ram_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<OverflowMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_region: Option<String>,
}

/// A cold MCP call must validate all its arguments before even a read-only
/// roster probe is sent. Only the first real HTTP request starts that probe.
#[derive(Clone, Debug, Default)]
enum HandBinding {
    #[default]
    ByIdOrName,
    Exact,
    Pending {
        ready: Arc<Notify>,
        verdict: watch::Receiver<Option<bool>>,
    },
}

impl HandBinding {
    async fn is_exact(&self) -> Result<bool, CliError> {
        match self {
            Self::ByIdOrName => Ok(false),
            Self::Exact => Ok(true),
            Self::Pending { ready, verdict } => {
                ready.notify_one();
                let mut rx = verdict.clone();
                let decision = rx.wait_for(Option::is_some).await.map_err(|_| {
                    CliError::Runtime("Hand resolution interrupted before dispatch".to_owned())
                })?;
                Ok(*decision == Some(true))
            }
        }
    }
}

/// Async HTTP/1.1 client talking to `sahasrad` over a local Unix Domain Socket.
#[derive(Clone)]
pub struct DaemonClient {
    socket_path: PathBuf,
    client_name: Option<String>,
    caller_source: Option<String>,
    hand_binding: HandBinding,
    bearer_token: Option<String>,
}

impl fmt::Debug for DaemonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonClient")
            .field("socket_path", &self.socket_path)
            .field("client_name", &self.client_name)
            .field("caller_source", &self.caller_source)
            .field("hand_binding", &self.hand_binding)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl DaemonClient {
    /// Creates a new [`DaemonClient`] targeting the given UDS socket path.
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            client_name: None,
            caller_source: None,
            hand_binding: HandBinding::ByIdOrName,
            bearer_token: None,
        }
    }

    /// A scheduled, already resolved ID may not fall back to a name when another
    /// client closes it. An unpinned standalone request still accepts a name.
    pub(crate) fn with_exact_hand(mut self) -> Self {
        self.hand_binding = HandBinding::Exact;
        self
    }

    pub(crate) fn with_pending_hand(
        mut self,
        ready: Arc<Notify>,
        verdict: watch::Receiver<Option<bool>>,
    ) -> Self {
        self.hand_binding = HandBinding::Pending { ready, verdict };
        self
    }

    /// Returns a cloned client tagged with an optional `X-Sahasra-Client` attribution label.
    pub fn with_client_name(mut self, client_name: impl Into<String>) -> Self {
        let name = client_name.into();
        if !name.trim().is_empty() {
            self.client_name = Some(name);
        }
        self
    }

    /// Returns a cloned client tagged with an optional `X-Sahasra-Caller` source label.
    pub fn with_caller_source(mut self, caller_source: impl Into<String>) -> Self {
        let source = caller_source.into();
        if !source.trim().is_empty() {
            self.caller_source = Some(source);
        }
        self
    }

    /// Returns a cloned client configured with an optional RBAC Bearer API token.
    ///
    /// Blank or whitespace-only values are normalized to `None`. Any accidental leading
    /// `Bearer ` prefix (case-insensitive) is stripped so the outgoing header is always
    /// `Authorization: Bearer <secret>`.
    pub fn with_bearer_token(mut self, token: Option<String>) -> Self {
        self.bearer_token = normalize_optional_bearer_token(token);
        self
    }

    /// Returns the configured Unix Domain Socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// `GET /v1/health`
    pub async fn health(&self) -> Result<HealthResponse, CliError> {
        self.get("/v1/health").await
    }

    /// `POST /v1/shutdown`
    pub async fn shutdown(&self, force: bool) -> Result<serde_json::Value, CliError> {
        self.post("/v1/shutdown", &ShutdownRequest { force }).await
    }

    /// `GET /v1/enclaves`
    pub async fn list_enclaves(&self) -> Result<Vec<EnclaveInfo>, CliError> {
        let items: Vec<EnclaveWireItem> = self.get("/v1/enclaves").await?;
        Ok(items.into_iter().map(EnclaveInfo::from).collect())
    }

    /// `GET /v1/hands` with optional `state` and `enclave` query filters.
    pub async fn list_hands(
        &self,
        state: Option<&str>,
        enclave: Option<&str>,
    ) -> Result<Vec<HandSummary>, CliError> {
        let mut path = String::from("/v1/hands");
        let mut sep = '?';
        if let Some(state_val) = state.filter(|s| !s.trim().is_empty()) {
            let _ = write!(path, "{sep}state={}", encode_uri_component(state_val));
            sep = '&';
        }
        if let Some(enclave_val) = enclave.filter(|s| !s.trim().is_empty()) {
            let _ = write!(path, "{sep}enclave={}", encode_uri_component(enclave_val));
        }
        self.get(&path).await
    }

    /// Resolve current IDs with the usual visibility filter and no process
    /// accounting. A full RSS scan can outlast the actions awaiting the roster.
    pub(crate) async fn scheduling_roster(&self) -> Result<Vec<HandSummary>, CliError> {
        self.get("/v1/hands?refresh_usage=false").await
    }

    /// `POST /v1/hands`
    pub async fn create_hand(&self, req: &CreateHandRequest) -> Result<HandSummary, CliError> {
        self.post("/v1/hands", req).await
    }

    /// `GET /v1/hands/{id}`
    pub async fn get_hand(&self, hand: &str) -> Result<HandSummary, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}", encode_uri_component(valid_hand));
        self.get(&path).await
    }

    /// `GET /v1/hands/{id}/tabs`
    pub async fn list_tabs(&self, hand: &str) -> Result<sahasra_core::tabs::HandTabs, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/tabs", encode_uri_component(valid_hand));
        self.get(&path).await
    }

    /// `POST /v1/hands/{id}/tabs`
    pub async fn change_tab(
        &self,
        hand: &str,
        request: &sahasra_core::tabs::TabRequest,
    ) -> Result<sahasra_core::tabs::HandTabs, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/tabs", encode_uri_component(valid_hand));
        self.post(&path, request).await
    }

    /// `DELETE /v1/hands/{id}`
    pub async fn delete_hand(&self, hand: &str) -> Result<HandSummary, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}", encode_uri_component(valid_hand));
        self.request::<(), HandSummary>(Method::DELETE, &path, None)
            .await
    }

    /// `POST /v1/hands/{id}/navigate`
    pub async fn navigate_hand(
        &self,
        hand: &str,
        req: &NavigateRequest,
    ) -> Result<NavigateResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/navigate", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/snapshot`
    pub async fn snapshot_hand(
        &self,
        hand: &str,
        req: &SnapshotRequest,
    ) -> Result<SnapshotResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/snapshot", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/act`
    pub async fn act_hand(&self, hand: &str, req: &ActRequest) -> Result<ActResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/act", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// An old daemon must reject this route rather than silently ignoring guards.
    pub async fn execute_hand(
        &self,
        hand: &str,
        req: &sahasra_core::ExecuteRequest,
    ) -> Result<sahasra_core::ExecuteResponse, CliError> {
        let hand = validate_hand_path_segment(hand)?;
        req.validate()?;
        self.post(
            &format!("/v1/hands/{}/execute", encode_uri_component(hand)),
            req,
        )
        .await
    }

    /// Inspect a prior execution without issuing another browser command.
    pub async fn operation_progress(
        &self,
        hand: &str,
        operation: &str,
    ) -> Result<sahasra_core::ExecutionProgress, CliError> {
        let hand = validate_hand_path_segment(hand)?;
        sahasra_core::validate_operation_id(operation)?;
        self.get(&format!(
            "/v1/hands/{}/operations/{operation}",
            encode_uri_component(hand)
        ))
        .await
    }

    /// `GET /v1/hands/{id}/dialog`
    pub async fn browser_dialog(&self, hand: &str) -> Result<BrowserDialogStatus, CliError> {
        let hand = validate_hand_path_segment(hand)?;
        self.get(&format!("/v1/hands/{}/dialog", encode_uri_component(hand)))
            .await
    }

    /// `POST /v1/hands/{id}/dialog`
    pub async fn resolve_browser_dialog(
        &self,
        hand: &str,
        req: &ResolveBrowserDialog,
    ) -> Result<BrowserDialogResolution, CliError> {
        let hand = validate_hand_path_segment(hand)?;
        self.post(
            &format!("/v1/hands/{}/dialog", encode_uri_component(hand)),
            req,
        )
        .await
    }

    /// `POST /v1/hands/{id}/batch`
    pub async fn batch_hand(&self, hand: &str, req: &ActRequest) -> Result<ActResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/batch", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/takeover`
    pub async fn takeover_hand(
        &self,
        hand: &str,
        req: &TakeoverRequest,
    ) -> Result<TakeoverHandResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/takeover", encode_uri_component(valid_hand));
        let wire: TakeoverWireResponse = self.post(&path, req).await?;
        Ok(TakeoverHandResponse::from(wire))
    }

    /// `POST /v1/hands/{id}/resume`
    pub async fn resume_hand(
        &self,
        hand: &str,
        req: &ResumeRequest,
    ) -> Result<ResumeHandResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/resume", encode_uri_component(valid_hand));
        let wire: ResumeWireResponse = self.post(&path, req).await?;
        Ok(ResumeHandResponse::from(wire))
    }

    /// `POST /v1/hands/{id}/hibernate`
    pub async fn hibernate_hand(&self, hand: &str) -> Result<HibernateHandResponse, CliError> {
        self.hibernate_hand_with_reason(hand, None).await
    }

    /// `POST /v1/hands/{id}/hibernate` with an optional hibernation reason.
    pub async fn hibernate_hand_with_reason(
        &self,
        hand: &str,
        reason: Option<&str>,
    ) -> Result<HibernateHandResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/hibernate", encode_uri_component(valid_hand));
        let req = HibernateHandRequest {
            reason: reason.map(ToOwned::to_owned),
        };
        let wire: HibernateWireResponse = self.post(&path, &req).await?;
        Ok(HibernateHandResponse::from(wire))
    }

    /// `POST /v1/hands/{id}/migrate`
    pub async fn migrate_hand(
        &self,
        hand: &str,
        req: &MigrateHandRequest,
    ) -> Result<MigrateHandResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand)?;
        let path = format!("/v1/hands/{}/migrate", encode_uri_component(valid_hand));
        let wire: MigrateWireResponse = self.post(&path, req).await?;
        Ok(MigrateHandResponse::from(wire))
    }

    /// `POST /v1/dags/runs`
    pub async fn create_dag_run(&self, req: &DagRunRequest) -> Result<DagRunSummary, CliError> {
        self.post("/v1/dags/runs", req).await
    }

    /// `GET /v1/dags/runs`
    pub async fn list_dag_runs(&self) -> Result<Vec<DagRunSummary>, CliError> {
        self.get("/v1/dags/runs").await
    }

    /// `GET /v1/dags/runs/{id}`
    pub async fn get_dag_run(&self, run_id: &str) -> Result<DagRunSummary, CliError> {
        let path = format!("/v1/dags/runs/{}", encode_uri_component(run_id));
        self.get(&path).await
    }

    /// `POST /v1/dags/runs/{id}/approve`
    pub async fn approve_dag_node(
        &self,
        run_id: &str,
        req: &DagApproveRequest,
    ) -> Result<DagRunSummary, CliError> {
        let path = format!("/v1/dags/runs/{}/approve", encode_uri_component(run_id));
        self.post(&path, req).await
    }

    /// `POST /v1/dags/runs/{id}/resume`
    pub async fn resume_dag_run(
        &self,
        run_id: &str,
        concurrency: Option<usize>,
    ) -> Result<DagRunSummary, CliError> {
        let path = format!("/v1/dags/runs/{}/resume", encode_uri_component(run_id));
        let req = DagResumeRequest { concurrency };
        self.post(&path, &req).await
    }

    /// `POST /v1/multicursor/groups`
    pub async fn create_sync_group(
        &self,
        req: &CreateSyncGroupRequest,
    ) -> Result<SyncGroupSummary, CliError> {
        self.post("/v1/multicursor/groups", req).await
    }

    /// `GET /v1/multicursor/groups`
    pub async fn list_sync_groups(&self) -> Result<Vec<SyncGroupSummary>, CliError> {
        self.get("/v1/multicursor/groups").await
    }

    /// `POST /v1/multicursor/groups/{id}/broadcast`
    pub async fn broadcast_sync_action(
        &self,
        group_id: &str,
        req: &SyncBroadcastRequest,
    ) -> Result<SyncBroadcastResponse, CliError> {
        let path = format!(
            "/v1/multicursor/groups/{}/broadcast",
            encode_uri_component(group_id)
        );
        self.post(&path, req).await
    }

    /// `GET /v1/enclaves/{name}/proxy/status`
    pub async fn enclave_proxy_status(
        &self,
        enclave: &str,
    ) -> Result<EnclaveProxyStatus, CliError> {
        let path = format!(
            "/v1/enclaves/{}/proxy/status",
            encode_uri_component(enclave)
        );
        self.get(&path).await
    }

    /// `POST /v1/swarms`
    pub async fn run_swarm(&self, req: &SwarmRunRequest) -> Result<SwarmRunStatus, CliError> {
        self.post("/v1/swarms", req).await
    }

    /// `GET /v1/swarms/{id}`
    pub async fn get_swarm(&self, swarm_id: &str) -> Result<SwarmRunStatus, CliError> {
        let path = format!("/v1/swarms/{}", encode_uri_component(swarm_id));
        self.get(&path).await
    }

    /// `GET /v1/swarms/{id}` also capturing optional participating `enclaves` scope metadata.
    pub async fn get_swarm_with_scope(
        &self,
        swarm_id: &str,
    ) -> Result<SwarmStatusWithScope, CliError> {
        let path = format!("/v1/swarms/{}", encode_uri_component(swarm_id));
        let raw: serde_json::Value = self.get(&path).await?;
        let enclaves = match raw.get("enclaves") {
            Some(serde_json::Value::Array(items))
                if items.iter().all(serde_json::Value::is_string) =>
            {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                    .collect()
            }
            _ => Vec::new(),
        };
        let status: SwarmRunStatus = serde_json::from_value(raw).map_err(|err| {
            CliError::Runtime(format!("failed decoding swarm status response: {err}"))
        })?;
        Ok(SwarmStatusWithScope { status, enclaves })
    }

    /// `GET /v1/engines`
    pub async fn get_engine_matrix(&self) -> Result<EngineMatrixReport, CliError> {
        self.get("/v1/engines").await
    }

    /// `GET /v1/enclaves/{name}/isolation`
    pub async fn get_enclave_isolation(
        &self,
        name: &str,
    ) -> Result<EnclaveIsolationReport, CliError> {
        let path = format!("/v1/enclaves/{}/isolation", encode_uri_component(name));
        self.get(&path).await
    }

    /// `GET /v1/audit/export` with `format` and optional `enclave` and `limit` query filters.
    pub async fn export_audit(
        &self,
        format: &str,
        enclave: Option<&str>,
        limit: Option<usize>,
    ) -> Result<AuditExportResponse, CliError> {
        let path = audit_export_path(format, enclave, limit);
        self.get(&path).await
    }

    /// `POST /v1/hands/api/invoke`
    pub async fn invoke_api_hand(
        &self,
        req: &InvokeApiHandRequest,
    ) -> Result<ApiResponseResult, CliError> {
        self.post("/v1/hands/api/invoke", req).await
    }

    /// `POST /v1/hands/mcp/call`
    pub async fn call_mcp_hand(
        &self,
        req: &CallMcpHandRequest,
    ) -> Result<McpToolCallResult, CliError> {
        self.post("/v1/hands/mcp/call", req).await
    }

    /// `POST /v1/hands/desktop/action`
    pub async fn run_desktop_action(
        &self,
        req: &DesktopActionRequest,
    ) -> Result<DesktopActionResult, CliError> {
        self.post("/v1/hands/desktop/action", req).await
    }

    /// `GET /v1/license`
    pub async fn get_license_status(&self) -> Result<LicenseStatusResponse, CliError> {
        self.get("/v1/license").await
    }

    /// `POST /v1/license/activate`
    pub async fn activate_license(&self, key: &str) -> Result<LicenseStatusResponse, CliError> {
        let req = LicenseKeyRequest {
            license_key: key.to_owned(),
        };
        self.post("/v1/license/activate", &req).await
    }

    /// `POST /v1/license/verify`
    pub async fn verify_license(&self, key: &str) -> Result<LicenseVerifyResponse, CliError> {
        let req = LicenseKeyRequest {
            license_key: key.to_owned(),
        };
        self.post("/v1/license/verify", &req).await
    }

    /// `GET /v1/rbac/status`
    pub async fn get_rbac_status(&self) -> Result<RbacStatusResponse, CliError> {
        self.get("/v1/rbac/status").await
    }

    /// `POST /v1/rbac/tokens`
    pub async fn mint_rbac_token(
        &self,
        req: &MintTokenRequest,
    ) -> Result<MintTokenResponse, CliError> {
        self.post("/v1/rbac/tokens", req).await
    }

    /// `DELETE /v1/rbac/tokens/{id}`
    pub async fn revoke_rbac_token(&self, token_id: &str) -> Result<RevokeTokenResponse, CliError> {
        let valid_id = validate_token_path_segment(token_id)?;
        let path = format!("/v1/rbac/tokens/{}", encode_uri_component(valid_id));
        self.request::<(), RevokeTokenResponse>(Method::DELETE, &path, None)
            .await
    }

    /// `GET /v1/fleet/nodes`
    pub async fn get_fleet_nodes(&self) -> Result<FleetSnapshot, CliError> {
        self.get("/v1/fleet/nodes").await
    }

    /// `POST /v1/fleet/nodes`
    pub async fn register_fleet_node(
        &self,
        req: &RegisterFleetNodeRequest,
    ) -> Result<CloudNodeSpec, CliError> {
        self.post("/v1/fleet/nodes", req).await
    }

    /// `DELETE /v1/fleet/nodes/{id}`
    pub async fn remove_fleet_node(&self, id: &str) -> Result<RemoveFleetNodeResponse, CliError> {
        let path = format!("/v1/fleet/nodes/{}", encode_uri_component(id));
        self.request::<(), RemoveFleetNodeResponse>(Method::DELETE, &path, None)
            .await
    }

    /// `POST /v1/fleet/plan`
    pub async fn plan_fleet_placement(
        &self,
        req: &FleetPlanRequest,
    ) -> Result<FleetPlacementDecision, CliError> {
        self.post("/v1/fleet/plan", req).await
    }

    /// `POST /v1/schedules`
    pub async fn create_schedule(
        &self,
        req: &CreateScheduleRequestDto,
    ) -> Result<ScheduleTaskSummaryDto, CliError> {
        self.post("/v1/schedules", req).await
    }

    /// `GET /v1/schedules`
    pub async fn list_schedules(&self) -> Result<Vec<ScheduleTaskSummaryDto>, CliError> {
        self.get("/v1/schedules").await
    }

    /// `GET /v1/schedules/{id}`
    pub async fn get_schedule(&self, id: &str) -> Result<ScheduleTaskSummaryDto, CliError> {
        let path = format!("/v1/schedules/{}", encode_uri_component(id));
        self.get(&path).await
    }

    /// `POST /v1/schedules/{id}/trigger`
    pub async fn trigger_schedule(&self, id: &str) -> Result<ScheduleTaskSummaryDto, CliError> {
        let path = format!("/v1/schedules/{}/trigger", encode_uri_component(id));
        self.request::<(), ScheduleTaskSummaryDto>(Method::POST, &path, None)
            .await
    }

    /// `POST /v1/schedules/{id}/complete`
    pub async fn complete_schedule(
        &self,
        id: &str,
        req: &CompleteScheduleRequestDto,
    ) -> Result<ScheduleTaskSummaryDto, CliError> {
        let path = format!("/v1/schedules/{}/complete", encode_uri_component(id));
        self.post(&path, req).await
    }

    /// `DELETE /v1/schedules/{id}`
    pub async fn cancel_schedule(&self, id: &str) -> Result<CancelScheduleResponseDto, CliError> {
        let path = format!("/v1/schedules/{}", encode_uri_component(id));
        self.request::<(), CancelScheduleResponseDto>(Method::DELETE, &path, None)
            .await
    }

    /// `GET /v1/system/update/status`
    pub async fn ota_status(&self) -> Result<OtaStatusResponse, CliError> {
        self.get("/v1/system/update/status").await
    }

    /// `POST /v1/system/update/check`
    pub async fn ota_check(&self, req: &OtaCheckRequest) -> Result<OtaCheckResponse, CliError> {
        self.post("/v1/system/update/check", req).await
    }

    /// `POST /v1/system/update/stage`
    pub async fn ota_stage(&self, req: &OtaStageRequest) -> Result<OtaStageResponse, CliError> {
        self.post("/v1/system/update/stage", req).await
    }

    /// `POST /v1/system/update/apply`
    pub async fn ota_apply(&self, req: &OtaApplyRequest) -> Result<OtaApplyResponse, CliError> {
        self.post("/v1/system/update/apply", req).await
    }

    /// `POST /v1/system/update/rollback`
    pub async fn ota_rollback(&self) -> Result<OtaRollbackResponse, CliError> {
        #[derive(Serialize)]
        struct EmptyRollbackBody {}

        self.post("/v1/system/update/rollback", &EmptyRollbackBody {})
            .await
    }

    /// `POST /v1/system/reload`
    pub async fn system_reload(
        &self,
        req: &ConfigReloadRequest,
    ) -> Result<ConfigReloadResponse, CliError> {
        self.post("/v1/system/reload", req).await
    }

    /// `GET /v1/system/update/policy`
    pub async fn ota_get_policy(&self) -> Result<OtaAutoPolicy, CliError> {
        self.get("/v1/system/update/policy").await
    }

    /// `POST /v1/system/update/policy`
    pub async fn ota_set_policy(&self, policy: &OtaAutoPolicy) -> Result<OtaAutoPolicy, CliError> {
        self.post("/v1/system/update/policy", policy).await
    }

    /// `GET /v1/scripts`
    pub async fn list_scripts(&self) -> Result<Vec<ScriptSummary>, CliError> {
        self.get("/v1/scripts").await
    }

    /// `GET /v1/scripts/{name}`
    pub async fn get_script(&self, name: &str) -> Result<ScriptRecord, CliError> {
        let path = format!("/v1/scripts/{}", encode_uri_component(name));
        self.get(&path).await
    }

    /// `POST /v1/scripts`
    pub async fn save_script(&self, req: &UpsertScriptRequest) -> Result<ScriptRecord, CliError> {
        self.post("/v1/scripts", req).await
    }

    /// `DELETE /v1/scripts/{name}`
    pub async fn delete_script(&self, name: &str) -> Result<DeleteScriptResponse, CliError> {
        let path = format!("/v1/scripts/{}", encode_uri_component(name));
        self.request::<(), DeleteScriptResponse>(Method::DELETE, &path, None)
            .await
    }

    /// `POST /v1/hands/script/run`
    pub async fn run_script(&self, req: &ScriptRunRequest) -> Result<ScriptRunResult, CliError> {
        self.post("/v1/hands/script/run", req).await
    }

    /// `POST /v1/hands/{id}/record/start`
    pub async fn start_script_recording(
        &self,
        hand_id: &str,
        req: &StartScriptRecordingRequest,
    ) -> Result<ScriptRecordingStatus, CliError> {
        let valid_hand = validate_hand_path_segment(hand_id)?;
        let path = format!(
            "/v1/hands/{}/record/start",
            encode_uri_component(valid_hand)
        );
        self.post(&path, req).await
    }

    /// `GET /v1/hands/{id}/record/status`
    pub async fn get_script_recording_status(
        &self,
        hand_id: &str,
    ) -> Result<ScriptRecordingStatus, CliError> {
        let valid_hand = validate_hand_path_segment(hand_id)?;
        let path = format!(
            "/v1/hands/{}/record/status",
            encode_uri_component(valid_hand)
        );
        self.get(&path).await
    }

    /// `POST /v1/hands/{id}/record/stop`
    pub async fn stop_script_recording(
        &self,
        hand_id: &str,
        req: &StopScriptRecordingRequest,
    ) -> Result<StopScriptRecordingResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand_id)?;
        let path = format!("/v1/hands/{}/record/stop", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// `GET /v1/hands/{id}/console`
    pub async fn console_logs(
        &self,
        hand_id: &str,
        query: &ConsoleQuery,
    ) -> Result<ConsoleLogResponse, CliError> {
        let path = console_logs_path(hand_id, query)?;
        self.get(&path).await
    }

    /// `GET /v1/hands/{id}/network`
    pub async fn network_logs(
        &self,
        hand_id: &str,
        query: &NetworkQuery,
    ) -> Result<NetworkLogResponse, CliError> {
        let path = network_logs_path(hand_id, query)?;
        self.get(&path).await
    }

    /// `GET /v1/hands/{id}/network/detail`
    pub async fn network_detail(
        &self,
        hand_id: &str,
        query: &NetworkDetailQuery,
    ) -> Result<NetworkDetailResponse, CliError> {
        let hand_id = encode_uri_component(validate_hand_path_segment(hand_id)?);
        query
            .validate()
            .map_err(|err| CliError::usage("INVALID_CONFIG", err.to_string(), None))?;
        let request_id = encode_uri_component(&query.request_id);
        let path = format!(
            "/v1/hands/{hand_id}/network/detail?request_id={request_id}&include_body={}",
            query.include_body
        );
        self.get(&path).await
    }

    /// `POST /v1/hands/{id}/screenshot`
    pub async fn capture_screenshot(
        &self,
        hand_id: &str,
        req: &ScreenshotRequest,
    ) -> Result<ScreenshotResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand_id)?;
        let path = format!("/v1/hands/{}/screenshot", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    /// Read the metadata for the Hand's retained downloads.
    pub async fn browser_downloads(&self, hand: &str) -> Result<BrowserDownloadList, CliError> {
        self.get(&downloads_path(hand)?).await
    }

    /// Read one download's status.
    pub async fn browser_download_status(
        &self,
        hand: &str,
        id: &str,
    ) -> Result<BrowserDownload, CliError> {
        self.get(&download_path(hand, id)?).await
    }

    /// Retrieve the exact bytes of a completed download in a base64 envelope.
    pub async fn browser_download_content(
        &self,
        hand: &str,
        id: &str,
    ) -> Result<BrowserDownloadContent, CliError> {
        self.get(&format!("{}/content", download_path(hand, id)?))
            .await
    }

    /// Enable or cancel a controlled download.
    pub async fn control_browser_download(
        &self,
        hand: &str,
        command: &BrowserDownloadCommand,
    ) -> Result<BrowserDownload, CliError> {
        self.post(&downloads_path(hand)?, command).await
    }

    /// `POST /v1/hands/{id}/pdf`
    pub async fn capture_pdf(
        &self,
        hand_id: &str,
        req: &PdfExportRequest,
    ) -> Result<PdfExportResponse, CliError> {
        let valid_hand = validate_hand_path_segment(hand_id)?;
        let path = format!("/v1/hands/{}/pdf", encode_uri_component(valid_hand));
        self.post(&path, req).await
    }

    async fn get<Resp: DeserializeOwned>(&self, path: &str) -> Result<Resp, CliError> {
        self.request::<(), Resp>(Method::GET, path, None).await
    }

    async fn post<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
    ) -> Result<Resp, CliError> {
        self.request(Method::POST, path, Some(body)).await
    }

    async fn request<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
    ) -> Result<Resp, CliError> {
        let payload_bytes = match body {
            Some(payload) => serde_json::to_vec(payload).map_err(|err| {
                CliError::Runtime(format!("failed to serialize request body: {err}"))
            })?,
            None => Vec::new(),
        };

        let mut builder = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(HOST, "localhost")
            .header(ACCEPT, "application/json");

        if body.is_some() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        if self.hand_binding.is_exact().await? {
            builder = builder.header("x-sahasra-exact-hand", "1");
        }
        if let Some(client_name) = &self.client_name
            && let Ok(val) = HeaderValue::from_str(client_name)
        {
            builder = builder.header(HEADER_SAHASRA_CLIENT, val);
        }
        if let Some(caller_source) = &self.caller_source
            && let Ok(val) = HeaderValue::from_str(caller_source)
        {
            builder = builder.header(HEADER_SAHASRA_CALLER, val);
        }
        if let Some(token) = &self.bearer_token {
            let auth_val = build_authorization_header(token)?;
            builder = builder.header(AUTHORIZATION, auth_val);
        }

        let request = builder
            .body(Full::new(Bytes::from(payload_bytes)))
            .map_err(|err| CliError::Runtime(format!("failed to construct HTTP request: {err}")))?;

        if let Some(tcp_addr) = resolve_tcp_endpoint(&self.socket_path) {
            let stream =
                TcpStream::connect(&tcp_addr)
                    .await
                    .map_err(|err| CliError::DaemonUnreachable {
                        socket: self.socket_path.clone(),
                        message: format!("failed to connect TCP `{tcp_addr}`: {err}"),
                    })?;
            return send_request_over_io(
                TokioIo::new(stream),
                &method,
                path,
                request,
                &self.socket_path,
            )
            .await;
        }

        #[cfg(unix)]
        {
            let stream = UnixStream::connect(&self.socket_path)
                .await
                .map_err(|err| CliError::DaemonUnreachable {
                    socket: self.socket_path.clone(),
                    message: err.to_string(),
                })?;
            send_request_over_io(
                TokioIo::new(stream),
                &method,
                path,
                request,
                &self.socket_path,
            )
            .await
        }

        #[cfg(not(unix))]
        {
            let _ = (&method, path, request);
            Err(CliError::DaemonUnreachable {
                socket: self.socket_path.clone(),
                message: "Unix domain sockets are not available on this platform; start `sahasrad --listen-tcp 127.0.0.1:<port>` and pass `--socket http://127.0.0.1:<port>` (or set `SAHASRA_SOCKET`)".to_owned(),
            })
        }
    }
}

/// Parses an explicit loopback TCP endpoint (`http://127.0.0.1:8787`, `tcp://127.0.0.1:8787`,
/// `127.0.0.1:8787`, `[::1]:8787`, or `localhost:8787`) from the configured socket target.
///
/// On non-Unix platforms (e.g. Windows), falls back to the `SAHASRA_LISTEN_TCP` environment
/// variable when the socket path itself is not already a TCP endpoint.
pub(crate) fn resolve_tcp_endpoint(socket_path: &Path) -> Option<String> {
    if let Some(parsed) = socket_path.to_str().and_then(parse_tcp_endpoint_str) {
        return Some(parsed);
    }
    #[cfg(not(unix))]
    if let Ok(env_tcp) = std::env::var("SAHASRA_LISTEN_TCP")
        && let Some(parsed) = parse_tcp_endpoint_str(&env_tcp)
    {
        return Some(parsed);
    }
    None
}

fn parse_tcp_endpoint_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("tcp://"))
        .map(|rest| rest.trim_end_matches('/'));
    let candidate = without_scheme.unwrap_or(trimmed);
    if let Ok(addr) = candidate.parse::<SocketAddr>() {
        return Some(addr.to_string());
    }
    if let Some(port_str) = candidate.strip_prefix("localhost:")
        && port_str.parse::<u16>().is_ok()
    {
        return Some(format!("127.0.0.1:{port_str}"));
    }
    None
}

async fn send_request_over_io<IO, Resp>(
    io: TokioIo<IO>,
    method: &Method,
    path: &str,
    request: Request<Full<Bytes>>,
    socket_path: &Path,
) -> Result<Resp, CliError>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    Resp: DeserializeOwned,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|err| CliError::DaemonUnreachable {
            socket: socket_path.to_path_buf(),
            message: format!("HTTP/1.1 handshake failed: {err}"),
        })?;

    let conn_task = tokio::spawn(async move {
        if let Err(err) = conn.await {
            tracing::debug!("daemon HTTP/1.1 connection driver ended: {err}");
        }
    });

    let response = sender.send_request(request).await.map_err(|err| {
        CliError::Runtime(format!("HTTP request `{method} {path}` failed: {err}"))
    })?;
    let status = response.status();
    let body_bytes = response
        .into_body()
        .collect()
        .await
        .map_err(|err| CliError::Runtime(format!("failed to read HTTP response body: {err}")))?
        .to_bytes();

    drop(sender);
    let _ = conn_task.await;

    decode_envelope_response(status, &body_bytes)
}

fn decode_envelope_response<Resp: DeserializeOwned>(
    status: StatusCode,
    bytes: &[u8],
) -> Result<Resp, CliError> {
    if let Ok(envelope) = serde_json::from_slice::<ApiEnvelope<Resp>>(bytes) {
        if envelope.ok {
            if let Some(data) = envelope.data {
                return Ok(data);
            }
            return Err(CliError::Runtime(format!(
                "daemon returned HTTP {status} with `ok: true` but missing `data`"
            )));
        }
        if let Some(api_err) = envelope.error {
            return Err(CliError::Server(api_err));
        }
        return Err(CliError::Runtime(format!(
            "daemon returned HTTP {status} with `ok: false` and no structured error body"
        )));
    }

    // Fallback: parse error envelope with generic `Value` data in case an error response carried
    // an unexpected `data` field shape.
    if let Ok(err_env) = serde_json::from_slice::<ApiEnvelope<serde_json::Value>>(bytes)
        && let Some(api_err) = err_env.error
    {
        return Err(CliError::Server(api_err));
    }

    let snippet = String::from_utf8_lossy(bytes);
    let trimmed = snippet.trim();

    if status == StatusCode::NOT_IMPLEMENTED {
        let message = if trimmed.is_empty() {
            format!("daemon endpoint is not implemented (HTTP {status})")
        } else {
            format!("daemon endpoint is not implemented (HTTP {status}): {trimmed}")
        };
        return Err(CliError::usage(
            "NOT_IMPLEMENTED",
            message,
            Some("Upgrade sahasrad to a Phase 4-6 build that supports this endpoint.".to_owned()),
        ));
    }

    if status == StatusCode::NOT_FOUND {
        let message = if trimmed.is_empty() {
            format!("resource or endpoint not found (HTTP {status})")
        } else {
            format!("resource or endpoint not found (HTTP {status}): {trimmed}")
        };
        return Err(CliError::Server(ApiErrorBody {
            execution: None,
            code: ErrorCode::HandNotFound,
            message,
            hint: None,
            retryable: false,
        }));
    }

    Err(CliError::Runtime(format!(
        "unexpected daemon response (HTTP {status}): {}",
        if trimmed.is_empty() {
            "<empty body>"
        } else {
            trimmed
        }
    )))
}

fn audit_export_path(format: &str, enclave: Option<&str>, limit: Option<usize>) -> String {
    let mut path = format!("/v1/audit/export?format={}", encode_uri_component(format));
    if let Some(enclave_val) = enclave.filter(|s| !s.trim().is_empty()) {
        let _ = write!(path, "&enclave={}", encode_uri_component(enclave_val));
    }
    if let Some(limit_val) = limit {
        let _ = write!(path, "&limit={limit_val}");
    }
    path
}

fn console_logs_path(hand_id: &str, query: &ConsoleQuery) -> Result<String, CliError> {
    let valid_hand = validate_hand_path_segment(hand_id)?;
    let mut path = format!("/v1/hands/{}/console", encode_uri_component(valid_hand));
    let mut sep = '?';
    if let Some(level) = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = write!(path, "{sep}level={}", encode_uri_component(level));
        sep = '&';
    }
    if let Some(limit) = query.limit {
        let _ = write!(path, "{sep}limit={limit}");
        sep = '&';
    }
    if query.clear {
        let _ = write!(path, "{sep}clear=true");
    }
    Ok(path)
}

fn network_logs_path(hand_id: &str, query: &NetworkQuery) -> Result<String, CliError> {
    let valid_hand = validate_hand_path_segment(hand_id)?;
    let mut path = format!("/v1/hands/{}/network", encode_uri_component(valid_hand));
    let mut sep = '?';
    if let Some(status_min) = query.status_min {
        let _ = write!(path, "{sep}status_min={status_min}");
        sep = '&';
    }
    if let Some(url_contains) = query
        .url_contains
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = write!(
            path,
            "{sep}url_contains={}",
            encode_uri_component(url_contains)
        );
        sep = '&';
    }
    if query.failed_only {
        let _ = write!(path, "{sep}failed_only=true");
        sep = '&';
    }
    if let Some(limit) = query.limit {
        let _ = write!(path, "{sep}limit={limit}");
        sep = '&';
    }
    if query.clear {
        let _ = write!(path, "{sep}clear=true");
    }
    Ok(path)
}

fn normalize_optional_bearer_token(token: Option<String>) -> Option<String> {
    let raw = token?;
    if raw.trim().is_empty() {
        return None;
    }
    // Preserve CR/LF/control characters on non-blank tokens so header validation rejects them cleanly.
    let start_trimmed = raw.trim_start_matches([' ', '\t']);
    let bytes = start_trimmed.as_bytes();
    let without_prefix = if bytes.len() > 6
        && bytes[..6].eq_ignore_ascii_case(b"bearer")
        && matches!(bytes[6], b' ' | b'\t')
    {
        &start_trimmed[6..]
    } else {
        start_trimmed
    };
    let normalized = without_prefix.trim_matches([' ', '\t']);
    if normalized.trim().is_empty() {
        None
    } else {
        Some(normalized.to_owned())
    }
}

fn build_authorization_header(token: &str) -> Result<HeaderValue, CliError> {
    if token.chars().any(char::is_control) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "invalid Bearer token: must not contain control characters or newlines",
            Some(
                "Check `--token` or `SAHASRA_TOKEN` and remove any newline or control characters."
                    .to_owned(),
            ),
        ));
    }
    let header_str = format!("Bearer {token}");
    let mut value = HeaderValue::from_str(&header_str).map_err(|err| {
        CliError::usage(
            "INVALID_CONFIG",
            format!("invalid Bearer token for HTTP Authorization header: {err}"),
            Some("Provide an ASCII Bearer token via `--token` or `SAHASRA_TOKEN`.".to_owned()),
        )
    })?;
    value.set_sensitive(true);
    Ok(value)
}

fn validate_path_segment<'a>(
    raw: &'a str,
    kind_label: &str,
    empty_hint: Option<&str>,
    invalid_hint: &str,
) -> Result<&'a str, CliError> {
    if raw.chars().any(char::is_control) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!(
                "invalid {kind_label} `{raw}`: must not contain path separators, traversal segments, or control characters"
            ),
            Some(invalid_hint.to_owned()),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!("{kind_label} must not be empty"),
            empty_hint.map(ToOwned::to_owned),
        ));
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!(
                "invalid {kind_label} `{raw}`: must not contain path separators, traversal segments, or control characters"
            ),
            Some(invalid_hint.to_owned()),
        ));
    }
    Ok(trimmed)
}

/// Validates a Hand identifier used inside `/v1/hands/{id}/...` URL path segments.
///
/// Rejects empty identifiers, path separators (`/` and `\`), traversal segments (`.` and `..`),
/// and control characters before percent-encoding into the daemon request path.
pub(crate) fn validate_hand_path_segment(hand_id: &str) -> Result<&str, CliError> {
    validate_path_segment(
        hand_id,
        "hand identifier",
        None,
        "Provide a valid Hand ID (e.g. `h1`) or unique Hand name.",
    )
}

fn downloads_path(hand: &str) -> Result<String, CliError> {
    Ok(format!(
        "/v1/hands/{}/downloads",
        encode_uri_component(validate_hand_path_segment(hand)?)
    ))
}

fn download_path(hand: &str, id: &str) -> Result<String, CliError> {
    let id = validate_path_segment(
        id,
        "download identifier",
        None,
        "Use the ID returned when enabling the download.",
    )?;
    Ok(format!(
        "{}/{}",
        downloads_path(hand)?,
        encode_uri_component(id)
    ))
}

/// Validates an RBAC token identifier used inside `/v1/rbac/tokens/{id}` URL path segments.
///
/// Rejects empty identifiers, path separators (`/` and `\`), traversal segments (`.` and `..`),
/// and control characters before percent-encoding into the daemon request path.
pub(crate) fn validate_token_path_segment(token_id: &str) -> Result<&str, CliError> {
    validate_path_segment(
        token_id,
        "RBAC token identifier",
        Some("Provide a valid token ID returned by `sahasra rbac mint` (e.g. `tok-1`)."),
        "Provide a valid token ID returned by `sahasra rbac mint` (e.g. `tok-1`).",
    )
}

/// Percent-encodes a URI path segment or query parameter value (RFC 3986 unreserved set).
pub fn encode_uri_component(raw: &str) -> String {
    let mut encoded = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Utc;
    use sahasra_core::{HandId, HandKind, HandState, InteractionMode};

    use super::*;
    use crate::error::{EXIT_NOT_FOUND, EXIT_USAGE_OR_CONFIG};

    #[test]
    fn migrate_wire_response_accepts_both_rich_and_plain_hand_summary() {
        let rich_json = r#"{
            "hand_id": "h1",
            "from_mode": "full",
            "to_mode": "eco",
            "target_engine": "obscura",
            "migrated_cookies": 12,
            "migrated_storage_keys": 5,
            "warnings": ["webgl context dropped"]
        }"#;
        let rich_wire: MigrateWireResponse = serde_json::from_str(rich_json).unwrap();
        let rich = MigrateHandResponse::from(rich_wire);
        assert_eq!(rich.hand_id, "h1");
        assert_eq!(rich.from_mode, Some(EngineMode::Full));
        assert_eq!(rich.to_mode, EngineMode::Eco);
        assert_eq!(rich.target_engine.as_deref(), Some("obscura"));
        assert_eq!(rich.migrated_cookies, 12);
        assert_eq!(rich.migrated_storage_keys, 5);
        assert_eq!(rich.warnings, vec!["webgl context dropped"]);
        assert!(rich.hand.is_none());

        let live_wire: MigrateWireResponse = serde_json::from_value(serde_json::json!({
            "hand_id": "h1",
            "from_mode": "full",
            "to_mode": "eco",
            "from_engine": "chromium",
            "to_engine": "native_http_eco",
            "url_preserved": true,
        }))
        .unwrap();
        let live = MigrateHandResponse::from(live_wire);
        assert_eq!(live.from_engine, Some(BrowserEngine::Chromium));
        assert_eq!(live.to_engine, Some(BrowserEngine::NativeHttpEco));
        assert_eq!(live.target_engine.as_deref(), Some("native_http_eco"));
        assert_eq!(live.url_preserved, Some(true));

        let now = Utc::now();
        let summary = HandSummary {
            hand_id: HandId::new("h2"),
            name: "worker".to_owned(),
            enclave: "default".to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Eco,
            engine: BrowserEngine::Obscura,
            interaction_mode: InteractionMode::Headless,
            state: HandState::Running,
            url: Some("https://example.com".to_owned()),
            title: None,
            rss_mb: 32,
            pid: Some(9001),
            snapshot_rev: 2,
            created_at: now,
            updated_at: now,
        };
        let summary_json = serde_json::to_string(&summary).unwrap();
        let summary_wire: MigrateWireResponse = serde_json::from_str(&summary_json).unwrap();
        let converted = MigrateHandResponse::from(summary_wire);
        assert_eq!(converted.hand_id, "h2");
        assert_eq!(converted.from_mode, None);
        assert_eq!(converted.to_mode, EngineMode::Eco);
        assert_eq!(converted.target_engine.as_deref(), Some("obscura"));
        assert_eq!(converted.hand.as_ref(), Some(&summary));
    }

    #[test]
    fn takeover_resume_and_hibernate_wire_responses_accept_rich_and_plain_summary() {
        let rich_takeover: TakeoverHandResponse = serde_json::from_str::<TakeoverWireResponse>(
            r#"{
                "hand_id": "h1",
                "state": "paused",
                "interaction_mode": "takeover",
                "takeover_token": "tk_7",
                "agent_queue_frozen": true,
                "zero_restart": true,
                "reason": "MFA required",
                "url": "https://example.com/login"
            }"#,
        )
        .unwrap()
        .into();
        assert_eq!(rich_takeover.hand_id, HandId::new("h1"));
        assert_eq!(rich_takeover.state, HandState::Paused);
        assert_eq!(rich_takeover.takeover_token, "tk_7");
        assert!(rich_takeover.hand.is_none());

        let rich_resume: ResumeHandResponse = serde_json::from_str::<ResumeWireResponse>(
            r#"{
                "hand_id": "h1",
                "previous_state": "hibernated",
                "state": "running",
                "interaction_mode": "headless",
                "url": "https://example.com/app",
                "snapshot_rev": 4,
                "human_note": "done",
                "agent_queue_frozen": false,
                "restored_from_checkpoint": true,
                "cookies_restored": 3,
                "local_storage_restored": 2
            }"#,
        )
        .unwrap()
        .into();
        assert_eq!(rich_resume.previous_state, Some(HandState::Hibernated));
        assert_eq!(rich_resume.state, HandState::Running);
        assert!(rich_resume.restored_from_checkpoint);
        assert_eq!(rich_resume.cookies_restored, 3);
        assert!(rich_resume.hand.is_none());

        let rich_hibernate: HibernateHandResponse = serde_json::from_str::<HibernateWireResponse>(
            r#"{
                "hand_id": "h1",
                "previous_state": "running",
                "state": "hibernated",
                "child_processes": 0,
                "rss_mb": 0,
                "checkpoint_saved": true,
                "url": "https://example.com/app",
                "cookies_saved": 3,
                "local_storage_keys": 2
            }"#,
        )
        .unwrap()
        .into();
        assert_eq!(rich_hibernate.previous_state, Some(HandState::Running));
        assert_eq!(rich_hibernate.state, HandState::Hibernated);
        assert!(rich_hibernate.checkpoint_saved);
        assert_eq!(rich_hibernate.cookies_saved, 3);
        assert!(rich_hibernate.hand.is_none());

        let now = Utc::now();
        let summary = HandSummary {
            hand_id: HandId::new("h2"),
            name: "worker".to_owned(),
            enclave: "default".to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Takeover,
            state: HandState::Paused,
            url: Some("https://example.com".to_owned()),
            title: None,
            rss_mb: 120,
            pid: Some(42),
            snapshot_rev: 1,
            created_at: now,
            updated_at: now,
        };
        let summary_json = serde_json::to_string(&summary).unwrap();
        let plain_takeover: TakeoverHandResponse =
            serde_json::from_str::<TakeoverWireResponse>(&summary_json)
                .unwrap()
                .into();
        assert_eq!(plain_takeover.hand.as_ref(), Some(&summary));
        let plain_resume: ResumeHandResponse =
            serde_json::from_str::<ResumeWireResponse>(&summary_json)
                .unwrap()
                .into();
        assert_eq!(plain_resume.hand.as_ref(), Some(&summary));
        let plain_hibernate: HibernateHandResponse =
            serde_json::from_str::<HibernateWireResponse>(&summary_json)
                .unwrap()
                .into();
        assert_eq!(plain_hibernate.hand.as_ref(), Some(&summary));
    }

    #[test]
    fn dag_run_summary_state_label_and_proxy_aliases_deserialize() {
        let tagged: DagRunSummary = serde_json::from_str(
            r#"{
                "run_id": "dag-1",
                "name": "checkout",
                "state": {"state": "paused_for_approval", "pending_gates": ["gate-1"]},
                "pending_gates": ["gate-1"],
                "completed_nodes": 1,
                "total_nodes": 3
            }"#,
        )
        .unwrap();
        assert_eq!(tagged.workflow_name, "checkout");
        assert_eq!(tagged.state_label(), "paused_for_approval");

        let plain: DagRunSummary = serde_json::from_str(
            r#"{
                "run_id": "dag-2",
                "workflow_name": "scrape",
                "state": "completed",
                "nodes": [{"node_id": "fetch", "kind": "browser", "status": "succeeded"}]
            }"#,
        )
        .unwrap();
        assert_eq!(plain.state_label(), "completed");
        assert_eq!(plain.nodes.len(), 1);
        assert_eq!(plain.nodes[0].id, "fetch");

        let proxy_a: EnclaveProxyStatus = serde_json::from_str(
            r#"{"enclave":"dev","running":true,"addr":"127.0.0.1:8888","isolation_level":"l2"}"#,
        )
        .unwrap();
        assert_eq!(proxy_a.listen_addr.as_deref(), Some("127.0.0.1:8888"));
        assert_eq!(proxy_a.isolation_level, IsolationLevel::L2);

        let proxy_b: EnclaveProxyStatus = serde_json::from_str(
            r#"{"enclave":"dev","running":true,"proxy_url":"http://127.0.0.1:9999"}"#,
        )
        .unwrap();
        assert_eq!(
            proxy_b.listen_addr.as_deref(),
            Some("http://127.0.0.1:9999")
        );
    }

    #[test]
    fn decode_envelope_handles_non_envelope_501_and_404_cleanly() {
        let err_501 =
            decode_envelope_response::<serde_json::Value>(StatusCode::NOT_IMPLEMENTED, b"todo")
                .unwrap_err();
        assert_eq!(err_501.exit_code(), EXIT_USAGE_OR_CONFIG);
        let body_501 = err_501.to_error_body();
        assert_eq!(body_501.code, "NOT_IMPLEMENTED");
        assert!(
            body_501
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("Upgrade sahasrad"))
        );

        let err_404 =
            decode_envelope_response::<serde_json::Value>(StatusCode::NOT_FOUND, b"not found")
                .unwrap_err();
        assert_eq!(err_404.exit_code(), EXIT_NOT_FOUND);
        match err_404 {
            CliError::Server(body) => {
                assert_eq!(body.code, ErrorCode::HandNotFound);
                assert!(!body.retryable);
                assert!(body.hint.is_none());
            }
            other => panic!("expected CliError::Server, got {other:?}"),
        }
    }

    #[test]
    fn dag_resume_and_engine_matrix_dtos_roundtrip() {
        let empty_resume = DagResumeRequest::default();
        let empty_json = serde_json::to_string(&empty_resume).unwrap();
        assert_eq!(empty_json, "{}");
        assert_eq!(
            serde_json::from_str::<DagResumeRequest>(&empty_json).unwrap(),
            empty_resume
        );

        let resume = DagResumeRequest {
            concurrency: Some(4),
        };
        let resume_json = serde_json::to_string(&resume).unwrap();
        assert_eq!(resume_json, r#"{"concurrency":4}"#);
        assert_eq!(
            serde_json::from_str::<DagResumeRequest>(&resume_json).unwrap(),
            resume
        );

        let report = EngineMatrixReport {
            host_os: "macos".to_owned(),
            host_arch: "aarch64".to_owned(),
            default_full_engine: "chromium".to_owned(),
            default_eco_engine: "native_http_eco".to_owned(),
            entries: vec![
                EngineMatrixEntry {
                    engine_id: "native_http_eco".to_owned(),
                    engine: Some(BrowserEngine::NativeHttpEco),
                    engine_mode: EngineMode::Eco,
                    available: true,
                    built_in: true,
                    byob_agpl_external: false,
                    binary_path: None,
                    discovery_source: None,
                    license: "Apache-2.0".to_owned(),
                    supports_zero_restart_takeover: false,
                    cold_start_class: "<5ms".to_owned(),
                    notes: "Built-in HTTP eco".to_owned(),
                },
                EngineMatrixEntry {
                    engine_id: "chromium".to_owned(),
                    engine: Some(BrowserEngine::Chromium),
                    engine_mode: EngineMode::Full,
                    available: true,
                    built_in: false,
                    byob_agpl_external: false,
                    binary_path: Some(PathBuf::from("/usr/bin/chromium")),
                    discovery_source: Some("path_lookup".to_owned()),
                    license: "BSD-3-Clause".to_owned(),
                    supports_zero_restart_takeover: true,
                    cold_start_class: "~400ms".to_owned(),
                    notes: "Full CDP browser".to_owned(),
                },
            ],
        };
        let encoded = serde_json::to_string(&report).unwrap();
        let decoded: EngineMatrixReport = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, report);
    }

    #[test]
    fn enclave_isolation_and_audit_export_dtos_roundtrip() {
        let report = EnclaveIsolationReport {
            enclave: "prod".to_owned(),
            isolation_level: IsolationLevel::L3Linux,
            host_capabilities: L3CapabilityProbeDto {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                backend: "linux_net_ns_nftables".to_owned(),
                kernel_enforcement_ready: true,
                requires_privileged_helper: false,
                unprivileged_userns_available: Some(true),
                nft_binary_available: true,
                unshare_binary_available: true,
                container_runtime_available: Some("docker".to_owned()),
                advisory_notes: vec!["ready".to_owned()],
            },
            preflight: PreflightCheckReportDto {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                isolation_level: IsolationLevel::L3Linux,
                routing_mode: RoutingMode::Proxy,
                host_isolation: serde_json::json!({"status": "supported"}),
                items: vec![PreflightCheckItemDto {
                    id: "nft_binary".to_owned(),
                    status: "pass".to_owned(),
                    message: "nft available".to_owned(),
                    remediation: None,
                }],
            },
            l3_plan: L3IsolationPlanDto {
                enclave_name: "prod".to_owned(),
                isolation_level: IsolationLevel::L3Linux,
                routing_mode: RoutingMode::Proxy,
                strict_isolation: true,
                backend: "linux_net_ns_nftables".to_owned(),
                loopback_proxy_addr: "127.0.0.1:8899".to_owned(),
                linux_nftables_table: "sahasra_prod".to_owned(),
                linux_nftables_ruleset: "table inet sahasra_prod {}".to_owned(),
                linux_unshare_args: vec!["--user".to_owned(), "--net".to_owned()],
                macos_advisory: serde_json::json!({"pf_anchor_name": "com.sahasra/prod"}),
                windows_wfp_advisory: Some("requires WFP driver".to_owned()),
            },
        };
        let encoded = serde_json::to_string(&report).unwrap();
        let decoded: EnclaveIsolationReport = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, report);

        let audit = AuditExportResponse {
            format: "jsonl".to_owned(),
            count: 2,
            chain_valid: true,
            head_hash: Some("abc123".to_owned()),
            content: "{\"seq\":1}\n{\"seq\":2}\n".to_owned(),
        };
        let audit_json = serde_json::to_string(&audit).unwrap();
        assert_eq!(
            serde_json::from_str::<AuditExportResponse>(&audit_json).unwrap(),
            audit
        );

        assert_eq!(
            audit_export_path("jsonl", None, None),
            "/v1/audit/export?format=jsonl"
        );
        assert_eq!(
            audit_export_path("csv", Some("team/a b"), Some(50)),
            "/v1/audit/export?format=csv&enclave=team%2Fa%20b&limit=50"
        );
        assert_eq!(
            audit_export_path("jsonl", Some("   "), Some(10)),
            "/v1/audit/export?format=jsonl&limit=10"
        );
    }

    #[test]
    fn api_http_method_and_api_hand_dtos_roundtrip() {
        let method_cases = [
            (ApiHttpMethod::Get, "GET"),
            (ApiHttpMethod::Post, "POST"),
            (ApiHttpMethod::Put, "PUT"),
            (ApiHttpMethod::Patch, "PATCH"),
            (ApiHttpMethod::Delete, "DELETE"),
            (ApiHttpMethod::Head, "HEAD"),
        ];
        for (method, expected) in method_cases {
            assert_eq!(method.as_str(), expected);
            assert_eq!(method.to_string(), expected);
            let json = serde_json::to_string(&method).unwrap();
            assert_eq!(json, format!("\"{expected}\""));
            assert_eq!(
                serde_json::from_str::<ApiHttpMethod>(&json).unwrap(),
                method
            );
        }

        let minimal_api_req = InvokeApiHandRequest {
            enclave: None,
            hand_id: None,
            request: ApiRequestSpec {
                method: ApiHttpMethod::Get,
                url: "https://api.example.com/v1/items".to_owned(),
                headers: BTreeMap::new(),
                body: None,
                graphql_query: None,
                graphql_variables: None,
                timeout_ms: None,
                max_response_bytes: None,
            },
        };
        let minimal_val = serde_json::to_value(&minimal_api_req).unwrap();
        assert!(minimal_val.get("enclave").is_none());
        assert!(minimal_val["request"].get("headers").is_none());
        assert!(minimal_val["request"].get("body").is_none());

        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_owned(), "Bearer tok".to_owned());
        let graphql_req = InvokeApiHandRequest {
            enclave: Some("corp".to_owned()),
            hand_id: Some("api-1".to_owned()),
            request: ApiRequestSpec {
                method: ApiHttpMethod::Post,
                url: "https://api.example.com/graphql".to_owned(),
                headers: headers.clone(),
                body: None,
                graphql_query: Some("query($id: ID!) { node(id: $id) { id } }".to_owned()),
                graphql_variables: Some(serde_json::json!({"id": "42"})),
                timeout_ms: Some(5_000),
                max_response_bytes: Some(65_536),
            },
        };
        let graphql_json = serde_json::to_string(&graphql_req).unwrap();
        assert_eq!(
            serde_json::from_str::<InvokeApiHandRequest>(&graphql_json).unwrap(),
            graphql_req
        );

        let api_resp = ApiResponseResult {
            hand_id: "api-1".to_owned(),
            enclave: "corp".to_owned(),
            method: ApiHttpMethod::Post,
            url: "https://api.example.com/graphql".to_owned(),
            status_code: 200,
            headers,
            body_text: r#"{"data":{"node":{"id":"42"}}}"#.to_owned(),
            body_json: Some(serde_json::json!({"data": {"node": {"id": "42"}}})),
            truncated: false,
            latency_ms: 42,
        };
        let api_resp_json = serde_json::to_string(&api_resp).unwrap();
        assert_eq!(
            serde_json::from_str::<ApiResponseResult>(&api_resp_json).unwrap(),
            api_resp
        );
    }

    #[test]
    fn mcp_hand_dtos_roundtrip() {
        let minimal_req = CallMcpHandRequest {
            enclave: None,
            hand_id: None,
            server_command: None,
            server_args: Vec::new(),
            allowed_tools: Vec::new(),
            mock: None,
            tool_name: "ping".to_owned(),
            arguments: None,
        };
        let minimal_val = serde_json::to_value(&minimal_req).unwrap();
        assert!(minimal_val.get("server_args").is_none());
        assert!(minimal_val.get("allowed_tools").is_none());
        assert!(minimal_val.get("mock").is_none());

        let mcp_req = CallMcpHandRequest {
            enclave: Some("default".to_owned()),
            hand_id: None,
            server_command: Some("npx".to_owned()),
            server_args: vec!["-y".to_owned(), "@modelcontextprotocol/server".to_owned()],
            allowed_tools: vec!["read_file".to_owned()],
            mock: Some(true),
            tool_name: "read_file".to_owned(),
            arguments: Some(serde_json::json!({"path": "/tmp/a.txt"})),
        };
        let mcp_req_json = serde_json::to_string(&mcp_req).unwrap();
        assert_eq!(
            serde_json::from_str::<CallMcpHandRequest>(&mcp_req_json).unwrap(),
            mcp_req
        );

        let mcp_output = McpToolCallResult {
            hand_id: "mcp-1".to_owned(),
            tool_name: "read_file".to_owned(),
            is_error: false,
            content: serde_json::json!([{"type": "text", "text": "hello"}]),
            latency_ms: 17,
        };
        let mcp_output_json = serde_json::to_string(&mcp_output).unwrap();
        assert_eq!(
            serde_json::from_str::<McpToolCallResult>(&mcp_output_json).unwrap(),
            mcp_output
        );
    }

    #[test]
    fn desktop_action_variants_serialize_with_kind_tag() {
        let action_cases = [
            (DesktopAction::ListWindows, "list_windows"),
            (
                DesktopAction::FocusWindow {
                    app_name: "Safari".to_owned(),
                },
                "focus_window",
            ),
            (
                DesktopAction::Click {
                    x: -10,
                    y: 250,
                    button: "left".to_owned(),
                },
                "click",
            ),
            (
                DesktopAction::TypeText {
                    text: "hello world".to_owned(),
                },
                "type_text",
            ),
            (
                DesktopAction::PressKey {
                    key: "Enter".to_owned(),
                    modifiers: vec!["cmd".to_owned(), "shift".to_owned()],
                },
                "press_key",
            ),
            (
                DesktopAction::ReadAccessibilityTree {
                    app_name: "Notes".to_owned(),
                    max_depth: 3,
                },
                "read_accessibility_tree",
            ),
        ];

        for (action, expected_kind) in action_cases {
            let val = serde_json::to_value(&action).unwrap();
            assert_eq!(val["kind"], expected_kind);
            let roundtrip: DesktopAction = serde_json::from_value(val).unwrap();
            assert_eq!(roundtrip, action);
        }

        let press_no_mods: DesktopAction =
            serde_json::from_str(r#"{"kind":"press_key","key":"Tab"}"#).unwrap();
        assert_eq!(
            press_no_mods,
            DesktopAction::PressKey {
                key: "Tab".to_owned(),
                modifiers: Vec::new(),
            }
        );
    }

    #[test]
    fn desktop_action_request_and_result_roundtrip() {
        let req = DesktopActionRequest {
            enclave: Some("desk".to_owned()),
            hand_id: Some("d1".to_owned()),
            approved: Some(true),
            use_mock: Some(true),
            action: DesktopAction::ListWindows,
        };
        let req_json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            serde_json::from_str::<DesktopActionRequest>(&req_json).unwrap(),
            req
        );

        let desktop_output = DesktopActionResult {
            hand_id: "d1".to_owned(),
            action_kind: "list_windows".to_owned(),
            ok: true,
            summary: "1 window".to_owned(),
            windows: vec![DesktopWindowInfo {
                window_id: "Safari:0".to_owned(),
                app_name: "Safari".to_owned(),
                title: "Home".to_owned(),
                bounds: DesktopRect {
                    x: 0,
                    y: 24,
                    width: 1440,
                    height: 900,
                },
                focused: true,
            }],
            data: serde_json::json!({"count": 1}),
            latency_ms: 8,
        };
        let desktop_output_json = serde_json::to_string(&desktop_output).unwrap();
        assert_eq!(
            serde_json::from_str::<DesktopActionResult>(&desktop_output_json).unwrap(),
            desktop_output
        );
    }

    #[test]
    fn license_and_rbac_dtos_roundtrip() {
        let key_req = LicenseKeyRequest {
            license_key: "SAHASRA-LIC-V1.dev.payload.sig".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<LicenseKeyRequest>(&serde_json::to_string(&key_req).unwrap())
                .unwrap(),
            key_req
        );

        let verify_ok = LicenseVerifyResponse {
            valid: true,
            edition: Some(Edition::Team),
            license_id: Some("lic_123".to_owned()),
            holder: Some("ops@acme.test".to_owned()),
            seats: Some(10),
            expires_at: Some("2027-01-01T00:00:00Z".to_owned()),
            enabled_features: vec![CommercialFeature::RbacIsolation],
            error: None,
        };
        assert_eq!(
            serde_json::from_str::<LicenseVerifyResponse>(
                &serde_json::to_string(&verify_ok).unwrap()
            )
            .unwrap(),
            verify_ok
        );

        let rbac_status = RbacStatusResponse {
            enabled: true,
            mode: "enforced".to_owned(),
            token_count: 3,
            current_principal: "alice".to_owned(),
            current_roles: vec!["admin".to_owned()],
        };
        assert_eq!(
            serde_json::from_str::<RbacStatusResponse>(
                &serde_json::to_string(&rbac_status).unwrap()
            )
            .unwrap(),
            rbac_status
        );

        let mint_req = MintTokenRequest {
            principal: "ci-bot".to_owned(),
            role: RbacRole::Operator,
            allowed_enclaves: vec!["staging".to_owned()],
            ttl_secs: Some(3600),
        };
        assert_eq!(
            serde_json::from_str::<MintTokenRequest>(&serde_json::to_string(&mint_req).unwrap())
                .unwrap(),
            mint_req
        );

        let mint_resp = MintTokenResponse {
            token_id: "tok_01".to_owned(),
            principal: "ci-bot".to_owned(),
            role: RbacRole::Operator,
            token: "shs_live_secret".to_owned(),
            created_at: "2026-12-02T00:00:00Z".to_owned(),
            expires_at: Some("2026-12-02T01:00:00Z".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<MintTokenResponse>(&serde_json::to_string(&mint_resp).unwrap())
                .unwrap(),
            mint_resp
        );

        let revoke_resp = RevokeTokenResponse {
            token_id: "tok_01".to_owned(),
            revoked: true,
        };
        assert_eq!(
            serde_json::from_str::<RevokeTokenResponse>(
                &serde_json::to_string(&revoke_resp).unwrap()
            )
            .unwrap(),
            revoke_resp
        );
    }

    #[test]
    fn fleet_dtos_roundtrip() {
        let mut labels = BTreeMap::new();
        labels.insert("tier".to_owned(), "gpu".to_owned());
        let reg_req = RegisterFleetNodeRequest {
            node_id: "eu-west-1a".to_owned(),
            region: "eu-west".to_owned(),
            endpoint_url: "https://eu-west-1a.sahasra.internal".to_owned(),
            total_ram_mb: 16_384,
            used_ram_mb: Some(2_048),
            active_hands: Some(4),
            max_hands: 32,
            supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
            health: Some(CloudNodeHealth::Healthy),
            labels,
        };
        assert_eq!(
            serde_json::from_str::<RegisterFleetNodeRequest>(
                &serde_json::to_string(&reg_req).unwrap()
            )
            .unwrap(),
            reg_req
        );

        let rem_resp = RemoveFleetNodeResponse {
            removed: true,
            node_id: "eu-west-1a".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<RemoveFleetNodeResponse>(
                &serde_json::to_string(&rem_resp).unwrap()
            )
            .unwrap(),
            rem_resp
        );

        let plan_req = FleetPlanRequest {
            enclave: Some("default".to_owned()),
            estimated_ram_mb: 512,
            mode: Some(OverflowMode::CloudOnPressure),
            preferred_region: Some("eu-west".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<FleetPlanRequest>(&serde_json::to_string(&plan_req).unwrap())
                .unwrap(),
            plan_req
        );
    }

    #[tokio::test]
    async fn tcp_endpoint_parsing_and_loopback_http_roundtrip() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        assert_eq!(
            resolve_tcp_endpoint(Path::new("http://127.0.0.1:9444")),
            Some("127.0.0.1:9444".to_owned())
        );
        assert_eq!(
            resolve_tcp_endpoint(Path::new("tcp://127.0.0.1:9444/")),
            Some("127.0.0.1:9444".to_owned())
        );
        assert_eq!(
            resolve_tcp_endpoint(Path::new("127.0.0.1:9444")),
            Some("127.0.0.1:9444".to_owned())
        );
        assert_eq!(
            resolve_tcp_endpoint(Path::new("localhost:9444")),
            Some("127.0.0.1:9444".to_owned())
        );
        assert_eq!(resolve_tcp_endpoint(Path::new("/tmp/sahasrad.sock")), None);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 2048];
            let _ = sock.read(&mut buf).await.unwrap();
            let envelope = ApiEnvelope::ok(HealthResponse {
                status: "ok".to_owned(),
                version: "1.0.1".to_owned(),
                uptime_secs: 7,
                active_hands: 0,
                total_rss_mb: 0,
                max_ram_mb: 2048,
                edition: Edition::Community,
                socket_path: "tcp".to_owned(),
                pid: 1234,
                driver: None,
            });
            let body = serde_json::to_string(&envelope).unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
        });

        let client = DaemonClient::new(PathBuf::from(format!("http://{addr}")));
        let health = client.health().await.unwrap();
        assert_eq!(health.status, "ok");
        assert_eq!(health.version, "1.0.1");
        server.await.unwrap();
    }

    #[test]
    fn turbo_schedule_dtos_roundtrip() {
        let mut probe_headers = BTreeMap::new();
        probe_headers.insert("Accept".to_owned(), "application/json".to_owned());
        let mut action_headers = BTreeMap::new();
        action_headers.insert("Authorization".to_owned(), "Bearer tok".to_owned());

        let schedule_req = CreateScheduleRequestDto {
            name: "hybrid-drop".to_owned(),
            enclave: Some("shop".to_owned()),
            url: "https://shop.example/item/42".to_owned(),
            existing_hand_id: Some("h1".to_owned()),
            trigger: WatchTriggerDto::Poll {
                interval_ms: 500,
                max_attempts: Some(100),
                watch_mode: EngineMode::Eco,
                condition: WatchConditionDto::Always,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: "wait_for_human_payment".to_owned(),
            notify_desktop: true,
            captcha_guard_keywords: Vec::new(),
            execution_profile: Some(ScheduleExecutionProfileDto::HybridProtocol),
            calibrate_server_clock: Some(true),
            protocol_probe: Some(ProtocolProbeDto {
                url: "https://api.shop.example/stock/42".to_owned(),
                method: Some("GET".to_owned()),
                headers: probe_headers,
                match_json_path: Some("data.available".to_owned()),
                match_contains: Some("true".to_owned()),
                absent_contains: Some("sold_out".to_owned()),
                respect_etag: Some(true),
            }),
            protocol_action: Some(ProtocolActionDto {
                url: "https://api.shop.example/orders".to_owned(),
                method: Some("POST".to_owned()),
                headers: action_headers,
                body: Some(r#"{"sku":"gpu-42"}"#.to_owned()),
                extract_checkout_url_json_path: Some("data.checkout_url".to_owned()),
                extract_order_id_json_path: Some("data.order_id".to_owned()),
                expected_status_min: Some(200),
                expected_status_max: Some(299),
            }),
            script_name: None,
            script_pipeline: None,
            script_vars: BTreeMap::new(),
        };
        let schedule_json = serde_json::to_string(&schedule_req).unwrap();
        assert_eq!(
            serde_json::from_str::<CreateScheduleRequestDto>(&schedule_json).unwrap(),
            schedule_req
        );

        let legacy_summary: ScheduleTaskSummaryDto = serde_json::from_str(
            r#"{
                "schedule_id": "sch-legacy",
                "name": "legacy",
                "enclave": "default",
                "url": "https://shop.example/item",
                "state": "watching"
            }"#,
        )
        .unwrap();
        assert!(legacy_summary.execution_profile.is_none());
        assert!(legacy_summary.clock_offset_ms.is_none());
        assert!(legacy_summary.trigger_dispatch_latency_us.is_none());
        assert!(legacy_summary.persisted.is_none());

        let turbo_summary = ScheduleTaskSummaryDto {
            schedule_id: "sch-turbo".to_owned(),
            name: "hybrid-drop".to_owned(),
            enclave: "shop".to_owned(),
            url: "https://shop.example/item/42".to_owned(),
            state: "waiting_human_payment".to_owned(),
            hand_id: Some("h1".to_owned()),
            takeover_token: Some("tk-1".to_owned()),
            attempts: 3,
            countdown_secs: Some(0),
            last_title: Some("Checkout".to_owned()),
            last_message: Some("Ready for human payment".to_owned()),
            error: None,
            notify_desktop: true,
            execution_profile: Some("hybrid_protocol".to_owned()),
            clock_offset_ms: Some(-42),
            probe_rtt_ms: Some(18),
            trigger_dispatch_latency_ms: Some(9),
            trigger_dispatch_latency_us: Some(9_321),
            checkout_url: Some("https://shop.example/checkout/ord-99".to_owned()),
            order_id: Some("ord-99".to_owned()),
            persisted: Some(true),
        };
        assert_eq!(
            serde_json::from_str::<ScheduleTaskSummaryDto>(
                &serde_json::to_string(&turbo_summary).unwrap()
            )
            .unwrap(),
            turbo_summary
        );
    }

    #[test]
    fn ota_status_check_and_stage_dtos_roundtrip() {
        let ota_status = OtaStatusResponse {
            current_version: "1.0.1".to_owned(),
            channel: "stable".to_owned(),
            state: "staged".to_owned(),
            available_version: Some("1.1.0".to_owned()),
            staged_version: Some("1.1.0".to_owned()),
            staged_path: Some("/var/tmp/sahasrad-1.1.0".to_owned()),
            staged_sha256: Some("deadbeef".to_owned()),
            signature_verified: true,
            busy_sessions: 1,
            busy_reason: Some("1 active watcher".to_owned()),
            deferred_apply: true,
            rollback_available: true,
            previous_binary_path: Some("/usr/local/bin/sahasrad.bak".to_owned()),
            last_checked_at: Some("2026-12-03T07:00:00Z".to_owned()),
            last_error: None,
            hot_reloads_count: 2,
            last_recovery: None,
        };
        assert_eq!(
            serde_json::from_str::<OtaStatusResponse>(&serde_json::to_string(&ota_status).unwrap())
                .unwrap(),
            ota_status
        );

        let ota_check_req = OtaCheckRequest {
            channel: Some(OtaChannelDto::Beta),
            manifest_url: Some("https://releases.sahasra.dev/beta.json".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<OtaCheckRequest>(
                &serde_json::to_string(&ota_check_req).unwrap()
            )
            .unwrap(),
            ota_check_req
        );

        let ota_check_resp = OtaCheckResponse {
            current_version: "1.0.1".to_owned(),
            latest_version: Some("1.1.0-beta.1".to_owned()),
            update_available: true,
            channel: "beta".to_owned(),
            release_notes: Some("Turbo scheduler + OTA".to_owned()),
            artifact_url: Some("https://releases.sahasra.dev/sahasrad-1.1.0-beta.1".to_owned()),
            sha256: Some("0123456789abcdef".to_owned()),
            signature_b64: Some("c2ln".to_owned()),
            published_at: Some("2026-12-03T06:00:00Z".to_owned()),
            status: "update_available".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<OtaCheckResponse>(
                &serde_json::to_string(&ota_check_resp).unwrap()
            )
            .unwrap(),
            ota_check_resp
        );

        let ota_stage_req = OtaStageRequest {
            version: Some("1.1.0".to_owned()),
            artifact_url: Some("https://releases.sahasra.dev/sahasrad-1.1.0".to_owned()),
            sha256: Some("0123456789abcdef".to_owned()),
            signature_b64: Some("c2ln".to_owned()),
            manifest_url: Some("https://releases.sahasra.dev/stable.json".to_owned()),
            public_key_b64: Some("cHVi".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<OtaStageRequest>(
                &serde_json::to_string(&ota_stage_req).unwrap()
            )
            .unwrap(),
            ota_stage_req
        );

        let ota_stage_resp = OtaStageResponse {
            staged_version: "1.1.0".to_owned(),
            staged_path: "/tmp/sahasrad.staged".to_owned(),
            sha256: "0123456789abcdef".to_owned(),
            bytes_written: 12_345_678,
            signature_verified: true,
            status: "staged".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<OtaStageResponse>(
                &serde_json::to_string(&ota_stage_resp).unwrap()
            )
            .unwrap(),
            ota_stage_resp
        );
    }

    #[test]
    fn ota_apply_rollback_and_reload_dtos_roundtrip() {
        let ota_apply_req = OtaApplyRequest {
            defer_while_busy: Some(true),
            force: Some(false),
            dry_run: Some(true),
        };
        assert_eq!(
            serde_json::from_str::<OtaApplyRequest>(
                &serde_json::to_string(&ota_apply_req).unwrap()
            )
            .unwrap(),
            ota_apply_req
        );

        let ota_apply_resp = OtaApplyResponse {
            applied: false,
            deferred: true,
            dry_run: false,
            active_version: "1.0.1".to_owned(),
            target_version: Some("1.1.0".to_owned()),
            busy_sessions: 2,
            busy_reason: Some("active checkout hands".to_owned()),
            checkpoint_path: Some("/tmp/checkpoint.json".to_owned()),
            backup_path: Some("/tmp/sahasrad.bak".to_owned()),
            status: "deferred".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<OtaApplyResponse>(
                &serde_json::to_string(&ota_apply_resp).unwrap()
            )
            .unwrap(),
            ota_apply_resp
        );

        let ota_rollback_resp = OtaRollbackResponse {
            rolled_back: true,
            restored_version: Some("1.0.1".to_owned()),
            backup_path: Some("/tmp/sahasrad.bak".to_owned()),
            status: "rolled_back".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<OtaRollbackResponse>(
                &serde_json::to_string(&ota_rollback_resp).unwrap()
            )
            .unwrap(),
            ota_rollback_resp
        );

        let reload_req = ConfigReloadRequest {
            config_path: Some("/etc/sahasra/config.toml".to_owned()),
            enclaves_dir: Some("/etc/sahasra/enclaves".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<ConfigReloadRequest>(
                &serde_json::to_string(&reload_req).unwrap()
            )
            .unwrap(),
            reload_req
        );

        let reload_resp = ConfigReloadResponse {
            reloaded: true,
            max_ram_mb: 4096,
            max_concurrent_hands: 16,
            enclaves_loaded: 4,
            reload_count: 3,
            active_hands_preserved: 5,
            reloaded_at: "2026-12-03T07:30:00Z".to_owned(),
            scripts_loaded: 6,
        };
        assert_eq!(
            serde_json::from_str::<ConfigReloadResponse>(
                &serde_json::to_string(&reload_resp).unwrap()
            )
            .unwrap(),
            reload_resp
        );
    }

    #[test]
    fn script_engine_dtos_roundtrip() {
        for (kind, expected) in [
            (ScriptKindDto::ProtocolPipeline, "protocol_pipeline"),
            (ScriptKindDto::Python, "python"),
            (ScriptKindDto::Bun, "bun"),
            (ScriptKindDto::Node, "node"),
            (ScriptKindDto::Shell, "shell"),
        ] {
            assert_eq!(kind.as_str(), expected);
            assert_eq!(kind.to_string(), expected);
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, format!("\"{expected}\""));
            assert_eq!(
                serde_json::from_str::<ScriptKindDto>(&encoded).unwrap(),
                kind
            );
        }

        let summary = ScriptSummary {
            name: "flash-checkout".to_owned(),
            kind: ScriptKindDto::ProtocolPipeline,
            description: "Zero-browser flash checkout".to_owned(),
            source: "user".to_owned(),
            path: Some("/home/u/.sahasra/scripts/flash-checkout.toml".to_owned()),
            hot_reloaded: true,
            updated_at: "2026-12-03T08:00:00Z".to_owned(),
            tags: vec!["checkout".to_owned(), "turbo".to_owned()],
        };
        assert_eq!(
            serde_json::from_str::<ScriptSummary>(&serde_json::to_string(&summary).unwrap())
                .unwrap(),
            summary
        );

        let record = ScriptRecord {
            name: "flash-checkout".to_owned(),
            kind: ScriptKindDto::ProtocolPipeline,
            description: "Zero-browser flash checkout".to_owned(),
            source: "user".to_owned(),
            path: Some("/home/u/.sahasra/scripts/flash-checkout.toml".to_owned()),
            content: None,
            pipeline: Some(serde_json::json!({
                "steps": [{ "name": "reserve", "method": "POST", "url": "https://api.shop.example/reserve" }]
            })),
            tags: vec!["checkout".to_owned()],
            updated_at: "2026-12-03T08:00:00Z".to_owned(),
        };
        assert_eq!(
            serde_json::from_str::<ScriptRecord>(&serde_json::to_string(&record).unwrap()).unwrap(),
            record
        );

        let upsert = UpsertScriptRequest {
            name: "py-probe".to_owned(),
            kind: ScriptKindDto::Python,
            description: Some("Python stock probe".to_owned()),
            content: Some("print('ok')".to_owned()),
            pipeline: None,
            tags: vec!["probe".to_owned()],
        };
        assert_eq!(
            serde_json::from_str::<UpsertScriptRequest>(&serde_json::to_string(&upsert).unwrap())
                .unwrap(),
            upsert
        );

        let deleted = DeleteScriptResponse {
            name: "py-probe".to_owned(),
            deleted: true,
        };
        assert_eq!(
            serde_json::from_str::<DeleteScriptResponse>(&serde_json::to_string(&deleted).unwrap())
                .unwrap(),
            deleted
        );
    }

    #[test]
    fn script_run_request_and_result_dtos_roundtrip() {
        let mut vars = BTreeMap::new();
        vars.insert("sku".to_owned(), "gpu-5090".to_owned());
        let run_req = ScriptRunRequest {
            script_name: Some("flash-checkout".to_owned()),
            kind: Some(ScriptKindDto::ProtocolPipeline),
            content: None,
            pipeline: None,
            enclave: Some("shop".to_owned()),
            source_hand_id: Some("h1".to_owned()),
            vars,
            timeout_ms: Some(5_000),
            materialize_browser_on_handoff: Some(true),
            notify_desktop: Some(false),
        };
        assert_eq!(
            serde_json::from_str::<ScriptRunRequest>(&serde_json::to_string(&run_req).unwrap())
                .unwrap(),
            run_req
        );

        let mut extracted_vars = BTreeMap::new();
        extracted_vars.insert("order_id".to_owned(), "ord-900".to_owned());
        let run_output = ScriptRunResult {
            run_id: "srun-1".to_owned(),
            script_name: Some("flash-checkout".to_owned()),
            kind: ScriptKindDto::ProtocolPipeline,
            enclave: "shop".to_owned(),
            ok: true,
            browser_launched: false,
            hand_id: None,
            takeover_token: None,
            handoff_action: "none".to_owned(),
            checkout_url: Some("https://shop.example/pay/ord-900".to_owned()),
            order_id: Some("ord-900".to_owned()),
            extracted_vars,
            steps: vec![ScriptStepResult {
                name: "reserve".to_owned(),
                method: "POST".to_owned(),
                url: "https://api.shop.example/reserve".to_owned(),
                status_code: Some(201),
                latency_ms: 9,
                extracted_keys: vec!["order_id".to_owned(), "checkout_url".to_owned()],
                error: None,
            }],
            stdout: None,
            stderr: None,
            exit_code: None,
            total_latency_ms: 11,
            error: None,
        };
        assert_eq!(
            serde_json::from_str::<ScriptRunResult>(&serde_json::to_string(&run_output).unwrap())
                .unwrap(),
            run_output
        );
    }

    #[test]
    fn script_schedule_and_ota_policy_recovery_dtos_roundtrip() {
        assert_eq!(
            ScheduleExecutionProfileDto::ScriptPipeline.as_str(),
            "script_pipeline"
        );
        assert_eq!(
            serde_json::from_str::<ScheduleExecutionProfileDto>("\"script\"").unwrap(),
            ScheduleExecutionProfileDto::ScriptPipeline
        );

        let mut script_vars = BTreeMap::new();
        script_vars.insert("sku".to_owned(), "limited-1".to_owned());
        let sched_req = CreateScheduleRequestDto {
            name: "script-drop".to_owned(),
            enclave: Some("shop".to_owned()),
            url: "https://shop.example/item/1".to_owned(),
            existing_hand_id: None,
            trigger: WatchTriggerDto::Poll {
                interval_ms: 500,
                max_attempts: Some(10),
                watch_mode: EngineMode::Eco,
                condition: WatchConditionDto::Always,
            },
            pre_payment_actions: Vec::new(),
            handoff_mode: "wait_for_human_payment".to_owned(),
            notify_desktop: true,
            captcha_guard_keywords: Vec::new(),
            execution_profile: Some(ScheduleExecutionProfileDto::ScriptPipeline),
            calibrate_server_clock: Some(true),
            protocol_probe: None,
            protocol_action: None,
            script_name: Some("flash-checkout".to_owned()),
            script_pipeline: Some(serde_json::json!({ "steps": [] })),
            script_vars,
        };
        assert_eq!(
            serde_json::from_str::<CreateScheduleRequestDto>(
                &serde_json::to_string(&sched_req).unwrap()
            )
            .unwrap(),
            sched_req
        );

        let policy = OtaAutoPolicy {
            enabled: true,
            check_interval_secs: 1_800,
            auto_stage: true,
            auto_apply_when_idle: true,
            channel: OtaChannelDto::Beta,
            manifest_url: Some("https://releases.sahasra.dev/beta.json".to_owned()),
            require_ed25519_signature: true,
        };
        assert_eq!(
            serde_json::from_str::<OtaAutoPolicy>(&serde_json::to_string(&policy).unwrap())
                .unwrap(),
            policy
        );

        let recovery = HotUpgradeRecoveryReport {
            recovered: true,
            from_version: "1.1.0".to_owned(),
            to_version: "1.2.0".to_owned(),
            hands_restored: 3,
            hands_failed: 0,
            schedules_restored: 2,
            recovered_at: "2026-12-03T08:30:00Z".to_owned(),
        };
        let status = OtaStatusResponse {
            current_version: "1.2.0".to_owned(),
            channel: "stable".to_owned(),
            state: "idle".to_owned(),
            last_recovery: Some(recovery.clone()),
            ..OtaStatusResponse::default()
        };
        let decoded: OtaStatusResponse =
            serde_json::from_str(&serde_json::to_string(&status).unwrap()).unwrap();
        assert_eq!(decoded.last_recovery, Some(recovery));

        // Legacy reload JSON without `scripts_loaded` defaults cleanly to 0.
        let legacy_reload: ConfigReloadResponse =
            serde_json::from_str(r#"{"reloaded":true,"reload_count":1}"#).unwrap();
        assert_eq!(legacy_reload.scripts_loaded, 0);
    }

    #[test]
    fn script_recorder_dtos_roundtrip_and_defaults() {
        let start_default = StartScriptRecordingRequest::default();
        assert!(start_default.include_hosts.is_empty());
        assert!(start_default.ignore_static_assets);
        assert!(start_default.max_entries.is_none());

        let start_from_empty: StartScriptRecordingRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(start_from_empty, start_default);

        let start_req = StartScriptRecordingRequest {
            include_hosts: vec!["shop.example.com".to_owned()],
            ignore_static_assets: false,
            max_entries: Some(250),
        };
        assert_eq!(
            serde_json::from_str::<StartScriptRecordingRequest>(
                &serde_json::to_string(&start_req).unwrap()
            )
            .unwrap(),
            start_req
        );

        let status = ScriptRecordingStatus {
            hand_id: "h1".to_owned(),
            recording: true,
            started_at: Some("2026-12-03T03:20:00Z".to_owned()),
            captured_count: 1,
            ignored_static_count: 4,
            include_hosts: vec!["shop.example.com".to_owned()],
            ignore_static_assets: true,
            max_entries: 200,
            captured_requests: vec![CapturedHttpExchangeSummary {
                seq: 1,
                method: "POST".to_owned(),
                url: "https://shop.example.com/api/order".to_owned(),
                status: Some(200),
                content_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(18),
                captured_at: Some("2026-12-03T03:20:01Z".to_owned()),
            }],
        };
        assert_eq!(
            serde_json::from_str::<ScriptRecordingStatus>(&serde_json::to_string(&status).unwrap())
                .unwrap(),
            status
        );

        let stop_default = StopScriptRecordingRequest::default();
        assert!(!stop_default.save_script);
        assert!(stop_default.save_cookies_to_vault);
        let stop_from_empty: StopScriptRecordingRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(stop_from_empty, stop_default);

        let stop_req = StopScriptRecordingRequest {
            script_name: Some("my-checkout-flow".to_owned()),
            description: Some("Recorded from browser hand".to_owned()),
            save_script: true,
            save_cookies_to_vault: true,
            vault_session_key: Some("default".to_owned()),
            min_status: Some(200),
            max_status: Some(399),
        };
        assert_eq!(
            serde_json::from_str::<StopScriptRecordingRequest>(
                &serde_json::to_string(&stop_req).unwrap()
            )
            .unwrap(),
            stop_req
        );

        let stop_resp = StopScriptRecordingResponse {
            hand_id: "h1".to_owned(),
            enclave: "default".to_owned(),
            captured_count: 3,
            synthesized_steps: 3,
            extracted_variables: vec![
                "step1_token".to_owned(),
                "order_id".to_owned(),
                "checkout_url".to_owned(),
            ],
            cookies_captured: 2,
            cookies_saved_to_vault: true,
            vault_session_key: Some("default".to_owned()),
            saved_script_name: Some("my-checkout-flow".to_owned()),
            pipeline: serde_json::json!({
                "name": "my-checkout-flow",
                "steps": [{ "name": "step_1", "method": "POST", "url": "https://shop.example.com/api/order" }]
            }),
            pipeline_toml:
                "# Generated by Sahasra Zero-Browser Recorder\nname = \"my-checkout-flow\"\n"
                    .to_owned(),
            warnings: vec!["Skipped 1 telemetry ping".to_owned()],
        };
        assert_eq!(
            serde_json::from_str::<StopScriptRecordingResponse>(
                &serde_json::to_string(&stop_resp).unwrap()
            )
            .unwrap(),
            stop_resp
        );
    }

    #[test]
    fn validate_hand_path_segment_accepts_valid_and_rejects_traversal() {
        assert_eq!(validate_hand_path_segment("h1").unwrap(), "h1");
        assert_eq!(
            validate_hand_path_segment(" shop-hand_1.prod ").unwrap(),
            "shop-hand_1.prod"
        );
        for bad in [
            "", "   ", ".", "..", "../other", "h1/../h2", "a/b", "a\\b", "h1\n", "h1\0",
        ] {
            let err = validate_hand_path_segment(bad).unwrap_err();
            assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG, "failed on `{bad:?}`");
        }
    }

    #[test]
    fn validate_token_path_segment_accepts_valid_and_rejects_invalid() {
        assert_eq!(validate_token_path_segment("tok-7").unwrap(), "tok-7");
        assert_eq!(
            validate_token_path_segment(" tok_01.prod ").unwrap(),
            "tok_01.prod"
        );
        for bad in [
            "", "   ", ".", "..", "../tok", "a/b", "a\\b", "tok\n1", "tok\0",
        ] {
            let err = validate_token_path_segment(bad).unwrap_err();
            assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG, "failed on `{bad:?}`");
        }
    }

    #[test]
    fn daemon_client_debug_redacts_bearer_token_and_normalizes_blank() {
        let client = DaemonClient::new("/tmp/sahasrad.sock")
            .with_bearer_token(Some("shs_secret_value".to_owned()));
        let rendered = format!("{client:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("shs_secret_value"));

        let cloned = client.clone();
        let cloned_rendered = format!("{cloned:?}");
        assert!(cloned_rendered.contains("<redacted>"));
        assert!(!cloned_rendered.contains("shs_secret_value"));

        for blank in [
            None,
            Some(String::new()),
            Some("   \t ".to_owned()),
            Some("Bearer   ".to_owned()),
            Some("bearer\t ".to_owned()),
        ] {
            let clean_client = DaemonClient::new("/tmp/sahasrad.sock").with_bearer_token(blank);
            let clean_rendered = format!("{clean_client:?}");
            assert!(
                clean_rendered.contains("bearer_token: None"),
                "expected None in `{clean_rendered}`"
            );
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, Option<String>) {
        use tokio::io::AsyncReadExt as _;

        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0_u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF while reading HTTP headers");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_text.lines();
        let request_line = lines.next().unwrap_or_default().trim_end().to_owned();
        let mut auth_header = None;
        let mut content_length = 0usize;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                let name_lower = name.trim().to_ascii_lowercase();
                if name_lower == "authorization" {
                    auth_header = Some(val.trim().to_owned());
                } else if name_lower == "content-length" {
                    content_length = val.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }

        let already_read_body = buf.len().saturating_sub(header_end);
        let mut remaining = content_length.saturating_sub(already_read_body);
        while remaining > 0 {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF while reading HTTP body");
            remaining = remaining.saturating_sub(n);
        }

        (request_line, auth_header)
    }

    fn mock_bearer_bodies() -> Vec<String> {
        let health_json = serde_json::to_string(&ApiEnvelope::ok(HealthResponse {
            status: "ok".to_owned(),
            version: "1.3.0".to_owned(),
            uptime_secs: 10,
            active_hands: 0,
            total_rss_mb: 0,
            max_ram_mb: 2048,
            edition: Edition::Team,
            socket_path: "tcp".to_owned(),
            pid: 42,
            driver: None,
        }))
        .unwrap();
        let status_json = serde_json::to_string(&ApiEnvelope::ok(RbacStatusResponse {
            enabled: true,
            mode: "enforced".to_owned(),
            token_count: 1,
            current_principal: "ci-bot".to_owned(),
            current_roles: vec!["admin".to_owned()],
        }))
        .unwrap();
        let mint_json = serde_json::to_string(&ApiEnvelope::ok(MintTokenResponse {
            token_id: "tok-7".to_owned(),
            principal: "ci-bot".to_owned(),
            role: RbacRole::Admin,
            token: "shs_minted".to_owned(),
            created_at: "2026-12-05T00:00:00Z".to_owned(),
            expires_at: None,
        }))
        .unwrap();
        let revoke_json = serde_json::to_string(&ApiEnvelope::ok(RevokeTokenResponse {
            token_id: "tok-7".to_owned(),
            revoked: true,
        }))
        .unwrap();
        vec![
            health_json.clone(),
            status_json,
            mint_json,
            revoke_json,
            health_json,
        ]
    }

    async fn spawn_mock_bearer_server() -> (
        SocketAddr,
        tokio::task::JoinHandle<Vec<(String, Option<String>)>>,
    ) {
        use tokio::io::AsyncWriteExt as _;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut recorded = Vec::new();
            for body in mock_bearer_bodies() {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (req_line, auth) = read_http_request(&mut sock).await;
                recorded.push((req_line, auth));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
                sock.shutdown().await.unwrap();
            }
            recorded
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn bearer_token_auth_headers_and_revoke_token_over_tcp() {
        let (addr, server) = spawn_mock_bearer_server().await;
        let endpoint = PathBuf::from(format!("http://{addr}"));

        // 1. GET /v1/health with raw token
        let c1 = DaemonClient::new(&endpoint).with_bearer_token(Some("shs_tok_123".to_owned()));
        let health = c1.health().await.unwrap();
        assert_eq!(health.status, "ok");

        // 2. GET /v1/rbac/status with accidental leading "Bearer " prefix
        let c2 =
            DaemonClient::new(&endpoint).with_bearer_token(Some("Bearer shs_tok_123".to_owned()));
        let rbac = c2.get_rbac_status().await.unwrap();
        assert_eq!(rbac.current_principal, "ci-bot");

        // 3. POST /v1/rbac/tokens with lowercase "bearer  " prefix
        let c3 =
            DaemonClient::new(&endpoint).with_bearer_token(Some("bearer  shs_tok_123".to_owned()));
        let minted = c3
            .mint_rbac_token(&MintTokenRequest {
                principal: "ci-bot".to_owned(),
                role: RbacRole::Admin,
                allowed_enclaves: Vec::new(),
                ttl_secs: None,
            })
            .await
            .unwrap();
        assert_eq!(minted.token_id, "tok-7");

        // 4. DELETE /v1/rbac/tokens/tok-7
        let revoked = c1.revoke_rbac_token("tok-7").await.unwrap();
        assert_eq!(
            revoked,
            RevokeTokenResponse {
                token_id: "tok-7".to_owned(),
                revoked: true,
            }
        );

        // 5. Blank token sends no Authorization header
        let c5 = DaemonClient::new(&endpoint).with_bearer_token(Some("   \t ".to_owned()));
        let _ = c5.health().await.unwrap();

        let captured = server.await.unwrap();
        assert_eq!(
            captured,
            vec![
                (
                    "GET /v1/health HTTP/1.1".to_owned(),
                    Some("Bearer shs_tok_123".to_owned()),
                ),
                (
                    "GET /v1/rbac/status HTTP/1.1".to_owned(),
                    Some("Bearer shs_tok_123".to_owned()),
                ),
                (
                    "POST /v1/rbac/tokens HTTP/1.1".to_owned(),
                    Some("Bearer shs_tok_123".to_owned()),
                ),
                (
                    "DELETE /v1/rbac/tokens/tok-7 HTTP/1.1".to_owned(),
                    Some("Bearer shs_tok_123".to_owned()),
                ),
                ("GET /v1/health HTTP/1.1".to_owned(), None),
            ]
        );

        // Control characters / newlines in token fail cleanly without panicking.
        for bad_tok in ["shs_bad\r\nX-Injected: 1", "shs_bad\n"] {
            let bad_client =
                DaemonClient::new(&endpoint).with_bearer_token(Some(bad_tok.to_owned()));
            let err = bad_client.health().await.unwrap_err();
            assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
        }

        // Invalid token_id path segment fails cleanly before HTTP I/O.
        let bad_revoke = c1.revoke_rbac_token("../tok-7").await.unwrap_err();
        assert_eq!(bad_revoke.exit_code(), EXIT_USAGE_OR_CONFIG);
    }

    #[test]
    fn console_and_network_log_paths_validate_hand_and_encode_query() {
        assert_eq!(
            console_logs_path("h1", &ConsoleQuery::default()).unwrap(),
            "/v1/hands/h1/console"
        );
        assert_eq!(
            console_logs_path(
                "h1",
                &ConsoleQuery {
                    level: Some("error".to_owned()),
                    limit: Some(25),
                    clear: true,
                }
            )
            .unwrap(),
            "/v1/hands/h1/console?level=error&limit=25&clear=true"
        );
        assert_eq!(
            console_logs_path("../h1", &ConsoleQuery::default())
                .unwrap_err()
                .exit_code(),
            EXIT_USAGE_OR_CONFIG
        );

        assert_eq!(
            network_logs_path("h2", &NetworkQuery::default()).unwrap(),
            "/v1/hands/h2/network"
        );
        assert_eq!(
            network_logs_path(
                "h2",
                &NetworkQuery {
                    status_min: Some(400),
                    url_contains: Some("/api/v1/cart?id=1".to_owned()),
                    failed_only: true,
                    limit: Some(50),
                    clear: true,
                }
            )
            .unwrap(),
            "/v1/hands/h2/network?status_min=400&url_contains=%2Fapi%2Fv1%2Fcart%3Fid%3D1&failed_only=true&limit=50&clear=true"
        );
        assert_eq!(
            network_logs_path("bad/id", &NetworkQuery::default())
                .unwrap_err()
                .exit_code(),
            EXIT_USAGE_OR_CONFIG
        );
    }

    #[tokio::test]
    async fn all_hand_route_methods_reject_invalid_hand_path_segments_before_io() {
        let client = DaemonClient::new("/tmp/sahasra-nonexistent-validation-check.sock");
        let snap_req = SnapshotRequest::default();
        let act_req = ActRequest {
            actions: Vec::new(),
        };
        let takeover_req = TakeoverRequest { reason: None };
        let resume_req = ResumeRequest::default();
        let migrate_req = MigrateHandRequest {
            target_mode: EngineMode::Eco,
            target_engine: None,
            reason: None,
        };

        for bad_hand in ["", "   ", ".", "..", "../h1", "h1/act", "h1\\act", "h1\n"] {
            assert_eq!(
                client.get_hand(bad_hand).await.unwrap_err().exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client.delete_hand(bad_hand).await.unwrap_err().exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .snapshot_hand(bad_hand, &snap_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .act_hand(bad_hand, &act_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .batch_hand(bad_hand, &act_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .takeover_hand(bad_hand, &takeover_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .resume_hand(bad_hand, &resume_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .hibernate_hand(bad_hand)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .hibernate_hand_with_reason(bad_hand, Some("idle"))
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
            assert_eq!(
                client
                    .migrate_hand(bad_hand, &migrate_req)
                    .await
                    .unwrap_err()
                    .exit_code(),
                EXIT_USAGE_OR_CONFIG
            );
        }
    }

    #[test]
    fn dag_run_summary_deserializes_optional_enclaves_scope() {
        let with_enclaves: DagRunSummary = serde_json::from_str(
            r#"{
                "run_id": "dag-1",
                "workflow_name": "wf",
                "state": "paused_for_approval",
                "enclaves": ["work", "staging"],
                "pending_gates": ["g1"],
                "completed_nodes": 1,
                "total_nodes": 2,
                "nodes": []
            }"#,
        )
        .unwrap();
        assert_eq!(with_enclaves.enclaves, vec!["work", "staging"]);

        let legacy: DagRunSummary = serde_json::from_str(
            r#"{
                "run_id": "dag-2",
                "workflow_name": "wf",
                "state": "completed"
            }"#,
        )
        .unwrap();
        assert!(legacy.enclaves.is_empty());
    }
}
