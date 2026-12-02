//! Enclave-governed external MCP server bridge Hand (`HandKind::Mcp`).
//!
//! Provides a JSON-RPC 2.0 `stdio` transport ([`StdioMcpTransport`]) with strictly bounded
//! newline-delimited framing ([`MAX_MCP_LINE_BYTES`]) and per-request deadlines, a deterministic
//! in-memory transport ([`MockMcpTransport`]) for testing, and [`McpHand`] enforcing Enclave
//! policy boundaries and fail-closed tool allowlists before dispatching requests.

use std::collections::BTreeMap;
use std::fmt;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use sahasra_core::{EnclaveConfig, EnclavePolicyMode, HandId, SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as TokioMutex;
use tokio::time::{Instant as TokioInstant, timeout_at};
use tracing::debug;

/// Default timeout in milliseconds for a single MCP JSON-RPC request/response round-trip.
pub const DEFAULT_MCP_REQUEST_TIMEOUT_MS: u64 = 15_000;

/// Maximum permitted byte length of a single newline-delimited JSON-RPC frame read from an MCP
/// server (`1 MiB`).
pub const MAX_MCP_LINE_BYTES: usize = 1024 * 1024;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

const fn default_mcp_request_timeout_ms() -> u64 {
    DEFAULT_MCP_REQUEST_TIMEOUT_MS
}

/// Declarative configuration for spawning an Enclave-governed external `stdio` MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Executable path or command name to launch.
    pub command: String,
    /// Optional command-line arguments passed to the MCP server executable.
    #[serde(default)]
    pub args: Vec<String>,
    /// Additional environment variables injected into the MCP server process.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Target Enclave name governing this MCP server Hand.
    pub enclave: String,
    /// Per-request JSON-RPC timeout in milliseconds.
    #[serde(default = "default_mcp_request_timeout_ms")]
    pub request_timeout_ms: u64,
    /// Optional fail-closed tool allowlist; when empty, all server-advertised tools are allowed.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

/// Metadata describing a single tool advertised by an external MCP server via `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolInfo {
    /// Unique tool name within the MCP server namespace.
    pub name: String,
    /// Optional human-readable description of the tool's purpose.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema describing the tool's expected input arguments.
    #[serde(default, alias = "inputSchema")]
    pub input_schema: serde_json::Value,
}

/// Structured outcome returned by [`McpHand::call_tool`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolCallResult {
    /// Identifier of the [`McpHand`] that executed the tool call.
    pub hand_id: HandId,
    /// Name of the invoked MCP tool.
    pub tool_name: String,
    /// `true` when the MCP server reported an application-level tool error (`isError: true`).
    pub is_error: bool,
    /// Raw MCP `content` payload returned by the server.
    pub content: serde_json::Value,
    /// Measured wall-clock execution latency in milliseconds.
    pub latency_ms: u64,
}

/// Asynchronous JSON-RPC 2.0 transport connecting an [`McpHand`] to an external MCP server.
#[async_trait]
pub trait McpTransport: Send + Sync + fmt::Debug {
    /// Sends a single JSON-RPC 2.0 request and returns its parsed `"result"` payload.
    async fn send_request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> SahasraResult<serde_json::Value>;
}

struct StdioIoState {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// Real subprocess `stdio` JSON-RPC 2.0 transport implementing [`McpTransport`].
///
/// Spawns a child process with `kill_on_drop(true)`, sends newline-delimited JSON-RPC 2.0
/// requests over `stdin`, and reads `stdout` frames with a strictly bounded reader capped at
/// [`MAX_MCP_LINE_BYTES`] under per-request timeouts.
pub struct StdioMcpTransport {
    command: String,
    request_timeout: Duration,
    max_line_bytes: usize,
    next_id: AtomicU64,
    io: TokioMutex<StdioIoState>,
}

impl fmt::Debug for StdioMcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdioMcpTransport")
            .field("command", &self.command)
            .field("request_timeout", &self.request_timeout)
            .field("max_line_bytes", &self.max_line_bytes)
            .field("next_id", &self.next_id.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl StdioMcpTransport {
    /// Validates `config` and spawns the configured external MCP server over piped `stdin`/`stdout`.
    pub fn spawn(config: &McpServerConfig) -> SahasraResult<Self> {
        let command = config.command.trim();
        if command.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "MCP server command must not be empty".to_owned(),
            ));
        }
        if config.request_timeout_ms == 0 {
            return Err(SahasraError::InvalidConfig(
                "MCP server request_timeout_ms must be greater than 0".to_owned(),
            ));
        }

