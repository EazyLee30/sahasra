//! Async HTTP/1.1 client over Unix Domain Socket (`sahasrad.sock`) using `hyper` + `tokio`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ActRequest, ActResponse, ApiEnvelope, ApiErrorBody, CreateHandRequest, EnclaveConfig,
    EnclavePolicyMode, EngineMode, ErrorCode, HandSummary, HealthResponse, IsolationLevel,
    SnapshotRequest, SnapshotResponse, SwarmRunRequest, SwarmRunStatus, TakeoverRequest,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::net::UnixStream;

use crate::error::CliError;

const HEADER_SAHASRA_CLIENT: HeaderName = HeaderName::from_static("x-sahasra-client");
const HEADER_SAHASRA_CALLER: HeaderName = HeaderName::from_static("x-sahasra-caller");

const fn default_true() -> bool {
    true
}

/// Request payload for `POST /v1/daemon/shutdown`.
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
    pub target_engine: Option<String>,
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
            MigrateWireResponse::Rich(resp) => *resp,
            MigrateWireResponse::Summary(hand) => Self {
                hand_id: hand.hand_id.as_str().to_owned(),
                from_mode: None,
                to_mode: hand.engine_mode,
                target_engine: Some(hand.engine.as_str().to_owned()),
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
    pub pending_gates: Vec<String>,
    #[serde(default)]
    pub completed_nodes: usize,
    #[serde(default)]
    pub total_nodes: usize,
    #[serde(default)]
    pub nodes: Vec<DagNodeSummary>,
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

/// Async HTTP/1.1 client talking to `sahasrad` over a local Unix Domain Socket.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    socket_path: PathBuf,
    client_name: Option<String>,
    caller_source: Option<String>,
}

impl DaemonClient {
    /// Creates a new [`DaemonClient`] targeting the given UDS socket path.
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            client_name: None,
            caller_source: None,
        }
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

    /// Returns the configured Unix Domain Socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// `GET /v1/health`
    pub async fn health(&self) -> Result<HealthResponse, CliError> {
        self.get("/v1/health").await
    }

    /// `POST /v1/daemon/shutdown`
    pub async fn shutdown(&self, force: bool) -> Result<serde_json::Value, CliError> {
        self.post("/v1/daemon/shutdown", &ShutdownRequest { force })
            .await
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

    /// `POST /v1/hands`
    pub async fn create_hand(&self, req: &CreateHandRequest) -> Result<HandSummary, CliError> {
        self.post("/v1/hands", req).await
    }

    /// `GET /v1/hands/{id}`
    pub async fn get_hand(&self, hand: &str) -> Result<HandSummary, CliError> {
        let path = format!("/v1/hands/{}", encode_uri_component(hand));
        self.get(&path).await
    }

    /// `DELETE /v1/hands/{id}`
    pub async fn delete_hand(&self, hand: &str) -> Result<HandSummary, CliError> {
        let path = format!("/v1/hands/{}", encode_uri_component(hand));
        self.request::<(), HandSummary>(Method::DELETE, &path, None)
            .await
    }

    /// `POST /v1/hands/{id}/snapshot`
    pub async fn snapshot_hand(
        &self,
        hand: &str,
        req: &SnapshotRequest,
    ) -> Result<SnapshotResponse, CliError> {
        let path = format!("/v1/hands/{}/snapshot", encode_uri_component(hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/act`
    pub async fn act_hand(&self, hand: &str, req: &ActRequest) -> Result<ActResponse, CliError> {
        let path = format!("/v1/hands/{}/act", encode_uri_component(hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/batch`
    pub async fn batch_hand(&self, hand: &str, req: &ActRequest) -> Result<ActResponse, CliError> {
        let path = format!("/v1/hands/{}/batch", encode_uri_component(hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/takeover`
    pub async fn takeover_hand(
        &self,
        hand: &str,
        req: &TakeoverRequest,
    ) -> Result<HandSummary, CliError> {
        let path = format!("/v1/hands/{}/takeover", encode_uri_component(hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/resume`
    pub async fn resume_hand(
        &self,
        hand: &str,
        req: &ResumeRequest,
    ) -> Result<HandSummary, CliError> {
        let path = format!("/v1/hands/{}/resume", encode_uri_component(hand));
        self.post(&path, req).await
    }

    /// `POST /v1/hands/{id}/hibernate`
    pub async fn hibernate_hand(&self, hand: &str) -> Result<HandSummary, CliError> {
        self.hibernate_hand_with_reason(hand, None).await
    }

    /// `POST /v1/hands/{id}/hibernate` with an optional hibernation reason.
    pub async fn hibernate_hand_with_reason(
        &self,
        hand: &str,
        reason: Option<&str>,
    ) -> Result<HandSummary, CliError> {
        let path = format!("/v1/hands/{}/hibernate", encode_uri_component(hand));
        let req = HibernateHandRequest {
            reason: reason.map(ToOwned::to_owned),
        };
        self.post(&path, &req).await
    }

    /// `POST /v1/hands/{id}/migrate`
    pub async fn migrate_hand(
        &self,
        hand: &str,
        req: &MigrateHandRequest,
    ) -> Result<MigrateHandResponse, CliError> {
        let path = format!("/v1/hands/{}/migrate", encode_uri_component(hand));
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

        let request = builder
            .body(Full::new(Bytes::from(payload_bytes)))
            .map_err(|err| CliError::Runtime(format!("failed to construct HTTP request: {err}")))?;

        let stream = UnixStream::connect(&self.socket_path)
            .await
            .map_err(|err| CliError::DaemonUnreachable {
                socket: self.socket_path.clone(),
                message: err.to_string(),
            })?;

        let io = TokioIo::new(stream);
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(io)
                .await
                .map_err(|err| CliError::DaemonUnreachable {
                    socket: self.socket_path.clone(),
                    message: format!("HTTP/1.1 handshake failed: {err}"),
                })?;

        let conn_task = tokio::spawn(async move {
            if let Err(err) = conn.await {
                tracing::debug!("UDS HTTP/1.1 connection driver ended: {err}");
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
    use sahasra_core::{BrowserEngine, HandId, HandKind, HandState, InteractionMode};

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
                "state": "completed"
            }"#,
        )
        .unwrap();
        assert_eq!(plain.state_label(), "completed");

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
}
