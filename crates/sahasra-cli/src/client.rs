//! Async HTTP/1.1 client over Unix Domain Socket (`sahasrad.sock`) using `hyper` + `tokio`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use http_body_util::{BodyExt as _, Full};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use sahasra_core::{
    ActRequest, ActResponse, ApiEnvelope, CreateHandRequest, EnclaveConfig, EnclavePolicyMode,
    HandSummary, HealthResponse, IsolationLevel, SnapshotRequest, SnapshotResponse,
    SwarmRunRequest, SwarmRunStatus, TakeoverRequest,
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
        let path = format!("/v1/hands/{}/hibernate", encode_uri_component(hand));
        self.post(&path, &serde_json::json!({})).await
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
    status: hyper::StatusCode,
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