        let mut cmd = Command::new(command);
        cmd.args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            SahasraError::ProtocolError(format!("failed to spawn MCP server `{command}`: {err}"))
        })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            SahasraError::Internal(format!(
                "spawned MCP server `{command}` without piped stdin"
            ))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            SahasraError::Internal(format!(
                "spawned MCP server `{command}` without piped stdout"
            ))
        })?;

        Ok(Self {
            command: command.to_owned(),
            request_timeout: Duration::from_millis(config.request_timeout_ms),
            max_line_bytes: MAX_MCP_LINE_BYTES,
            next_id: AtomicU64::new(1),
            io: TokioMutex::new(StdioIoState {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            }),
        })
    }
}

#[async_trait]
impl McpTransport for StdioMcpTransport {
    async fn send_request(&self, method: &str, params: Value) -> SahasraResult<Value> {
        let deadline = TokioInstant::now() + self.request_timeout;
        let timeout_ms = self.request_timeout.as_millis();

        let mut io = timeout_at(deadline, self.io.lock()).await.map_err(|_| {
            SahasraError::ProtocolError(format!(
                "timed out acquiring MCP transport lock for `{method}` after {timeout_ms} ms"
            ))
        })?;

        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params,
        });
        let mut encoded = serde_json::to_string(&frame).map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed to serialize MCP request `{method}`: {err}"
            ))
        })?;
        encoded.push('\n');

        timeout_at(deadline, async {
            io.stdin.write_all(encoded.as_bytes()).await?;
            io.stdin.flush().await
        })
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!(
                "timed out writing MCP request `{method}` (id={request_id}) after {timeout_ms} ms"
            ))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed writing MCP request `{method}` to `{}` stdin: {err}",
                self.command
            ))
        })?;

        loop {
            let maybe_line = timeout_at(
                deadline,
                read_bounded_line(&mut io.stdout, self.max_line_bytes),
            )
            .await
            .map_err(|_| {
                SahasraError::ProtocolError(format!(
                    "timed out waiting for MCP response to `{method}` (id={request_id}) after {timeout_ms} ms"
                ))
            })??;

            let Some(line) = maybe_line else {
                let exit_detail = match io.child.try_wait() {
                    Ok(Some(status)) => format!(" (process exited with {status})"),
                    Ok(None) | Err(_) => String::new(),
                };
                return Err(SahasraError::ProtocolError(format!(
                    "MCP server `{}` closed stdout before replying to `{method}` (id={request_id}){exit_detail}",
                    self.command
                )));
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            match parse_response_frame(&self.command, method, request_id, trimmed)? {
                FrameDispatch::Ignore => {}
                FrameDispatch::Result(value) => return Ok(value),
            }
        }
    }
}

enum FrameDispatch {
    Ignore,
    Result(Value),
}

fn parse_response_frame(
    command: &str,
    method: &str,
    expected_id: u64,
    trimmed_line: &str,
) -> SahasraResult<FrameDispatch> {
    let message: Value = serde_json::from_str(trimmed_line).map_err(|err| {
        SahasraError::ProtocolError(format!(
            "failed to parse MCP JSON-RPC frame from `{command}`: {err}"
        ))
    })?;

    if !message.is_object() {
        return Err(SahasraError::ProtocolError(format!(
            "MCP server `{command}` returned non-object JSON-RPC frame"
        )));
    }

    let Some(raw_id) = message.get("id") else {
        debug!(command, method, "ignoring JSON-RPC notification without id");
        return Ok(FrameDispatch::Ignore);
    };

    if raw_id.is_null() {
        if let Some(error_obj) = message.get("error").filter(|value| !value.is_null()) {
            return Err(format_jsonrpc_error(method, error_obj));
        }
        debug!(command, method, "ignoring JSON-RPC message with null id");
        return Ok(FrameDispatch::Ignore);
    }

    if raw_id.as_u64() != Some(expected_id) {
        debug!(
            command,
            method,
            expected_id,
            received_id = %raw_id,
            "ignoring JSON-RPC frame with non-matching id"
        );
        return Ok(FrameDispatch::Ignore);
    }

    if let Some(error_obj) = message.get("error").filter(|value| !value.is_null()) {
        return Err(format_jsonrpc_error(method, error_obj));
    }

    Ok(FrameDispatch::Result(
        message.get("result").cloned().unwrap_or(Value::Null),
    ))
}

fn format_jsonrpc_error(method: &str, error_obj: &Value) -> SahasraError {
    let code = error_obj.get("code").and_then(Value::as_i64);
    let message = error_obj
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown JSON-RPC error");
    match code {
        Some(code) => SahasraError::ProtocolError(format!(
            "MCP method `{method}` failed with JSON-RPC error {code}: {message}"
        )),
        None => SahasraError::ProtocolError(format!(
            "MCP method `{method}` failed with JSON-RPC error: {message}"
        )),
    }
}

/// Reads a single newline-delimited UTF-8 line without ever buffering more than `max_bytes`.
async fn read_bounded_line<R>(reader: &mut R, max_bytes: usize) -> SahasraResult<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(|err| {
            SahasraError::ProtocolError(format!("failed reading MCP stdout: {err}"))
        })?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        if let Some(newline_pos) = available.iter().position(|&byte| byte == b'\n') {
            let chunk_len = newline_pos + 1;
            if buf.len().saturating_add(chunk_len) > max_bytes {
                reader.consume(chunk_len);
                return Err(SahasraError::ProtocolError(format!(
                    "MCP response line exceeded maximum limit of {max_bytes} bytes"
                )));
            }
            buf.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            break;
        }

        let available_len = available.len();
        if buf.len().saturating_add(available_len) > max_bytes {
            reader.consume(available_len);
            return Err(SahasraError::ProtocolError(format!(
                "MCP response line exceeded maximum limit of {max_bytes} bytes"
            )));
        }
        buf.extend_from_slice(available);
        reader.consume(available_len);
    }

    if buf.ends_with(b"\n") {
        buf.pop();
        if buf.ends_with(b"\r") {
            buf.pop();
        }
    }

    String::from_utf8(buf).map(Some).map_err(|err| {
        SahasraError::ProtocolError(format!("MCP response line is not valid UTF-8: {err}"))
    })
}

#[derive(Debug, Clone)]
struct MockToolOutcome {
    is_error: bool,
    content: Value,
}

#[derive(Debug)]
struct MockMcpState {
    server_name: String,
    tools: Vec<McpToolInfo>,
    tool_responses: BTreeMap<String, MockToolOutcome>,
    tool_errors: BTreeMap<String, String>,
    method_errors: BTreeMap<String, String>,
    recorded_requests: Vec<(String, Value)>,
}

impl Default for MockMcpState {
    fn default() -> Self {
        Self {
            server_name: "mock-mcp-server".to_owned(),
            tools: Vec::new(),
            tool_responses: BTreeMap::new(),
            tool_errors: BTreeMap::new(),
            method_errors: BTreeMap::new(),
            recorded_requests: Vec::new(),
        }
    }
}

/// Deterministic in-memory [`McpTransport`] implementation for unit and integration tests.
#[derive(Debug, Default)]
pub struct MockMcpTransport {
    state: StdMutex<MockMcpState>,
}

impl MockMcpTransport {
    /// Creates an empty [`MockMcpTransport`] with no pre-registered tools or fault injections.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder-style helper populating the advertised tool catalog returned by `tools/list`.
    pub fn with_tools(self, tools: impl IntoIterator<Item = McpToolInfo>) -> Self {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.tools = tools.into_iter().collect();
        }
        self
    }

    /// Registers or replaces a single tool in the `tools/list` catalog.
    pub fn add_tool(&self, tool: McpToolInfo) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = state.tools.iter_mut().find(|item| item.name == tool.name) {
            *existing = tool;
        } else {
            state.tools.push(tool);
        }
    }

    /// Configures a deterministic `tools/call` response for `name`.
    pub fn set_tool_response(&self, name: impl Into<String>, is_error: bool, content: Value) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .tool_responses
            .insert(name.into(), MockToolOutcome { is_error, content });
    }

    /// Injects a JSON-RPC protocol error (`SahasraError::ProtocolError`) whenever `method` is sent.
    pub fn set_method_error(&self, method: impl Into<String>, message: impl Into<String>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.method_errors.insert(method.into(), message.into());
    }

    /// Injects a JSON-RPC protocol error (`SahasraError::ProtocolError`) for `tools/call` targeting
    /// `tool_name`.
    pub fn set_tool_error(&self, tool_name: impl Into<String>, message: impl Into<String>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.tool_errors.insert(tool_name.into(), message.into());
    }

    /// Returns an ordered snapshot of every `(method, params)` request received by this transport.
    pub fn recorded_requests(&self) -> Vec<(String, Value)> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_requests
            .clone()
    }

    /// Clears the recorded request log.
    pub fn clear_recorded_requests(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_requests
            .clear();
    }

    fn handle_request_sync(&self, method: &str, params: &Value) -> SahasraResult<Value> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .recorded_requests
            .push((method.to_owned(), params.clone()));

        if let Some(message) = state.method_errors.get(method) {
            return Err(SahasraError::ProtocolError(format!(
                "MCP method `{method}` failed with JSON-RPC error: {message}"
            )));
        }

        match method {
            "initialize" => Ok(json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {
                        "listChanged": false,
                    },
                },
                "serverInfo": {
                    "name": state.server_name,
                    "version": env!("CARGO_PKG_VERSION"),
                },
            })),
            "tools/list" => {
                let tools: Vec<Value> = state
                    .tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "name": tool.name,
                            "description": tool.description,
                            "inputSchema": tool.input_schema,
                        })
                    })
                    .collect();
                Ok(json!({ "tools": tools }))
            }
            "tools/call" => {
                let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                    return Err(SahasraError::ProtocolError(
                        "MCP `tools/call` request is missing string `params.name`".to_owned(),
                    ));
                };

                if let Some(message) = state.tool_errors.get(tool_name) {
                    return Err(SahasraError::ProtocolError(format!(
                        "MCP tool `{tool_name}` failed with JSON-RPC error: {message}"
                    )));
                }

                if let Some(outcome) = state.tool_responses.get(tool_name) {
                    return Ok(json!({
                        "isError": outcome.is_error,
                        "content": outcome.content,
                    }));
                }

                if state.tools.iter().any(|tool| tool.name == tool_name) {
                    let arguments = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let echo_text = serde_json::to_string(&json!({
                        "tool": tool_name,
                        "arguments": arguments,
                    }))
                    .unwrap_or_else(|_| "{}".to_owned());
                    return Ok(json!({
                        "isError": false,
                        "content": [{
                            "type": "text",
                            "text": echo_text,
                        }],
                    }));
                }

                Err(SahasraError::ProtocolError(format!(
                    "unknown MCP tool `{tool_name}`"
                )))
            }
            other => Err(SahasraError::ProtocolError(format!(
                "unsupported mock MCP method `{other}`"
            ))),
        }
    }
}

#[async_trait]
impl McpTransport for MockMcpTransport {
    async fn send_request(&self, method: &str, params: Value) -> SahasraResult<Value> {
        self.handle_request_sync(method, &params)
    }
}

/// Enclave-governed MCP bridge Hand mediating `initialize`, `tools/list`, and `tools/call`
/// against an external MCP server over [`McpTransport`].
#[derive(Debug, Clone)]
pub struct McpHand {
    hand_id: HandId,
    enclave: EnclaveConfig,
    allowed_tools: Vec<String>,
    transport: Arc<dyn McpTransport>,
}

impl McpHand {
    /// Creates an [`McpHand`] backed by an arbitrary [`McpTransport`] implementation.
    pub fn new(
        hand_id: HandId,
        enclave: EnclaveConfig,
        allowed_tools: Vec<String>,
        transport: Arc<dyn McpTransport>,
    ) -> Self {
        Self {
            hand_id,
            enclave,
            allowed_tools,
            transport,
        }
    }

    /// Spawns a [`StdioMcpTransport`] from `config` and wraps it in a new [`McpHand`].
    ///
    /// Rejects `human_only` Enclaves before spawning any child process.
    pub fn from_stdio_config(
        hand_id: HandId,
        enclave: EnclaveConfig,
        config: &McpServerConfig,
    ) -> SahasraResult<Self> {
        if enclave.policy.mode == EnclavePolicyMode::HumanOnly {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{}` is in `human_only` mode and forbids spawning MCP Hand `{hand_id}`",
                enclave.enclave.name
            )));
        }
        let transport = StdioMcpTransport::spawn(config)?;
        Ok(Self::new(
            hand_id,
            enclave,
            config.allowed_tools.clone(),
            Arc::new(transport),
        ))
    }

    /// Returns this Hand's canonical [`HandId`].
    pub const fn hand_id(&self) -> &HandId {
        &self.hand_id
    }

    /// Returns the governing [`EnclaveConfig`] attached to this Hand.
    pub const fn enclave(&self) -> &EnclaveConfig {
        &self.enclave
    }

    /// Returns the configured fail-closed tool allowlist (empty means all tools permitted).
    pub fn allowed_tools(&self) -> &[String] {
        &self.allowed_tools
    }

    /// Returns `true` when `tool_name` is permitted by this Hand's allowlist.
    ///
    /// Empty `allowed_tools` allows all non-empty tool names; non-empty `allowed_tools` is
    /// strictly fail-closed.
    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        if tool_name.trim().is_empty() {
            return false;
        }
        self.allowed_tools.is_empty()
            || self
                .allowed_tools
                .iter()
                .any(|allowed| allowed == tool_name)
    }

    fn ensure_enclave_allows_mcp(&self) -> SahasraResult<()> {
        if self.enclave.policy.mode == EnclavePolicyMode::HumanOnly {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{}` is in `human_only` mode and forbids MCP Hand `{}` operations",
                self.enclave.enclave.name, self.hand_id
            )));
        }
        Ok(())
    }

    /// Executes the MCP `initialize` handshake and returns the server's negotiated result payload.
    pub async fn initialize(&self) -> SahasraResult<Value> {
        self.ensure_enclave_allows_mcp()?;
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "sahasra-runtime",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        self.transport.send_request("initialize", params).await
    }

    /// Lists tools advertised by the external MCP server, filtered by [`Self::is_tool_allowed`]
    /// when a non-empty allowlist is configured.
    pub async fn list_tools(&self) -> SahasraResult<Vec<McpToolInfo>> {
        self.ensure_enclave_allows_mcp()?;
        let result = self.transport.send_request("tools/list", json!({})).await?;
        let tools_value = result.get("tools").ok_or_else(|| {
            SahasraError::ProtocolError(
                "MCP `tools/list` response is missing `tools` array".to_owned(),
            )
        })?;
        let tools: Vec<McpToolInfo> =
            serde_json::from_value(tools_value.clone()).map_err(|err| {
                SahasraError::ProtocolError(format!(
                    "failed to parse MCP `tools/list` response `tools` array: {err}"
                ))
            })?;
        if self.allowed_tools.is_empty() {
            return Ok(tools);
        }
        Ok(tools
            .into_iter()
            .filter(|tool| self.is_tool_allowed(&tool.name))
            .collect())
    }

    /// Invokes a named MCP tool with JSON `arguments`, enforcing non-empty tool names, Enclave
    /// policy mode, and fail-closed allowlist rules before touching the transport.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> SahasraResult<McpToolCallResult> {
        self.ensure_enclave_allows_mcp()?;
        if name.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "MCP tool name must not be empty".to_owned(),
            ));
        }
        if !self.is_tool_allowed(name) {
            return Err(SahasraError::PolicyDenied(format!(
                "MCP tool `{name}` is not permitted by allowlist for Hand `{}` in enclave `{}`",
                self.hand_id, self.enclave.enclave.name
            )));
        }

        let started = Instant::now();
        let result = self
            .transport
            .send_request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments,
                }),
            )
            .await?;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let is_error = result
            .get("isError")
            .or_else(|| result.get("is_error"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let content = result.get("content").cloned().unwrap_or(Value::Null);

        Ok(McpToolCallResult {
            hand_id: self.hand_id.clone(),
            tool_name: name.to_owned(),
            is_error,
            content,
            latency_ms,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_tools() -> Vec<McpToolInfo> {
        vec![
            McpToolInfo {
                name: "search_docs".to_owned(),
                description: Some("Search indexed documentation".to_owned()),
                input_schema: json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"],
                }),
            },
            McpToolInfo {
                name: "delete_records".to_owned(),
                description: Some("Destructive deletion tool".to_owned()),
                input_schema: json!({
                    "type": "object",
                    "properties": { "id": { "type": "string" } },
                }),
            },
        ]
    }

    #[test]
    fn dto_serde_round_trips_and_defaults() {
        let minimal_cfg: McpServerConfig = serde_json::from_value(json!({
            "command": "mcp-server",
            "enclave": "work",
        }))
        .unwrap();
        assert_eq!(minimal_cfg.command, "mcp-server");
        assert!(minimal_cfg.args.is_empty());
        assert!(minimal_cfg.env.is_empty());
        assert_eq!(minimal_cfg.enclave, "work");
        assert_eq!(
            minimal_cfg.request_timeout_ms,
            DEFAULT_MCP_REQUEST_TIMEOUT_MS
        );
        assert!(minimal_cfg.allowed_tools.is_empty());

        let tool_from_camel: McpToolInfo = serde_json::from_value(json!({
            "name": "ping",
            "description": "Health check",
            "inputSchema": { "type": "object" },
        }))
        .unwrap();
        assert_eq!(tool_from_camel.name, "ping");
        assert_eq!(tool_from_camel.input_schema, json!({ "type": "object" }));

        let serialized_tool = serde_json::to_string(&tool_from_camel).unwrap();
        let reparsed_tool: McpToolInfo = serde_json::from_str(&serialized_tool).unwrap();
        assert_eq!(reparsed_tool, tool_from_camel);

        let result = McpToolCallResult {
            hand_id: HandId::new("h-mcp-1"),
            tool_name: "ping".to_owned(),
            is_error: false,
            content: json!([{ "type": "text", "text": "pong" }]),
            latency_ms: 12,
        };
        let raw_result = serde_json::to_string(&result).unwrap();
        let parsed_result: McpToolCallResult = serde_json::from_str(&raw_result).unwrap();
        assert_eq!(parsed_result, result);
    }

    #[tokio::test]
    async fn mock_transport_initialize_and_list_tools_all_vs_filtered() {
        let mock = Arc::new(MockMcpTransport::new().with_tools(sample_tools()));
        let enclave = EnclaveConfig::default_for("mcp-dev");

        let unrestricted = McpHand::new(
            HandId::new("h-mcp-all"),
            enclave.clone(),
            Vec::new(),
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );
        assert_eq!(unrestricted.hand_id().as_str(), "h-mcp-all");
        assert_eq!(unrestricted.enclave().enclave.name, "mcp-dev");
        assert!(unrestricted.allowed_tools().is_empty());
        assert!(unrestricted.is_tool_allowed("search_docs"));
        assert!(unrestricted.is_tool_allowed("delete_records"));
        assert!(!unrestricted.is_tool_allowed("   "));

        let init = unrestricted.initialize().await.unwrap();
        assert_eq!(init["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init["serverInfo"]["name"], "mock-mcp-server");

        let all_tools = unrestricted.list_tools().await.unwrap();
        assert_eq!(all_tools.len(), 2);
        assert_eq!(all_tools[0].name, "search_docs");
        assert_eq!(all_tools[1].name, "delete_records");

        let restricted = McpHand::new(
            HandId::new("h-mcp-allow"),
            enclave,
            vec!["search_docs".to_owned()],
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );
        assert_eq!(restricted.allowed_tools(), &["search_docs".to_owned()]);
        assert!(restricted.is_tool_allowed("search_docs"));
        assert!(!restricted.is_tool_allowed("delete_records"));

        let filtered = restricted.list_tools().await.unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "search_docs");
    }

    #[tokio::test]
    async fn mock_transport_call_tool_normal_and_is_error() {
        let mock = Arc::new(MockMcpTransport::new().with_tools(sample_tools()));
        mock.set_tool_response(
            "search_docs",
            false,
            json!([{ "type": "text", "text": "Found 3 docs" }]),
        );
        mock.add_tool(McpToolInfo {
            name: "flaky_tool".to_owned(),
            description: None,
            input_schema: Value::Null,
        });
        mock.set_tool_response(
            "flaky_tool",
            true,
            json!([{ "type": "text", "text": "upstream 429 rate limited" }]),
        );

        let hand = McpHand::new(
            HandId::new("h-mcp-call"),
            EnclaveConfig::default_for("mcp-dev"),
            Vec::new(),
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );

        let ok_res = hand
            .call_tool("search_docs", json!({ "query": "enclave" }))
            .await
            .unwrap();
        assert_eq!(ok_res.hand_id, HandId::new("h-mcp-call"));
        assert_eq!(ok_res.tool_name, "search_docs");
        assert!(!ok_res.is_error);
        assert_eq!(
            ok_res.content,
            json!([{ "type": "text", "text": "Found 3 docs" }])
        );

        let err_res = hand.call_tool("flaky_tool", json!({})).await.unwrap();
        assert_eq!(err_res.tool_name, "flaky_tool");
        assert!(err_res.is_error);
        assert_eq!(
            err_res.content,
            json!([{ "type": "text", "text": "upstream 429 rate limited" }])
        );

        let recorded = mock.recorded_requests();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].0, "tools/call");
        assert_eq!(recorded[0].1["name"], "search_docs");
        assert_eq!(recorded[1].0, "tools/call");
        assert_eq!(recorded[1].1["name"], "flaky_tool");
    }

    #[tokio::test]
    async fn allowlist_fail_closed_denies_before_touching_transport() {
        let mock = Arc::new(MockMcpTransport::new().with_tools(sample_tools()));
        let hand = McpHand::new(
            HandId::new("h-mcp-strict"),
            EnclaveConfig::default_for("prod"),
            vec!["search_docs".to_owned()],
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );

        let err = hand
            .call_tool("delete_records", json!({ "id": "42" }))
            .await
            .unwrap_err();
        assert!(matches!(err, SahasraError::PolicyDenied(_)));

        let empty_err = hand.call_tool("   ", json!({})).await.unwrap_err();
        assert!(matches!(empty_err, SahasraError::InvalidConfig(_)));

        let tools_call_count = mock
            .recorded_requests()
            .iter()
            .filter(|(method, _)| method == "tools/call")
            .count();
        assert_eq!(tools_call_count, 0);
        assert!(mock.recorded_requests().is_empty());
    }

    #[tokio::test]
    async fn human_only_enclave_forbids_mcp_operations_before_transport() {
        let mock = Arc::new(MockMcpTransport::new().with_tools(sample_tools()));
        let mut enclave = EnclaveConfig::default_for("personal-bank");
        enclave.policy.mode = EnclavePolicyMode::HumanOnly;

        let hand = McpHand::new(
            HandId::new("h-mcp-human"),
            enclave.clone(),
            Vec::new(),
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );

        assert!(matches!(
            hand.initialize().await.unwrap_err(),
            SahasraError::PolicyDenied(_)
        ));
        assert!(matches!(
            hand.list_tools().await.unwrap_err(),
            SahasraError::PolicyDenied(_)
        ));
        assert!(matches!(
            hand.call_tool("search_docs", json!({})).await.unwrap_err(),
            SahasraError::PolicyDenied(_)
        ));
        assert!(mock.recorded_requests().is_empty());

        let cfg = McpServerConfig {
            command: "/bin/sh".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enclave: "personal-bank".to_owned(),
            request_timeout_ms: 1_000,
            allowed_tools: Vec::new(),
        };
        assert!(matches!(
            McpHand::from_stdio_config(HandId::new("h-mcp-human-stdio"), enclave, &cfg)
                .unwrap_err(),
            SahasraError::PolicyDenied(_)
        ));
    }

    #[tokio::test]
    async fn mock_transport_jsonrpc_errors_map_to_protocol_error() {
        let mock = Arc::new(MockMcpTransport::new().with_tools(sample_tools()));
        mock.set_method_error("tools/list", "internal server failure");
        mock.set_tool_error("search_docs", "backend shard unavailable");

        let hand = McpHand::new(
            HandId::new("h-mcp-err"),
            EnclaveConfig::default_for("mcp-dev"),
            Vec::new(),
            Arc::clone(&mock) as Arc<dyn McpTransport>,
        );

        let list_err = hand.list_tools().await.unwrap_err();
        assert!(matches!(list_err, SahasraError::ProtocolError(_)));
        assert!(list_err.to_string().contains("internal server failure"));

        let call_err = hand.call_tool("search_docs", json!({})).await.unwrap_err();
        assert!(matches!(call_err, SahasraError::ProtocolError(_)));
        assert!(call_err.to_string().contains("backend shard unavailable"));
    }

    #[test]
    fn stdio_transport_spawn_rejects_invalid_config() {
        let empty_cmd = McpServerConfig {
            command: "   ".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enclave: "default".to_owned(),
            request_timeout_ms: 1_000,
            allowed_tools: Vec::new(),
        };
        assert!(matches!(
            StdioMcpTransport::spawn(&empty_cmd).unwrap_err(),
            SahasraError::InvalidConfig(_)
        ));

        let zero_timeout = McpServerConfig {
            command: "mcp-server".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enclave: "default".to_owned(),
            request_timeout_ms: 0,
            allowed_tools: Vec::new(),
        };
        assert!(matches!(
            StdioMcpTransport::spawn(&zero_timeout).unwrap_err(),
            SahasraError::InvalidConfig(_)
        ));
    }

    #[tokio::test]
    async fn bounded_line_reader_enforces_exact_cap_and_preserves_framing() {
        let data = b"hello\r\nworld\n";
        let mut reader = BufReader::new(&data[..]);
        assert_eq!(
            read_bounded_line(&mut reader, 16).await.unwrap(),
            Some("hello".to_owned())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 16).await.unwrap(),
            Some("world".to_owned())
        );
        assert_eq!(read_bounded_line(&mut reader, 16).await.unwrap(), None);

        // Exact limit including newline succeeds (5 payload bytes + '\n' = 6 bytes).
        let exact = b"12345\n";
        let mut exact_reader = BufReader::new(&exact[..]);
        assert_eq!(
            read_bounded_line(&mut exact_reader, 6).await.unwrap(),
            Some("12345".to_owned())
        );

        // One byte over limit fails with ProtocolError.
        let over = b"123456\n";
        let mut over_reader = BufReader::new(&over[..]);
        let err = read_bounded_line(&mut over_reader, 6).await.unwrap_err();
        assert!(matches!(err, SahasraError::ProtocolError(_)));
        assert!(err.to_string().contains("exceeded maximum limit"));

        // Oversized line without newline also fails immediately.
        let no_newline = b"abcdefghij";
        let mut no_nl_reader = BufReader::new(&no_newline[..]);
        let err = read_bounded_line(&mut no_nl_reader, 6).await.unwrap_err();
        assert!(matches!(err, SahasraError::ProtocolError(_)));
    }

    #[cfg(unix)]
    fn unix_sh_mcp_server_config(
        script: &str,
        timeout_ms: u64,
        allowed_tools: Vec<String>,
    ) -> McpServerConfig {
        let mut env = BTreeMap::new();
        env.insert("MCP_TEST_MARKER".to_owned(), "enclave-bridge-ok".to_owned());
        McpServerConfig {
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env,
            enclave: "unix-mcp".to_owned(),
            request_timeout_ms: timeout_ms,
            allowed_tools,
        }
    }

    #[cfg(unix)]
    const UNIX_JSONRPC_RESPONDER: &str = r#"
while IFS= read -r line; do
  id_part=${line#*\"id\":}
  id=${id_part%%[!0-9]*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/progress","params":{"status":"booting"}}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"sh-mcp","version":"1.0"}}}\n' "$id"
      ;;
    *\"method\":\"tools/list\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo tool","inputSchema":{"type":"object"}},{"name":"fail_rpc","description":"Returns JSON-RPC error","inputSchema":{"type":"object"}},{"name":"secret","description":"Blocked tool","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *\"method\":\"tools/call\"*\"name\":\"echo\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":false,"content":[{"type":"text","text":"%s"}]}}\n' "$id" "$MCP_TEST_MARKER"
      ;;
    *\"method\":\"tools/call\"*\"name\":\"fail_rpc\"*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"simulated jsonrpc failure"}}\n' "$id"
      ;;
    *\"method\":\"tools/call\"*\"name\":\"oversized\"*)
      s='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
      i=0
      while [ "$i" -lt 15 ]; do
        s="$s$s"
        i=$((i + 1))
      done
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":false,"content":[{"type":"text","text":"%s"}]}}\n' "$id" "$s"
      ;;
    *\"method\":\"tools/call\"*\"name\":\"hang\"*)
      exec sleep 5
      ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id"
      ;;
  esac
done
"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_stdio_transport_initialize_list_call_and_jsonrpc_error() {
        let cfg = unix_sh_mcp_server_config(
            UNIX_JSONRPC_RESPONDER,
            5_000,
            vec!["echo".to_owned(), "fail_rpc".to_owned()],
        );
        let hand = McpHand::from_stdio_config(
            HandId::new("h-unix-mcp"),
            EnclaveConfig::default_for("unix-mcp"),
            &cfg,
        )
        .unwrap();

        // Notification frame before initialize response must be skipped transparently.
        let init = hand.initialize().await.unwrap();
        assert_eq!(init["protocolVersion"], "2024-11-05");
        assert_eq!(init["serverInfo"]["name"], "sh-mcp");

        // `secret` is filtered out by allowlist.
        let tools = hand.list_tools().await.unwrap();
        let tool_names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(tool_names, vec!["echo", "fail_rpc"]);

        // Allowed tool executes over real child stdin/stdout and receives injected env.
        let call_res = hand
            .call_tool("echo", json!({ "msg": "hi" }))
            .await
            .unwrap();
        assert_eq!(call_res.hand_id, HandId::new("h-unix-mcp"));
        assert_eq!(call_res.tool_name, "echo");
        assert!(!call_res.is_error);
        assert_eq!(
            call_res.content,
            json!([{ "type": "text", "text": "enclave-bridge-ok" }])
        );

        // Unlisted tool is rejected locally with PolicyDenied.
        assert!(matches!(
            hand.call_tool("secret", json!({})).await.unwrap_err(),
            SahasraError::PolicyDenied(_)
        ));

        // JSON-RPC error response maps to SahasraError::ProtocolError.
        let rpc_err = hand.call_tool("fail_rpc", json!({})).await.unwrap_err();
        assert!(matches!(rpc_err, SahasraError::ProtocolError(_)));
        assert!(rpc_err.to_string().contains("-32000"));
        assert!(rpc_err.to_string().contains("simulated jsonrpc failure"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_stdio_transport_enforces_max_line_bytes_and_timeout() {
        // 1. Oversized line (> MAX_MCP_LINE_BYTES) fails with ProtocolError.
        let oversized_cfg = unix_sh_mcp_server_config(UNIX_JSONRPC_RESPONDER, 5_000, Vec::new());
        let oversized_hand = McpHand::from_stdio_config(
            HandId::new("h-unix-oversized"),
            EnclaveConfig::default_for("unix-mcp"),
            &oversized_cfg,
        )
        .unwrap();
        let size_err = oversized_hand
            .call_tool("oversized", json!({}))
            .await
            .unwrap_err();
        assert!(matches!(size_err, SahasraError::ProtocolError(_)));
        assert!(size_err.to_string().contains("exceeded maximum limit"));

        // 2. Hung server hits request timeout and returns ProtocolError promptly.
        let timeout_cfg = unix_sh_mcp_server_config(UNIX_JSONRPC_RESPONDER, 150, Vec::new());
        let timeout_hand = McpHand::from_stdio_config(
            HandId::new("h-unix-timeout"),
            EnclaveConfig::default_for("unix-mcp"),
            &timeout_cfg,
        )
        .unwrap();
        let started = Instant::now();
        let timeout_err = timeout_hand.call_tool("hang", json!({})).await.unwrap_err();
        assert!(matches!(timeout_err, SahasraError::ProtocolError(_)));
        assert!(timeout_err.to_string().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
