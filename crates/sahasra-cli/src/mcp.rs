//! Standard JSON-RPC 2.0 `stdio` MCP bridge exposing the 25 Sahasra MCP tools
//! (10 MVP tools + 4 Phase 4–6 lifecycle and DAG orchestration tools + 5 Phase 7 ecosystem & schedule tools + 2 Wave E OTA/hot-reload system tools + 2 Wave F script engine tools + 1 Wave G Zero-Browser Recorder tool + 1 Wave L unified read-only DevTools inspection tool).
//!
//! `stdout` is strictly reserved for newline-delimited JSON-RPC 2.0 frames; all diagnostics emit
//! via `tracing` to `stderr`.

use std::collections::BTreeMap;
use std::path::Path;

use sahasra_core::browser_dialogs::{BrowserDialogAction, ResolveBrowserDialog};
use sahasra_core::downloads::BrowserDownloadCommand;
use sahasra_core::network_detail::NetworkDetailQuery;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ConsoleQuery, CreateHandRequest, EngineMode, ErrorCode,
    HandState, InteractionMode, NavigateAction, NavigateRequest, NetworkQuery, PdfExportRequest,
    ScreenshotRequest, SnapshotMode, SnapshotRequest, SwarmRunRequest, SwarmTaskSpec,
    TakeoverRequest,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};

use crate::cli::McpClientKind;
pub use crate::cli::McpProfile;
use crate::client::{
    ApiHttpMethod, ApiRequestSpec, ConfigReloadRequest, CreateScheduleRequestDto, DaemonClient,
    DagApproveRequest, DagRunRequest, InvokeApiHandRequest, MigrateHandRequest, OtaApplyRequest,
    OtaChannelDto, OtaCheckRequest, OtaStageRequest, ProtocolActionDto, ProtocolProbeDto,
    ScheduleExecutionProfileDto, ScriptKindDto, ScriptRunRequest, StartScriptRecordingRequest,
    StopScriptRecordingRequest, UpsertScriptRequest, WatchActionStepDto, WatchConditionDto,
    WatchTriggerDto, validate_hand_path_segment,
};
use crate::error::CliError;

mod execution;
mod scheduler;

/// Default MCP JSON-RPC protocol revision negotiated during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Supported MCP JSON-RPC protocol revisions accepted during `initialize`
/// (includes `2025-03-26` for MCP `ToolAnnotations`).
pub const SUPPORTED_MCP_PROTOCOL_VERSIONS: [&str; 2] = ["2024-11-05", "2025-03-26"];

/// Canonical names of the 10 MVP MCP tools (`docs/05-mvp-specification.md` §3.3).
pub const MVP_TOOL_NAMES: [&str; 10] = [
    "hand_create",
    "hand_list",
    "hand_navigate",
    "hand_snapshot",
    "hand_act",
    "hand_batch",
    "swarm_run",
    "swarm_status",
    "hand_request_takeover",
    "hand_close",
];

/// Canonical names of the 4 Phase 4–6 MCP tools.
pub const PHASE456_TOOL_NAMES: [&str; 4] =
    ["hand_hibernate", "hand_migrate", "dag_run", "dag_approve"];

/// Canonical names of the 5 Phase 7 ecosystem & schedule MCP tools.
pub const PHASE7_TOOL_NAMES: [&str; 5] = [
    "sahasra_engines_matrix",
    "sahasra_audit_export",
    "sahasra_api_invoke",
    "sahasra_fleet_status",
    "sahasra_schedule_watch",
];

/// Canonical names of the 2 Wave E OTA update & hot-reload system MCP tools.
pub const WAVE_E_TOOL_NAMES: [&str; 2] = ["sahasra_system_update", "sahasra_system_reload"];

/// Canonical names of the 2 Wave F script engine MCP tools.
pub const WAVE_F_TOOL_NAMES: [&str; 2] = ["sahasra_script_run", "sahasra_script_manage"];

/// Canonical names of the 1 Wave G Zero-Browser Recorder MCP tool.
pub const WAVE_G_TOOL_NAMES: [&str; 1] = ["sahasra_script_record"];

/// Canonical names of the 1 Wave L DevTools Inspection MCP tool.
pub const WAVE_L_TOOL_NAMES: [&str; 1] = ["hand_inspect"];

/// Canonical names of the 11 core browser-Hand MCP tools exposed by `--profile core`.
pub const CORE_TOOL_NAMES: [&str; 11] = [
    "hand_create",
    "hand_list",
    "hand_navigate",
    "hand_snapshot",
    "hand_inspect",
    "hand_act",
    "hand_batch",
    "hand_hibernate",
    "hand_migrate",
    "hand_request_takeover",
    "hand_close",
];

/// Canonical names of all 25 Sahasra MCP tools
/// (10 MVP + 4 Phase 4–6 + 5 Phase 7 + 2 Wave E + 2 Wave F + 1 Wave G + 1 Wave L).
pub const ALL_TOOL_NAMES: [&str; 25] = [
    "hand_create",
    "hand_list",
    "hand_navigate",
    "hand_snapshot",
    "hand_act",
    "hand_batch",
    "swarm_run",
    "swarm_status",
    "hand_request_takeover",
    "hand_close",
    "hand_hibernate",
    "hand_migrate",
    "dag_run",
    "dag_approve",
    "sahasra_engines_matrix",
    "sahasra_audit_export",
    "sahasra_api_invoke",
    "sahasra_fleet_status",
    "sahasra_schedule_watch",
    "sahasra_system_update",
    "sahasra_system_reload",
    "sahasra_script_run",
    "sahasra_script_manage",
    "sahasra_script_record",
    "hand_inspect",
];

/// Configuration controlling MCP bridge policy boundaries and client attribution.
#[derive(Debug, Clone, Default)]
pub struct McpConfig {
    /// Optional non-empty allowlist of Enclaves accessible in this MCP session.
    pub enclave_allow: Vec<String>,
    /// When `true`, only read-only tools (`hand_list`, `hand_snapshot`, `hand_inspect`,
    /// `swarm_status`, `sahasra_engines_matrix`, `sahasra_audit_export`, `sahasra_fleet_status`)
    /// may run.
    pub read_only: bool,
    /// Optional explicit client label overriding `initialize.params.clientInfo.name`.
    pub client_name: Option<String>,
    /// Tool exposure profile (`full` = all 25 tools; `core` = 11 browser-Hand tools).
    pub profile: McpProfile,
}

impl McpConfig {
    /// Returns `true` if `--enclave-allow` policy restriction is active.
    pub fn has_enclave_policy(&self) -> bool {
        !self.enclave_allow.is_empty()
    }

    /// Returns `true` if `enclave` is permitted under `--enclave-allow`.
    pub fn is_enclave_allowed(&self, enclave: &str) -> bool {
        if self.enclave_allow.is_empty() {
            return true;
        }
        let target = enclave.trim();
        if target.is_empty() {
            return false;
        }
        self.enclave_allow.iter().any(|allowed| {
            let trimmed = allowed.trim();
            !trimmed.is_empty() && trimmed == target
        })
    }

    /// Returns `true` if `tool_name` is enabled under the configured [`McpProfile`].
    pub fn is_tool_enabled(&self, tool_name: &str) -> bool {
        match self.profile {
            McpProfile::Full => ALL_TOOL_NAMES.contains(&tool_name),
            McpProfile::Core => CORE_TOOL_NAMES.contains(&tool_name),
        }
    }

    /// Returns `true` if the tool is strictly read-only (`docs/05` §2.2).
    pub fn is_read_only_tool(tool_name: &str) -> bool {
        matches!(
            tool_name,
            "hand_list"
                | "hand_snapshot"
                | "hand_inspect"
                | "swarm_status"
                | "sahasra_engines_matrix"
                | "sahasra_audit_export"
                | "sahasra_fleet_status"
        )
    }
}

/// Normalizes `--enclave-allow` entries by trimming whitespace and dropping empty items
/// while preserving fail-closed semantics when an explicit empty/whitespace-only list is given.
pub fn normalize_enclave_allow(raw: &[String]) -> Vec<String> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut normalized = Vec::with_capacity(raw.len());
    for entry in raw {
        let trimmed = entry.trim();
        if !trimmed.is_empty() && !normalized.iter().any(|existing| existing == trimmed) {
            normalized.push(trimmed.to_owned());
        }
    }
    if normalized.is_empty() {
        // Keep a non-empty sentinel so explicit `--enclave-allow ""` / `" , "` stays fail-closed.
        vec![String::new()]
    } else {
        normalized
    }
}

/// Builds a ready-to-paste MCP server configuration JSON object for Claude Code or Codex.
pub fn build_client_config_json(
    client: McpClientKind,
    socket: Option<&Path>,
    enclave_allow: &[String],
    read_only: bool,
) -> Value {
    build_client_config_json_with_profile(
        client,
        socket,
        enclave_allow,
        read_only,
        McpProfile::Full,
    )
}

/// Builds a ready-to-paste MCP server configuration JSON object with an explicit [`McpProfile`].
pub fn build_client_config_json_with_profile(
    client: McpClientKind,
    socket: Option<&Path>,
    enclave_allow: &[String],
    read_only: bool,
    profile: McpProfile,
) -> Value {
    let mut args = vec![
        "mcp".to_owned(),
        "--client-name".to_owned(),
        client.as_str().to_owned(),
    ];
    if profile != McpProfile::Full {
        args.push("--profile".to_owned());
        args.push(profile.as_str().to_owned());
    }
    if let Some(socket_path) = socket {
        args.push("--socket".to_owned());
        args.push(socket_path.display().to_string());
    }
    let normalized_enclave_allow = normalize_enclave_allow(enclave_allow);
    if !normalized_enclave_allow.is_empty() {
        args.push("--enclave-allow".to_owned());
        args.push(normalized_enclave_allow.join(","));
    }
    if read_only {
        args.push("--read-only".to_owned());
    }

    json!({
        "mcpServers": {
            "sahasra": {
                "command": "sahasra",
                "args": args
            }
        }
    })
}

/// Runs the JSON-RPC 2.0 MCP bridge on process `stdin` / `stdout`.
pub async fn run_stdio(config: McpConfig, client: &DaemonClient) -> Result<(), CliError> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    serve_io(stdin, stdout, config, client).await
}

/// Generic newline-delimited JSON-RPC 2.0 MCP server loop over arbitrary async streams.
///
/// Accepts any [`AsyncBufRead`] + [`AsyncWrite`] so tests can drive full MCP exchanges in memory.
/// Independent Hands can complete out of order. Correlate responses by JSON-RPC ID.
/// Tool calls can set `params._meta["sahasra/queue_timeout_ms"]` (0..=60000, default 5000).
/// This budget and `notifications/cancelled` apply only before dispatch. A dispatched
/// operation runs to completion, even on input EOF, and is never retried here.
pub async fn serve_io<R, W>(
    reader: R,
    writer: W,
    config: McpConfig,
    base_client: &DaemonClient,
) -> Result<(), CliError>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    scheduler::serve(reader, writer, config, base_client).await
}

#[derive(Debug, Serialize)]
struct McpToolErrorPayload {
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution: Option<Box<sahasra_core::ExecutionProgress>>,
    message: String,
    hand_id: Option<String>,
    snapshot_rev: Option<u64>,
    suggested_action: String,
}

enum McpToolOutput {
    Json(Value),
    Content(Vec<Value>),
}

const fn is_valid_jsonrpc_id(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Null)
}

fn parse_raw_frame(raw: &[u8]) -> Result<Value, Value> {
    let value: Value = match serde_json::from_slice(raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            tracing::warn!("invalid JSON-RPC frame on MCP stdin: {err}");
            return Err(jsonrpc_error(
                &Value::Null,
                -32_700,
                &format!("Parse error: {err}"),
            ));
        }
    };

    let Some(obj) = value.as_object() else {
        return Err(jsonrpc_error(
            &Value::Null,
            -32_600,
            "Invalid Request: JSON-RPC frame must be a JSON object",
        ));
    };

    let raw_id = obj.get("id");
    if let Some(id_val) = raw_id
        && !is_valid_jsonrpc_id(id_val)
    {
        return Err(jsonrpc_error(
            &Value::Null,
            -32_600,
            "Invalid Request: `id` must be a string, number, or null",
        ));
    }
    let error_id = raw_id.unwrap_or(&Value::Null);

    if let Some(version) = obj.get("jsonrpc")
        && version.as_str() != Some("2.0")
    {
        return Err(jsonrpc_error(
            error_id,
            -32_600,
            "Invalid Request: `jsonrpc` must be \"2.0\"",
        ));
    }

    let Some(_) = obj
        .get("method")
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty())
    else {
        return Err(jsonrpc_error(
            error_id,
            -32_600,
            "Invalid Request: missing or non-string `method`",
        ));
    };

    Ok(value)
}

fn handle_initialize(
    id: &Value,
    params: &Value,
    config: &McpConfig,
    client: &mut DaemonClient,
) -> Value {
    if !params.is_null() && !params.is_object() {
        return jsonrpc_error(id, -32_602, "initialize `params` must be a JSON object");
    }

    if config.client_name.is_none()
        && let Some(name) = params
            .get("clientInfo")
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
    {
        tracing::debug!("MCP client identified as `{name}`");
        *client = client.clone().with_client_name(name);
    }

    let negotiated_version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|requested| SUPPORTED_MCP_PROTOCOL_VERSIONS.contains(requested))
        .unwrap_or(MCP_PROTOCOL_VERSION);

    jsonrpc_ok(
        id,
        &json!({
            "protocolVersion": negotiated_version,
            "capabilities": {
                "tools": {
                    "listChanged": false
                }
            },
            "serverInfo": {
                "name": "sahasra-mcp",
                "version": env!("CARGO_PKG_VERSION")
            }
        }),
    )
}

async fn handle_tools_call(
    id: &Value,
    params: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Value {
    let Some(params_obj) = params.as_object() else {
        return jsonrpc_error(id, -32_602, "tools/call requires object `params`");
    };
    let Some(tool_name) = params_obj.get("name").and_then(Value::as_str) else {
        return jsonrpc_error(id, -32_602, "tools/call requires string `params.name`");
    };
    if !ALL_TOOL_NAMES.contains(&tool_name) {
        return jsonrpc_error(id, -32_602, &format!("Unknown MCP tool `{tool_name}`"));
    }
    if !config.is_tool_enabled(tool_name) {
        return jsonrpc_error(
            id,
            -32_602,
            &format!(
                "MCP tool `{tool_name}` is disabled in `--profile {}`; restart with `--profile full`",
                config.profile.as_str()
            ),
        );
    }

    let args = match params_obj.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(val) if val.is_object() => val.clone(),
        Some(_) => {
            return jsonrpc_error(
                id,
                -32_602,
                "tools/call `params.arguments` must be a JSON object",
            );
        }
    };

    if config.read_only && !McpConfig::is_read_only_tool(tool_name) {
        let hand_id = args
            .get("hand_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let payload = McpToolErrorPayload {
            code: "POLICY_FORBIDDEN".to_owned(),
            message: format!("tool `{tool_name}` is forbidden in `--read-only` MCP mode"),
            hand_id,
            execution: None,
            snapshot_rev: None,
            suggested_action:
                "Restart `sahasra mcp` without `--read-only` or use read-only tools (`hand_list`, `hand_snapshot`, `hand_inspect`, `swarm_status`, `sahasra_engines_matrix`, `sahasra_audit_export`, `sahasra_fleet_status`)."
                    .to_owned(),
        };
        return jsonrpc_ok(id, &tool_error_result(&payload));
    }

    let outcome = dispatch_mcp_tool(tool_name, &args, config, client).await;
    match outcome {
        Ok(output) => jsonrpc_ok(id, &tool_output_ok_result(&output)),
        Err(err_payload) => jsonrpc_ok(id, &tool_error_result(&err_payload)),
    }
}

async fn dispatch_mcp_tool(
    tool_name: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    if tool_name == "hand_inspect" {
        return call_hand_inspect(args, config, client).await;
    }
    let json_val = match tool_name {
        "hand_create" => call_hand_create(args, config, client).await?,
        "hand_list" => call_hand_list(args, config, client).await?,
        "hand_navigate" => call_hand_navigate(args, config, client).await?,
        "hand_snapshot" => call_hand_snapshot(args, config, client).await?,
        "hand_act" => call_hand_act(args, config, client).await?,
        "hand_batch" => call_hand_batch(args, config, client).await?,
        "swarm_run" => call_swarm_run(args, config, client).await?,
        "swarm_status" => call_swarm_status(args, config, client).await?,
        "hand_request_takeover" => call_hand_request_takeover(args, config, client).await?,
        "hand_close" => call_hand_close(args, config, client).await?,
        "hand_hibernate" => call_hand_hibernate(args, config, client).await?,
        "hand_migrate" => call_hand_migrate(args, config, client).await?,
        "dag_run" => call_dag_run(args, config, client).await?,
        "dag_approve" => call_dag_approve(args, config, client).await?,
        "sahasra_engines_matrix" => call_sahasra_engines_matrix(client).await?,
        "sahasra_audit_export" => call_sahasra_audit_export(args, config, client).await?,
        "sahasra_api_invoke" => call_sahasra_api_invoke(args, config, client).await?,
        "sahasra_fleet_status" => call_sahasra_fleet_status(client).await?,
        "sahasra_schedule_watch" => call_sahasra_schedule_watch(args, config, client).await?,
        "sahasra_system_update" => call_sahasra_system_update(args, client).await?,
        "sahasra_system_reload" => call_sahasra_system_reload(args, client).await?,
        "sahasra_script_run" => call_sahasra_script_run(args, config, client).await?,
        "sahasra_script_manage" => call_sahasra_script_manage(args, client).await?,
        "sahasra_script_record" => call_sahasra_script_record(args, config, client).await?,
        _ => {
            return Err(McpToolErrorPayload {
                code: "INVALID_PARAMS".to_owned(),
                message: format!("unknown tool `{tool_name}`"),
                hand_id: None,
                execution: None,
                snapshot_rev: None,
                suggested_action: "Call `tools/list` to inspect available tools.".to_owned(),
            });
        }
    };
    Ok(McpToolOutput::Json(json_val))
}

async fn ensure_hand_enclave_allowed(
    hand_id: &str,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<(), McpToolErrorPayload> {
    if !config.has_enclave_policy() {
        return Ok(());
    }
    let hand = client
        .get_hand(hand_id)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    if !config.is_enclave_allowed(&hand.enclave) {
        return Err(policy_forbidden_enclave(&hand.enclave, Some(hand_id)));
    }
    Ok(())
}

fn ensure_enclaves_scope_allowed(
    resource_label: &str,
    enclaves: &[String],
    config: &McpConfig,
) -> Result<(), McpToolErrorPayload> {
    if !config.has_enclave_policy() {
        return Ok(());
    }
    if enclaves.is_empty() {
        return Err(McpToolErrorPayload {
            code: "POLICY_FORBIDDEN".to_owned(),
            message: format!(
                "{resource_label} enclave scope is unavailable; access denied under `--enclave-allow` policy"
            ),
            hand_id: None,
            execution: None,
            snapshot_rev: None,
            suggested_action:
                "Restrict operations to Enclaves granted in `--enclave-allow` or upgrade `sahasrad` to report run enclave scope."
                    .to_owned(),
        });
    }
    for raw in enclaves {
        let enclave = raw.trim();
        if enclave.is_empty() || !config.is_enclave_allowed(enclave) {
            return Err(policy_forbidden_enclave(enclave, None));
        }
    }
    Ok(())
}

fn get_non_null_alias<'a>(args: &'a Value, primary: &str, alias: &str) -> Option<&'a Value> {
    match args.get(primary) {
        Some(v) if !v.is_null() => Some(v),
        _ => args.get(alias).filter(|v| !v.is_null()),
    }
}

fn parse_optional_bool_for(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<bool>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => raw
            .as_bool()
            .map(Some)
            .ok_or_else(|| invalid_arg_error(&format!("`{field}` must be a boolean"), hand_id)),
    }
}

fn parse_optional_u64(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<u64>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => raw.as_u64().map(Some).ok_or_else(|| {
            invalid_arg_error(
                &format!("`{field}` must be a non-negative integer"),
                hand_id,
            )
        }),
    }
}

fn parse_optional_usize(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<usize>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => raw
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .map(Some)
            .ok_or_else(|| {
                invalid_arg_error(
                    &format!("`{field}` must be a non-negative integer"),
                    hand_id,
                )
            }),
    }
}

fn parse_optional_positive_u32(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<u32>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| {
                    invalid_arg_error(&format!("`{field}` must be a positive integer"), hand_id)
                })?;
            if parsed == 0 {
                return Err(invalid_arg_error(
                    &format!("`{field}` must be at least 1"),
                    hand_id,
                ));
            }
            Ok(Some(parsed))
        }
    }
}

async fn call_hand_create(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave =
        parse_optional_trimmed_str(args, "enclave", None)?.unwrap_or_else(|| "default".to_owned());
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let engine_str = match get_non_null_alias(args, "engine", "engine_mode") {
        None => "full",
        Some(raw) => raw
            .as_str()
            .ok_or_else(|| invalid_arg_error("`engine` must be `full` or `eco`", None))?,
    };
    let engine_mode = match engine_str {
        "full" => EngineMode::Full,
        "eco" => EngineMode::Eco,
        other => {
            return Err(invalid_arg_error(
                &format!("invalid `engine` value `{other}`; expected `full` or `eco`"),
                None,
            ));
        }
    };

    let interaction_str = match get_non_null_alias(args, "interaction", "interaction_mode") {
        None => "headless",
        Some(raw) => raw.as_str().ok_or_else(|| {
            invalid_arg_error("`interaction` must be `headless` or `observe`", None)
        })?,
    };
    let interaction_mode = match interaction_str {
        "headless" => InteractionMode::Headless,
        "observe" => InteractionMode::Observe,
        other => {
            return Err(invalid_arg_error(
                &format!("invalid `interaction` value `{other}`; expected `headless` or `observe`"),
                None,
            ));
        }
    };

    let name =
        parse_optional_trimmed_str(args, "name", None)?.unwrap_or_else(|| "hand-mcp".to_owned());
    let url = parse_optional_raw_str(args, "url", None)?;
    let engine = parse_optional_trimmed_str(args, "driver", None)?
        .map(|driver| {
            serde_json::from_value(Value::String(driver))
                .map_err(|err| invalid_arg_error(&format!("invalid `driver`: {err}"), None))
        })
        .transpose()?;

    let req = CreateHandRequest {
        name,
        enclave,
        url,
        engine_mode,
        engine,
        interaction_mode,
    };
    let created = client
        .create_hand(&req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(created).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_hand_list(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave_filter = parse_optional_trimmed_str(args, "enclave", None)?;
    if let Some(requested_enclave) = enclave_filter.as_deref()
        && !config.is_enclave_allowed(requested_enclave)
    {
        return Err(policy_forbidden_enclave(requested_enclave, None));
    }

    let state_filter = match get_non_null_alias(args, "state_filter", "state") {
        None => None,
        Some(raw) => Some(
            raw.as_str()
                .ok_or_else(|| invalid_arg_error("`state_filter` must be a string", None))?,
        ),
    };
    let include_hibernated = parse_optional_bool(args, "include_hibernated")?.unwrap_or(true);

    let mut hands = client
        .list_hands(state_filter, enclave_filter.as_deref())
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;

    hands.retain(|hand| {
        config.is_enclave_allowed(&hand.enclave)
            && (include_hibernated || hand.state != HandState::Hibernated)
    });

    let budget = match client.health().await {
        Ok(health) => {
            let ratio_pct = if health.max_ram_mb == 0 {
                0
            } else {
                health.total_rss_mb.saturating_mul(100) / health.max_ram_mb
            };
            let watermark = if ratio_pct >= 85 {
                "hard"
            } else if ratio_pct >= 70 {
                "soft"
            } else {
                "normal"
            };
            json!({
                "used_mb": health.total_rss_mb,
                "limit_mb": health.max_ram_mb,
                "watermark": watermark
            })
        }
        Err(_) => Value::Null,
    };

    Ok(json!({
        "hands": hands,
        "budget": budget
    }))
}

async fn call_hand_navigate(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    execution::validate_navigate(args, hand_id)?;
    let action = match args.get("action") {
        None | Some(Value::Null) => "goto",
        Some(raw) => raw.as_str().ok_or_else(|| {
            invalid_arg_error(
                "`action` must be a string (`goto`, `back`, `forward`, or `reload`)",
                Some(hand_id),
            )
        })?,
    };
    let step = if action == "goto" {
        McpHandAction::Act(ActKind::Navigate {
            url: required_str(args, "url", Some(hand_id))?.to_owned(),
        })
    } else {
        McpHandAction::History(parse_mcp_history(args, hand_id)?.ok_or_else(|| {
            invalid_arg_error(
                &format!("invalid `action` `{action}`; expected goto|back|forward|reload"),
                Some(hand_id),
            )
        })?)
    };
    let return_snapshot =
        parse_optional_bool_for(args, "return_snapshot", Some(hand_id))?.unwrap_or(false);
    let include_text =
        parse_optional_bool_for(args, "include_text", Some(hand_id))?.unwrap_or(false);
    let include_iframes =
        parse_optional_bool_for(args, "include_iframes", Some(hand_id))?.unwrap_or(false);

    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    // A second MCP stream can still hold the daemon's Hand lock. Use the
    // same admission check as hand_act(navigate) for explicitly timed goto.
    // Project back to ActResponse to preserve hand_navigate's wire format.
    let act_resp = match (step, scheduler::dispatch_before_unix_ms()) {
        (McpHandAction::Act(action), Some(deadline)) => {
            let req = sahasra_core::ExecuteRequest {
                actions: vec![action],
                dispatch_before_unix_ms: Some(deadline),
                ..sahasra_core::ExecuteRequest::default()
            };
            client
                .execute_hand(hand_id, &req)
                .await
                .map_err(|err| execution::write_error(&err, hand_id, None))?
                .act
        }
        (step, _) => step.execute(client, hand_id).await?,
    };

    if return_snapshot {
        let snapshot = client
            .snapshot_hand(
                hand_id,
                &SnapshotRequest {
                    include_text,
                    include_iframes,
                    ..SnapshotRequest::default()
                },
            )
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return Ok(json!({
            "hand_id": act_resp.hand_id,
            "url": snapshot.url,
            "title": snapshot.title,
            "snapshot_rev": snapshot.rev,
            "snapshot": snapshot.text
        }));
    }

    serde_json::to_value(act_resp)
        .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_snapshot(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;

    let mode_str = match args.get("mode") {
        None | Some(Value::Null) => "full",
        Some(raw) => raw.as_str().ok_or_else(|| {
            invalid_arg_error("`mode` must be a string (`full` or `diff`)", Some(hand_id))
        })?,
    };
    let mode = match mode_str {
        "full" => SnapshotMode::Full,
        "diff" => SnapshotMode::Diff,
        other => {
            return Err(invalid_arg_error(
                &format!("invalid snapshot `mode` `{other}`; expected `full` or `diff`"),
                Some(hand_id),
            ));
        }
    };
    let since_rev = parse_optional_u64(args, "since_rev", Some(hand_id))?;
    let max_nodes = parse_optional_usize(args, "max_nodes", Some(hand_id))?;

    let include_text =
        parse_optional_bool_for(args, "include_text", Some(hand_id))?.unwrap_or(false);
    let include_nodes =
        parse_optional_bool_for(args, "include_nodes", Some(hand_id))?.unwrap_or(false);
    let selector = parse_optional_trimmed_str(args, "selector", Some(hand_id))?;
    let include_iframes =
        parse_optional_bool_for(args, "include_iframes", Some(hand_id))?.unwrap_or(false);

    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    let req = SnapshotRequest {
        mode,
        since_rev,
        max_nodes,
        include_text,
        selector,
        include_iframes,
    };
    let snap = client
        .snapshot_hand(hand_id, &req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    if include_nodes {
        return serde_json::to_value(snap)
            .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)));
    }
    let mut out = json!({
        "hand_id": snap.hand_id,
        "rev": snap.rev,
        "url": snap.url,
        "title": snap.title,
        "changed": snap.changed,
        "mode": snap.mode,
        "snapshot": snap.text
    });
    if !snap.removed_handles.is_empty()
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("removed_handles".to_owned(), json!(snap.removed_handles));
    }
    Ok(out)
}

mod tabs;

async fn call_hand_inspect(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    let raw_hand_id = required_str(args, "hand_id", None)?;
    let hand_id = validate_hand_path_segment(raw_hand_id)
        .map_err(|err| invalid_arg_error(&err.to_string(), Some(raw_hand_id)))?;
    let kind = required_str(args, "kind", Some(hand_id))?
        .trim()
        .to_ascii_lowercase();

    if parse_optional_bool(args, "clear")? == Some(true) {
        return Err(invalid_arg_error(
            "`hand_inspect` is strictly read-only and does not support `clear`",
            Some(hand_id),
        ));
    }

    if kind != "network" && (args.get("request_id").is_some() || args.get("include_body").is_some())
    {
        return Err(invalid_arg_error(
            "`request_id` and `include_body` require `kind=network`",
            Some(hand_id),
        ));
    }

    match kind.as_str() {
        "console" => call_hand_inspect_console(hand_id, args, config, client).await,
        "network" => call_hand_inspect_network(hand_id, args, config, client).await,
        "screenshot" => call_hand_inspect_screenshot(hand_id, args, config, client).await,
        "pdf" => call_hand_inspect_pdf(hand_id, args, config, client).await,
        "tabs" => tabs::list(hand_id, config, client).await,
        "operation" => {
            let id = required_str(args, "operation_id", Some(hand_id))?;
            let status = client
                .operation_progress(hand_id, id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            // The original Hand may have closed or its alias been reused.
            // An older server with no journal scope must fail closed here.
            ensure_enclaves_scope_allowed("Browser operation", status.enclave.as_slice(), config)?;
            Ok(McpToolOutput::Json(json!(status)))
        }
        "dialog" => {
            ensure_hand_enclave_allowed(hand_id, config, client).await?;
            let status = client
                .browser_dialog(hand_id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(status)
                .map(McpToolOutput::Json)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        "downloads" => {
            ensure_hand_enclave_allowed(hand_id, config, client).await?;
            let result = client
                .browser_downloads(hand_id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(result)
                .map(McpToolOutput::Json)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        other => Err(invalid_arg_error(
            &format!(
                "invalid `kind` `{other}`; expected `console`, `network`, `screenshot`, `pdf`, `dialog`, `tabs`, `operation`, or `downloads`"
            ),
            Some(hand_id),
        )),
    }
}

async fn call_hand_inspect_console(
    hand_id: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    let level = parse_optional_trimmed_str(args, "level", Some(hand_id))?;
    let limit = parse_optional_positive_usize(args, "limit", Some(hand_id))?;
    ensure_hand_enclave_allowed(hand_id, config, client).await?;
    let query = ConsoleQuery {
        level,
        limit,
        clear: false,
    };
    let resp = client
        .console_logs(hand_id, &query)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    serde_json::to_value(resp)
        .map(McpToolOutput::Json)
        .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_inspect_network(
    hand_id: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    if args.get("request_id").is_some() {
        let request_id = required_str(args, "request_id", Some(hand_id))?.to_owned();
        if ["status_min", "url_contains", "failed_only", "limit"]
            .iter()
            .any(|key| args.get(key).is_some_and(|value| !value.is_null()))
        {
            return Err(invalid_arg_error(
                "`request_id` cannot be combined with network list filters",
                Some(hand_id),
            ));
        }
        let query = NetworkDetailQuery {
            request_id,
            include_body: parse_optional_bool(args, "include_body")?.unwrap_or(false),
        };
        query
            .validate()
            .map_err(|err| invalid_arg_error(&err.to_string(), Some(hand_id)))?;
        ensure_hand_enclave_allowed(hand_id, config, client).await?;
        let resp = client
            .network_detail(hand_id, &query)
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return serde_json::to_value(resp)
            .map(McpToolOutput::Json)
            .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)));
    }
    if args.get("include_body").is_some() {
        return Err(invalid_arg_error(
            "`include_body` requires `request_id`",
            Some(hand_id),
        ));
    }
    let status_min = parse_optional_http_status(args, "status_min")?;
    let url_contains = parse_optional_trimmed_str(args, "url_contains", Some(hand_id))?;
    let failed_only = parse_optional_bool(args, "failed_only")?.unwrap_or(false);
    let limit = parse_optional_positive_usize(args, "limit", Some(hand_id))?;
    ensure_hand_enclave_allowed(hand_id, config, client).await?;
    let query = NetworkQuery {
        status_min,
        url_contains,
        failed_only,
        limit,
        clear: false,
    };
    let resp = client
        .network_logs(hand_id, &query)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    serde_json::to_value(resp)
        .map(McpToolOutput::Json)
        .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_inspect_screenshot(
    hand_id: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    let full_page = parse_optional_bool(args, "full_page")?.unwrap_or(false);
    let format = parse_screenshot_format(args, Some(hand_id))?;
    let quality = parse_screenshot_quality(args, Some(hand_id))?;
    let selector = parse_optional_trimmed_str(args, "selector", Some(hand_id))?;
    ensure_hand_enclave_allowed(hand_id, config, client).await?;
    let req = ScreenshotRequest {
        full_page,
        format,
        quality,
        selector,
    };
    let resp = client
        .capture_screenshot(hand_id, &req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    let meta = json!({
        "hand_id": resp.hand_id,
        "format": resp.format,
        "width": resp.width,
        "height": resp.height,
        "byte_len": resp.byte_len
    });
    let meta_text = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_owned());
    Ok(McpToolOutput::Content(vec![
        json!({
            "type": "image",
            "data": resp.data_b64,
            "mimeType": resp.mime_type
        }),
        json!({
            "type": "text",
            "text": meta_text
        }),
    ]))
}

async fn call_hand_inspect_pdf(
    hand_id: &str,
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<McpToolOutput, McpToolErrorPayload> {
    let landscape = parse_optional_bool(args, "landscape")?.unwrap_or(false);
    let print_background = parse_optional_bool(args, "print_background")?.unwrap_or(true);
    let scale = parse_pdf_scale_arg(args, Some(hand_id))?;
    let page_ranges = parse_optional_trimmed_str(args, "page_ranges", Some(hand_id))?;
    let prefer_css_page_size = parse_optional_bool(args, "prefer_css_page_size")?.unwrap_or(false);
    ensure_hand_enclave_allowed(hand_id, config, client).await?;
    let req = PdfExportRequest {
        landscape,
        print_background,
        scale,
        page_ranges,
        prefer_css_page_size,
    };
    let resp = client
        .capture_pdf(hand_id, &req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    Ok(McpToolOutput::Json(json!({
        "hand_id": resp.hand_id,
        "mime_type": resp.mime_type,
        "byte_len": resp.byte_len,
        "data_b64": resp.data_b64
    })))
}

fn parse_pdf_scale_arg(
    args: &Value,
    hand_id: Option<&str>,
) -> Result<Option<f64>, McpToolErrorPayload> {
    match args.get("scale") {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw
                .as_f64()
                .filter(|&s| s.is_finite() && (0.1..=2.0).contains(&s))
                .ok_or_else(|| {
                    invalid_arg_error(
                        "`scale` must be a finite number between 0.1 and 2.0",
                        hand_id,
                    )
                })?;
            Ok(Some(parsed))
        }
    }
}

fn parse_screenshot_format(
    args: &Value,
    hand_id: Option<&str>,
) -> Result<String, McpToolErrorPayload> {
    match args.get("format") {
        None | Some(Value::Null) => Ok("png".to_owned()),
        Some(raw) => {
            let Some(s) = raw.as_str() else {
                return Err(invalid_arg_error(
                    "`format` must be `png` or `jpeg`",
                    hand_id,
                ));
            };
            match s.trim().to_ascii_lowercase().as_str() {
                "png" => Ok("png".to_owned()),
                "jpeg" => Ok("jpeg".to_owned()),
                other => Err(invalid_arg_error(
                    &format!("invalid screenshot `format` `{other}`; expected `png` or `jpeg`"),
                    hand_id,
                )),
            }
        }
    }
}

fn parse_screenshot_quality(
    args: &Value,
    hand_id: Option<&str>,
) -> Result<Option<u8>, McpToolErrorPayload> {
    match args.get("quality") {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .filter(|&q| (1..=100).contains(&q))
                .ok_or_else(|| {
                    invalid_arg_error("`quality` must be an integer between 1 and 100", hand_id)
                })?;
            Ok(Some(parsed))
        }
    }
}

enum McpHandAction {
    Act(ActKind),
    History(NavigateAction),
}

impl McpHandAction {
    async fn execute(
        self,
        client: &DaemonClient,
        hand_id: &str,
    ) -> Result<ActResponse, McpToolErrorPayload> {
        match self {
            Self::History(action) => call_native_history(client, hand_id, action).await,
            Self::Act(action) => client
                .act_hand(
                    hand_id,
                    &ActRequest {
                        actions: vec![action],
                    },
                )
                .await
                .map_err(|err| execution::write_error(&err, hand_id, None)),
        }
    }
}

fn parse_mcp_history(
    args: &Value,
    hand_id: &str,
) -> Result<Option<NavigateAction>, McpToolErrorPayload> {
    let action = args.get("action").filter(|value| !value.is_null());
    let kind = args.get("kind").filter(|value| !value.is_null());
    let history = [action, kind]
        .into_iter()
        .flatten()
        .find_map(|value| match value.as_str() {
            Some("back") => Some(NavigateAction::Back),
            Some("forward") => Some(NavigateAction::Forward),
            Some("reload") => Some(NavigateAction::Reload),
            _ => None,
        });
    let Some(history) = history else {
        return Ok(None);
    };
    execution::require_no_dispatch_deadline(hand_id)?;
    if let (Some(action), Some(kind)) = (action, kind)
        && action != kind
    {
        return Err(invalid_arg_error(
            "`action` and `kind` must agree for a history action",
            Some(hand_id),
        ));
    }
    if let Some(fields) = args.as_object() {
        for (field, value) in fields {
            if !value.is_null()
                && !matches!(
                    field.as_str(),
                    "action"
                        | "kind"
                        | "hand_id"
                        | "return_snapshot"
                        | "return_diff"
                        | "include_text"
                        | "include_iframes"
                        | "expected_rev"
                )
            {
                return Err(invalid_arg_error(
                    &format!(
                        "history action `{}` does not accept `{field}`",
                        history.as_str()
                    ),
                    Some(hand_id),
                ));
            }
        }
    }
    Ok(Some(history))
}

async fn call_native_history(
    client: &DaemonClient,
    hand_id: &str,
    action: NavigateAction,
) -> Result<ActResponse, McpToolErrorPayload> {
    let nav = client
        .navigate_hand(hand_id, &NavigateRequest { action, url: None })
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    Ok(ActResponse {
        hand_id: nav.hand_id,
        applied: 1,
        url: nav.url,
        snapshot_rev: nav.snapshot_rev,
        eval_results: Vec::new(),
    })
}

async fn call_hand_act(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    execution::validate_special(args, hand_id)?;
    let download = match args.get("action").and_then(Value::as_str) {
        Some("download_enable") => Some(BrowserDownloadCommand::Enable {
            url: required_str(args, "url", Some(hand_id))?.to_owned(),
        }),
        Some("download_cancel") => Some(BrowserDownloadCommand::Cancel {
            download_id: required_str(args, "ref", Some(hand_id))?.to_owned(),
        }),
        _ => None,
    };
    if let Some(command) = download {
        ensure_hand_enclave_allowed(hand_id, config, client).await?;
        let result = client
            .control_browser_download(hand_id, &command)
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return serde_json::to_value(result)
            .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)));
    }
    if args["action"]
        .as_str()
        .is_some_and(|action| action.trim().eq_ignore_ascii_case("tab"))
    {
        return tabs::change(hand_id, args, config, client).await;
    }
    if required_str(args, "action", Some(hand_id))?
        .trim()
        .eq_ignore_ascii_case("dialog")
    {
        let action = match required_str(args, "value", Some(hand_id))?.trim() {
            "accept" => BrowserDialogAction::Accept,
            "dismiss" => BrowserDialogAction::Dismiss,
            _ => {
                return Err(invalid_arg_error(
                    "dialog `value` must be `accept` or `dismiss`",
                    Some(hand_id),
                ));
            }
        };
        let req = ResolveBrowserDialog {
            dialog_id: required_str(args, "ref", Some(hand_id))?.to_owned(),
            action,
            text: parse_optional_raw_str(args, "text", Some(hand_id))?,
        };
        ensure_hand_enclave_allowed(hand_id, config, client).await?;
        let response = client
            .resolve_browser_dialog(hand_id, &req)
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return serde_json::to_value(response)
            .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)));
    }
    let step = match parse_mcp_history(args, hand_id)? {
        Some(action) => McpHandAction::History(action),
        None => McpHandAction::Act(parse_mcp_action(
            &execution::single_step(args),
            Some(hand_id),
        )?),
    };
    let mut options = execution::options(args, hand_id)?;

    ensure_hand_enclave_allowed(hand_id, config, client).await?;
    if matches!(step, McpHandAction::Act(_)) {
        options.dispatch_before_unix_ms = scheduler::dispatch_before_unix_ms();
    }

    if (options.return_diff
        || options.requires_live_execution()
        || options.expect_timeout_ms.is_some())
        && let McpHandAction::Act(action) = step
    {
        options.actions.push(action);
        return execution::execute(client, hand_id, options, false).await;
    }
    let resp = step.execute(client, hand_id).await?;

    if options.return_diff {
        let diff = client
            .snapshot_hand(
                hand_id,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: options.expected_rev,
                    max_nodes: None,
                    include_text: options.include_text,
                    selector: None,
                    include_iframes: options.include_iframes,
                },
            )
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return Ok(json!({
            "hand_id": resp.hand_id,
            "applied": resp.applied,
            "url": resp.url,
            "snapshot_rev": diff.rev,
            "diff": diff.text
        }));
    }

    serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_batch(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    execution::validate_batch(args, hand_id)?;

    let steps_val = get_non_null_alias(args, "steps", "actions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            invalid_arg_error(
                "`hand_batch` requires a non-empty `steps` or `actions` array",
                Some(hand_id),
            )
        })?;
    if steps_val.is_empty() {
        return Err(invalid_arg_error(
            "`steps` array must contain at least one action",
            Some(hand_id),
        ));
    }

    let mut actions = Vec::with_capacity(steps_val.len());
    let mut history = None;
    for step in steps_val {
        if let Some(action) = parse_mcp_history(step, hand_id)? {
            // Keep multistep batches within one daemon request and its Hand operation lock.
            if steps_val.len() != 1 {
                return Err(invalid_arg_error(
                    "a history action must be the only batch step; use `hand_act` or `hand_navigate` between batches",
                    Some(hand_id),
                ));
            }
            history = Some(action);
        } else {
            actions.push(parse_mcp_action(step, Some(hand_id))?);
        }
    }

    let mut options = execution::options(args, hand_id)?;
    if history.is_some()
        && (options.requires_live_execution() || options.expect_timeout_ms.is_some())
    {
        return Err(invalid_arg_error(
            "history actions do not support execution guards",
            Some(hand_id),
        ));
    }

    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    if history.is_none() {
        options.dispatch_before_unix_ms = scheduler::dispatch_before_unix_ms();
    }
    let resp = if let Some(history) = history {
        call_native_history(client, hand_id, history).await?
    } else if options.return_diff
        || options.requires_live_execution()
        || options.expect_timeout_ms.is_some()
    {
        options.actions = actions;
        return execution::execute(client, hand_id, options, true).await;
    } else {
        client
            .batch_hand(hand_id, &ActRequest { actions })
            .await
            .map_err(|err| execution::write_error(&err, hand_id, None))?
    };

    if options.return_diff {
        let diff = client
            .snapshot_hand(
                hand_id,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: options.expected_rev,
                    max_nodes: None,
                    include_text: options.include_text,
                    selector: None,
                    include_iframes: options.include_iframes,
                },
            )
            .await
            .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
        return Ok(json!({
            "hand_id": resp.hand_id,
            "completed_steps": resp.applied,
            "url": resp.url,
            "snapshot_rev": diff.rev,
            "diff": diff.text
        }));
    }

    serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_swarm_run(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave =
        parse_optional_trimmed_str(args, "enclave", None)?.unwrap_or_else(|| "default".to_owned());
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let concurrency = parse_optional_positive_usize(args, "concurrency", None)?.unwrap_or(4);

    let tasks_raw = args
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_arg_error("`swarm_run` requires a `tasks` array", None))?;
    if tasks_raw.is_empty() {
        return Err(invalid_arg_error(
            "`tasks` must contain at least one task specification",
            None,
        ));
    }

    let mut tasks = Vec::with_capacity(tasks_raw.len());
    for (idx, item) in tasks_raw.iter().enumerate() {
        let task = parse_swarm_task_spec(item, idx)?;
        if let Some(task_enclave) = &task.enclave
            && !config.is_enclave_allowed(task_enclave)
        {
            return Err(policy_forbidden_enclave(task_enclave, None));
        }
        tasks.push(task);
    }

    let status = client
        .run_swarm(&SwarmRunRequest {
            concurrency,
            enclave,
            tasks,
        })
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(status).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_swarm_status(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let swarm_id = required_str(args, "swarm_id", None)?;
    let include_results = parse_optional_bool(args, "include_results")?.unwrap_or(true);
    let mut scoped = client
        .get_swarm_with_scope(swarm_id)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    ensure_enclaves_scope_allowed(&format!("swarm `{swarm_id}`"), &scoped.enclaves, config)?;
    if !include_results {
        scoped.status.results.clear();
    }
    serde_json::to_value(scoped.status).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_hand_request_takeover(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    let reason = parse_optional_raw_str(args, "reason", Some(hand_id))?;
    let _category = parse_optional_trimmed_str(args, "category", Some(hand_id))?;
    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    let hand = client
        .takeover_hand(hand_id, &TakeoverRequest { reason })
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    serde_json::to_value(hand).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_close(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    let mode = match args.get("mode") {
        None | Some(Value::Null) => "close",
        Some(raw) => raw.as_str().ok_or_else(|| {
            invalid_arg_error("`mode` must be `close` or `hibernate`", Some(hand_id))
        })?,
    };
    if !matches!(mode, "close" | "hibernate") {
        return Err(invalid_arg_error(
            &format!("invalid `mode` `{mode}`; expected `close` or `hibernate`"),
            Some(hand_id),
        ));
    }
    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    match mode {
        "close" => {
            let hand = client
                .delete_hand(hand_id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(hand)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        "hibernate" => {
            let resp = client
                .hibernate_hand(hand_id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(resp)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        _ => unreachable!(),
    }
}

async fn call_hand_hibernate(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;
    let reason = parse_optional_trimmed_str(args, "reason", Some(hand_id))?;
    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    let hand = client
        .hibernate_hand_with_reason(hand_id, reason.as_deref())
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    serde_json::to_value(hand).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_hand_migrate(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let hand_id = required_str(args, "hand_id", None)?;

    let mode_str = get_non_null_alias(args, "to", "target_mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid_arg_error(
                "missing required string argument `to` (or `target_mode`); expected `eco` or `full`",
                Some(hand_id),
            )
        })?;
    let target_mode = match mode_str.to_ascii_lowercase().as_str() {
        "eco" => EngineMode::Eco,
        "full" => EngineMode::Full,
        other => {
            return Err(invalid_arg_error(
                &format!("invalid target engine mode `{other}`; expected `eco` or `full`"),
                Some(hand_id),
            ));
        }
    };

    let target_engine = match get_non_null_alias(args, "engine", "target_engine") {
        None => None,
        Some(raw) => {
            let s = raw
                .as_str()
                .ok_or_else(|| invalid_arg_error("`engine` must be a string", Some(hand_id)))?;
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let reason = parse_optional_trimmed_str(args, "reason", Some(hand_id))?;

    ensure_hand_enclave_allowed(hand_id, config, client).await?;

    let req = MigrateHandRequest {
        target_mode,
        target_engine,
        reason,
    };
    let resp = client
        .migrate_hand(hand_id, &req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
    serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
}

async fn call_dag_run(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave =
        parse_optional_trimmed_str(args, "enclave", None)?.unwrap_or_else(|| "default".to_owned());
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let name =
        parse_optional_trimmed_str(args, "name", None)?.unwrap_or_else(|| "mcp-dag".to_owned());

    let max_parallel = parse_optional_positive_usize(args, "max_parallel", None)?;

    let nodes = args
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_arg_error("`dag_run` requires a `nodes` array", None))?;
    if nodes.is_empty() {
        return Err(invalid_arg_error(
            "`nodes` must contain at least one DAG node",
            None,
        ));
    }

    for node in nodes {
        if let Some(node_enclave) = node
            .get("enclave")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !config.is_enclave_allowed(node_enclave)
        {
            return Err(policy_forbidden_enclave(node_enclave, None));
        }
        if let Some(kind_enclave) = node
            .get("kind")
            .and_then(|kind| kind.get("enclave"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !config.is_enclave_allowed(kind_enclave)
        {
            return Err(policy_forbidden_enclave(kind_enclave, None));
        }
    }

    let req = DagRunRequest {
        name,
        enclave: Some(enclave),
        max_parallel,
        nodes: nodes.clone(),
    };
    let run = client
        .create_dag_run(&req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(run).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_dag_approve(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let run_id = required_str(args, "run_id", None)?;
    let node_id = get_non_null_alias(args, "node_id", "node")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid_arg_error(
                "missing required string argument `node_id` (or `node`)",
                None,
            )
        })?
        .to_owned();
    let approved = parse_optional_bool(args, "approved")?.unwrap_or(true);
    let note = parse_optional_trimmed_str(args, "note", None)?;

    if config.has_enclave_policy() {
        let existing_run = client
            .get_dag_run(run_id)
            .await
            .map_err(|err| cli_error_to_mcp(&err, None))?;
        ensure_enclaves_scope_allowed(
            &format!("DAG run `{run_id}`"),
            &existing_run.enclaves,
            config,
        )?;
    }

    let req = DagApproveRequest {
        node_id,
        approved,
        note,
    };
    let run = client
        .approve_dag_node(run_id, &req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(run).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_sahasra_engines_matrix(client: &DaemonClient) -> Result<Value, McpToolErrorPayload> {
    let report = client
        .get_engine_matrix()
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(report).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_sahasra_audit_export(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let format = match args.get("format") {
        None | Some(Value::Null) => "jsonl",
        Some(raw) => {
            let Some(fmt_str) = raw.as_str() else {
                return Err(invalid_arg_error(
                    "`format` must be a string (`jsonl` or `csv`)",
                    None,
                ));
            };
            match fmt_str.trim().to_ascii_lowercase().as_str() {
                "jsonl" => "jsonl",
                "csv" => "csv",
                other => {
                    return Err(invalid_arg_error(
                        &format!(
                            "invalid audit export `format` `{other}`; expected `jsonl` or `csv`"
                        ),
                        None,
                    ));
                }
            }
        }
    };

    let enclave = match args.get("enclave") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let Some(enclave_str) = raw.as_str() else {
                return Err(invalid_arg_error("`enclave` must be a string", None));
            };
            let trimmed = enclave_str.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
    };
    if let Some(requested_enclave) = enclave {
        if !config.is_enclave_allowed(requested_enclave) {
            return Err(policy_forbidden_enclave(requested_enclave, None));
        }
    } else if config.has_enclave_policy() {
        return Err(McpToolErrorPayload {
            code: "POLICY_FORBIDDEN".to_owned(),
            message:
                "unscoped audit export is not permitted when `--enclave-allow` policy is active"
                    .to_owned(),
            hand_id: None,
            execution: None,
            snapshot_rev: None,
            suggested_action:
                "Pass an explicit `enclave` granted in `--enclave-allow` when exporting audit logs."
                    .to_owned(),
        });
    }

    let limit = match args.get("limit") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let parsed = raw
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| invalid_arg_error("`limit` must be a positive integer", None))?;
            if parsed == 0 {
                return Err(invalid_arg_error("`limit` must be at least 1", None));
            }
            Some(parsed)
        }
    };

    let export = client
        .export_audit(format, enclave, limit)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(export).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_sahasra_api_invoke(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave = match args.get("enclave") {
        None | Some(Value::Null) => "default".to_owned(),
        Some(raw) => {
            let Some(s) = raw.as_str() else {
                return Err(invalid_arg_error("`enclave` must be a string", None));
            };
            let trimmed = s.trim();
            if trimmed.is_empty() {
                "default".to_owned()
            } else {
                trimmed.to_owned()
            }
        }
    };
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let hand_id = parse_optional_trimmed_str(args, "hand_id", None)?;
    if let Some(hid) = hand_id.as_deref() {
        ensure_hand_enclave_allowed(hid, config, client).await?;
    }
    let request = parse_mcp_api_request_spec(args, hand_id.as_deref())?;
    let req = InvokeApiHandRequest {
        enclave: Some(enclave),
        hand_id: hand_id.clone(),
        request,
    };
    let resp = client
        .invoke_api_hand(&req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, hand_id.as_deref()))?;
    serde_json::to_value(resp)
        .map_err(|err| internal_mcp_error(&err.to_string(), hand_id.as_deref()))
}

fn parse_mcp_api_request_spec(
    args: &Value,
    hand_id: Option<&str>,
) -> Result<ApiRequestSpec, McpToolErrorPayload> {
    let method_str = match args.get("method") {
        None | Some(Value::Null) => "GET",
        Some(raw) => raw.as_str().ok_or_else(|| {
            invalid_arg_error(
                "`method` must be one of GET, POST, PUT, PATCH, DELETE, HEAD",
                hand_id,
            )
        })?,
    };
    let method = match method_str.trim().to_ascii_uppercase().as_str() {
        "GET" => ApiHttpMethod::Get,
        "POST" => ApiHttpMethod::Post,
        "PUT" => ApiHttpMethod::Put,
        "PATCH" => ApiHttpMethod::Patch,
        "DELETE" => ApiHttpMethod::Delete,
        "HEAD" => ApiHttpMethod::Head,
        other => {
            return Err(invalid_arg_error(
                &format!(
                    "invalid HTTP `method` `{other}`; expected GET, POST, PUT, PATCH, DELETE, or HEAD"
                ),
                hand_id,
            ));
        }
    };

    let url = required_str(args, "url", hand_id)?.trim().to_owned();
    let headers = parse_mcp_headers(args.get("headers"), hand_id)?;
    let body = args.get("body").filter(|v| !v.is_null()).cloned();

    let graphql_query = match args.get("graphql_query") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let Some(query) = raw.as_str() else {
                return Err(invalid_arg_error(
                    "`graphql_query` must be a string",
                    hand_id,
                ));
            };
            if query.trim().is_empty() {
                return Err(invalid_arg_error(
                    "`graphql_query` must not be empty",
                    hand_id,
                ));
            }
            Some(query.to_owned())
        }
    };
    let graphql_variables = args
        .get("graphql_variables")
        .filter(|v| !v.is_null())
        .cloned();
    let timeout_ms = parse_optional_positive_u64(args, "timeout_ms", hand_id)?;
    let max_response_bytes = parse_optional_positive_usize(args, "max_response_bytes", hand_id)?;

    Ok(ApiRequestSpec {
        method,
        url,
        headers,
        body,
        graphql_query,
        graphql_variables,
        timeout_ms,
        max_response_bytes,
    })
}

fn parse_optional_trimmed_str(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<String>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let Some(s) = raw.as_str() else {
                return Err(invalid_arg_error(
                    &format!("`{field}` must be a string"),
                    hand_id,
                ));
            };
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
    }
}

async fn call_sahasra_fleet_status(client: &DaemonClient) -> Result<Value, McpToolErrorPayload> {
    let snapshot = client
        .get_fleet_nodes()
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(snapshot).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

fn build_schedule_watch_trigger(args: &Value) -> Result<WatchTriggerDto, McpToolErrorPayload> {
    if let Some(run_at) = parse_optional_trimmed_str(args, "run_at", None)? {
        return Ok(WatchTriggerDto::At {
            run_at,
            prewarm_secs: parse_optional_u64(args, "prewarm_secs", None)?.unwrap_or(15),
        });
    }

    let condition = if let Some(needle) = parse_optional_trimmed_str(args, "until_text", None)? {
        WatchConditionDto::TextContains {
            needle,
            case_sensitive: false,
        }
    } else if let Some(needle) = parse_optional_trimmed_str(args, "until_absent", None)? {
        WatchConditionDto::TextAbsent {
            needle,
            case_sensitive: false,
        }
    } else {
        WatchConditionDto::Always
    };

    Ok(WatchTriggerDto::Poll {
        interval_ms: parse_optional_u64(args, "interval_ms", None)?.unwrap_or(2_000),
        max_attempts: parse_optional_positive_u32(args, "max_attempts", None)?,
        watch_mode: EngineMode::Eco,
        condition,
    })
}

async fn call_sahasra_schedule_watch(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid_arg_error(
                "`sahasra_schedule_watch` requires a non-empty `url` string",
                None,
            )
        })?
        .to_owned();
    let name = parse_optional_trimmed_str(args, "name", None)?
        .unwrap_or_else(|| "mcp-order-watch".to_owned());
    let enclave =
        parse_optional_trimmed_str(args, "enclave", None)?.unwrap_or_else(|| "default".to_owned());
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let existing_hand_id = parse_optional_trimmed_str(args, "hand_id", None)?;
    if let Some(hand_id) = existing_hand_id.as_deref() {
        ensure_hand_enclave_allowed(hand_id, config, client).await?;
    }

    let trigger = build_schedule_watch_trigger(args)?;
    let pre_payment_actions = parse_optional_string_array(args, "clicks")?
        .into_iter()
        .map(|s| WatchActionStepDto::ClickText {
            name_contains: s,
            role: None,
        })
        .collect();

    let execution_profile = parse_mcp_execution_profile(args)?;
    let calibrate_server_clock = parse_optional_bool(args, "calibrate_server_clock")?;
    let protocol_probe = parse_mcp_protocol_probe(args.get("protocol_probe"))?;
    let protocol_action = parse_mcp_protocol_action(args.get("protocol_action"))?;
    let script_name = parse_optional_trimmed_str(args, "script_name", None)?;
    let script_pipeline = parse_optional_json_object(args, "script_pipeline", None)?;
    let script_vars = parse_mcp_string_map(args.get("script_vars"), "script_vars", None)?;
    let notify_desktop = parse_optional_bool(args, "notify_desktop")?.unwrap_or(true);

    let req = CreateScheduleRequestDto {
        name,
        enclave: Some(enclave),
        url,
        existing_hand_id,
        trigger,
        pre_payment_actions,
        handoff_mode: "wait_for_human_payment".to_owned(),
        notify_desktop,
        captcha_guard_keywords: Vec::new(),
        execution_profile,
        calibrate_server_clock,
        protocol_probe,
        protocol_action,
        script_name,
        script_pipeline,
        script_vars,
    };
    let created = client
        .create_schedule(&req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(created).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

fn parse_mcp_execution_profile(
    args: &Value,
) -> Result<Option<ScheduleExecutionProfileDto>, McpToolErrorPayload> {
    let Some(raw) = args.get("execution_profile").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(profile_str) = raw.as_str() else {
        return Err(invalid_arg_error(
            "`execution_profile` must be one of `standard_browser`, `turbo_browser`, `hybrid_protocol`, or `script_pipeline`",
            None,
        ));
    };
    match profile_str.trim().to_ascii_lowercase().as_str() {
        "standard_browser" | "standard" => Ok(Some(ScheduleExecutionProfileDto::StandardBrowser)),
        "turbo_browser" | "turbo" => Ok(Some(ScheduleExecutionProfileDto::TurboBrowser)),
        "hybrid_protocol" | "hybrid" => Ok(Some(ScheduleExecutionProfileDto::HybridProtocol)),
        "script_pipeline" | "script" => Ok(Some(ScheduleExecutionProfileDto::ScriptPipeline)),
        other => Err(invalid_arg_error(
            &format!(
                "invalid `execution_profile` `{other}`; expected `standard_browser`, `turbo_browser`, `hybrid_protocol`, or `script_pipeline`"
            ),
            None,
        )),
    }
}

fn parse_mcp_protocol_probe(
    raw: Option<&Value>,
) -> Result<Option<ProtocolProbeDto>, McpToolErrorPayload> {
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if !val.is_object() {
        return Err(invalid_arg_error(
            "`protocol_probe` must be a JSON object with a non-empty `url` field",
            None,
        ));
    }
    let url = required_str(val, "url", None)?.trim().to_owned();
    let method = parse_optional_trimmed_str(val, "method", None)?;
    let headers = parse_mcp_headers(val.get("headers"), None)?;
    let match_json_path = parse_optional_trimmed_str(val, "match_json_path", None)?;
    let match_contains = parse_optional_trimmed_str(val, "match_contains", None)?;
    let absent_contains = parse_optional_trimmed_str(val, "absent_contains", None)?;
    let respect_etag = parse_optional_bool(val, "respect_etag")?;

    Ok(Some(ProtocolProbeDto {
        url,
        method,
        headers,
        match_json_path,
        match_contains,
        absent_contains,
        respect_etag,
    }))
}

fn parse_mcp_protocol_action(
    raw: Option<&Value>,
) -> Result<Option<ProtocolActionDto>, McpToolErrorPayload> {
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if !val.is_object() {
        return Err(invalid_arg_error(
            "`protocol_action` must be a JSON object with a non-empty `url` field",
            None,
        ));
    }
    let url = required_str(val, "url", None)?.trim().to_owned();
    let method = parse_optional_trimmed_str(val, "method", None)?;
    let headers = parse_mcp_headers(val.get("headers"), None)?;
    let body = match val.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(invalid_arg_error(
                "`protocol_action.body` must be a string",
                None,
            ));
        }
    };
    let extract_checkout_url_json_path =
        parse_optional_trimmed_str(val, "extract_checkout_url_json_path", None)?;
    let extract_order_id_json_path =
        parse_optional_trimmed_str(val, "extract_order_id_json_path", None)?;
    let expected_status_min = parse_optional_http_status(val, "expected_status_min")?;
    let expected_status_max = parse_optional_http_status(val, "expected_status_max")?;

    Ok(Some(ProtocolActionDto {
        url,
        method,
        headers,
        body,
        extract_checkout_url_json_path,
        extract_order_id_json_path,
        expected_status_min,
        expected_status_max,
    }))
}

fn parse_optional_bool(args: &Value, field: &str) -> Result<Option<bool>, McpToolErrorPayload> {
    parse_optional_bool_for(args, field, None)
}

fn parse_optional_http_status(
    args: &Value,
    field: &str,
) -> Result<Option<u16>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .filter(|&code| (100..=599).contains(&code))
                .ok_or_else(|| {
                    invalid_arg_error(
                        &format!("`{field}` must be an HTTP status integer between 100 and 599"),
                        None,
                    )
                })?;
            Ok(Some(parsed))
        }
    }
}

async fn call_sahasra_system_update(
    args: &Value,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let action = required_str(args, "action", None)?
        .trim()
        .to_ascii_lowercase();
    match action.as_str() {
        "status" => {
            let status = client
                .ota_status()
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(status).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "check" => {
            let channel = parse_mcp_ota_channel(args)?;
            let manifest_url = parse_optional_trimmed_str(args, "manifest_url", None)?;
            let resp = client
                .ota_check(&OtaCheckRequest {
                    channel,
                    manifest_url,
                })
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "stage" => {
            let version = parse_optional_trimmed_str(args, "version", None)?;
            let artifact_url = parse_optional_trimmed_str(args, "artifact_url", None)?;
            let sha256 = parse_optional_trimmed_str(args, "sha256", None)?;
            let signature_b64 = match parse_optional_trimmed_str(args, "signature_b64", None)? {
                Some(sig) => Some(sig),
                None => parse_optional_trimmed_str(args, "signature", None)?,
            };
            let manifest_url = parse_optional_trimmed_str(args, "manifest_url", None)?;
            let public_key_b64 = match parse_optional_trimmed_str(args, "public_key_b64", None)? {
                Some(pk) => Some(pk),
                None => parse_optional_trimmed_str(args, "public_key", None)?,
            };
            let resp = client
                .ota_stage(&OtaStageRequest {
                    version,
                    artifact_url,
                    sha256,
                    signature_b64,
                    manifest_url,
                    public_key_b64,
                })
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "apply" => {
            let defer_while_busy = parse_optional_bool(args, "defer_while_busy")?;
            let force = parse_optional_bool(args, "force")?;
            let dry_run = parse_optional_bool(args, "dry_run")?;
            let resp = client
                .ota_apply(&OtaApplyRequest {
                    defer_while_busy,
                    force,
                    dry_run,
                })
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "rollback" => {
            let resp = client
                .ota_rollback()
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "policy_get" => {
            let policy = client
                .ota_get_policy()
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(policy).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "policy_set" => call_sahasra_system_update_policy_set(args, client).await,
        other => Err(invalid_arg_error(
            &format!(
                "invalid `action` `{other}`; expected `status`, `check`, `stage`, `apply`, `rollback`, `policy_get`, or `policy_set`"
            ),
            None,
        )),
    }
}

async fn call_sahasra_system_update_policy_set(
    args: &Value,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enabled = parse_optional_bool(args, "enabled")?;
    let check_interval_secs = parse_optional_positive_u64(args, "check_interval_secs", None)?;
    let auto_stage = parse_optional_bool(args, "auto_stage")?;
    let auto_apply_when_idle = parse_optional_bool(args, "auto_apply_when_idle")?;
    let channel = parse_mcp_ota_channel(args)?;
    let manifest_url_override = match args.get("manifest_url") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(trimmed.to_owned()))
            }
        }
        Some(_) => {
            return Err(invalid_arg_error(
                "`manifest_url` must be a string or null",
                None,
            ));
        }
    };
    let require_ed25519_signature = parse_optional_bool(args, "require_ed25519_signature")?;

    let mut policy = client
        .ota_get_policy()
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    if let Some(v) = enabled {
        policy.enabled = v;
    }
    if let Some(secs) = check_interval_secs {
        policy.check_interval_secs = secs;
    }
    if let Some(v) = auto_stage {
        policy.auto_stage = v;
    }
    if let Some(v) = auto_apply_when_idle {
        policy.auto_apply_when_idle = v;
    }
    if let Some(ch) = channel {
        policy.channel = ch;
    }
    if let Some(manifest_opt) = manifest_url_override {
        policy.manifest_url = manifest_opt;
    }
    if let Some(v) = require_ed25519_signature {
        policy.require_ed25519_signature = v;
    }

    let updated = client
        .ota_set_policy(&policy)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(updated).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

fn parse_mcp_ota_channel(args: &Value) -> Result<Option<OtaChannelDto>, McpToolErrorPayload> {
    let Some(raw) = args.get("channel").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(channel_str) = raw.as_str() else {
        return Err(invalid_arg_error(
            "`channel` must be one of `stable`, `beta`, or `nightly`",
            None,
        ));
    };
    match channel_str.trim().to_ascii_lowercase().as_str() {
        "stable" => Ok(Some(OtaChannelDto::Stable)),
        "beta" => Ok(Some(OtaChannelDto::Beta)),
        "nightly" => Ok(Some(OtaChannelDto::Nightly)),
        other => Err(invalid_arg_error(
            &format!("invalid `channel` `{other}`; expected `stable`, `beta`, or `nightly`"),
            None,
        )),
    }
}

async fn call_sahasra_system_reload(
    args: &Value,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let config_path = parse_optional_trimmed_str(args, "config_path", None)?;
    let enclaves_dir = parse_optional_trimmed_str(args, "enclaves_dir", None)?;
    let resp = client
        .system_reload(&ConfigReloadRequest {
            config_path,
            enclaves_dir,
        })
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(resp).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_sahasra_script_run(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let enclave =
        parse_optional_trimmed_str(args, "enclave", None)?.unwrap_or_else(|| "default".to_owned());
    if !config.is_enclave_allowed(&enclave) {
        return Err(policy_forbidden_enclave(&enclave, None));
    }

    let script_name = parse_optional_trimmed_str(args, "script_name", None)?;
    let kind = parse_mcp_script_kind(args)?;
    let content = parse_optional_raw_str(args, "content", None)?;
    let pipeline = parse_optional_json_object(args, "pipeline", None)?;
    if script_name.is_none() && content.is_none() && pipeline.is_none() {
        return Err(invalid_arg_error(
            "`sahasra_script_run` requires at least one of `script_name`, `content`, or `pipeline`",
            None,
        ));
    }

    let source_hand_id = parse_optional_trimmed_str(args, "source_hand_id", None)?;
    if let Some(hand_id) = source_hand_id.as_deref() {
        ensure_hand_enclave_allowed(hand_id, config, client).await?;
    }

    let vars = parse_mcp_string_map(args.get("vars"), "vars", None)?;
    let timeout_ms = parse_optional_positive_u64(args, "timeout_ms", None)?;
    let materialize_browser_on_handoff =
        parse_optional_bool(args, "materialize_browser_on_handoff")?;
    let notify_desktop = parse_optional_bool(args, "notify_desktop")?;

    let req = ScriptRunRequest {
        script_name,
        kind,
        content,
        pipeline,
        enclave: Some(enclave),
        source_hand_id,
        vars,
        timeout_ms,
        materialize_browser_on_handoff,
        notify_desktop,
    };
    let result = client
        .run_script(&req)
        .await
        .map_err(|err| cli_error_to_mcp(&err, None))?;
    serde_json::to_value(result).map_err(|err| internal_mcp_error(&err.to_string(), None))
}

async fn call_sahasra_script_manage(
    args: &Value,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let action = required_str(args, "action", None)?
        .trim()
        .to_ascii_lowercase();
    match action.as_str() {
        "list" => {
            let scripts = client
                .list_scripts()
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(scripts).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "get" => {
            let name = required_str(args, "name", None)?.trim();
            let record = client
                .get_script(name)
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(record).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "save" => {
            let name = required_str(args, "name", None)?.trim().to_owned();
            let kind = parse_mcp_script_kind(args)?.ok_or_else(|| {
                invalid_arg_error(
                    "`sahasra_script_manage` with `action: \"save\"` requires `kind` (`protocol_pipeline`, `python`, `bun`, `node`, or `shell`)",
                    None,
                )
            })?;
            let description = parse_optional_trimmed_str(args, "description", None)?;
            let content = parse_optional_raw_str(args, "content", None)?;
            let pipeline = parse_optional_json_object(args, "pipeline", None)?;
            if content.is_none() && pipeline.is_none() {
                return Err(invalid_arg_error(
                    "`sahasra_script_manage` with `action: \"save\"` requires `content` or `pipeline`",
                    None,
                ));
            }
            let tags = parse_optional_string_array(args, "tags")?;
            let req = UpsertScriptRequest {
                name,
                kind,
                description,
                content,
                pipeline,
                tags,
            };
            let saved = client
                .save_script(&req)
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(saved).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        "delete" => {
            let name = required_str(args, "name", None)?.trim();
            let deleted = client
                .delete_script(name)
                .await
                .map_err(|err| cli_error_to_mcp(&err, None))?;
            serde_json::to_value(deleted).map_err(|err| internal_mcp_error(&err.to_string(), None))
        }
        other => Err(invalid_arg_error(
            &format!("invalid `action` `{other}`; expected `list`, `get`, `save`, or `delete`"),
            None,
        )),
    }
}

async fn call_sahasra_script_record(
    args: &Value,
    config: &McpConfig,
    client: &DaemonClient,
) -> Result<Value, McpToolErrorPayload> {
    let action = required_str(args, "action", None)?
        .trim()
        .to_ascii_lowercase();
    let raw_hand_id = required_str(args, "hand_id", None)?;
    let hand_id = validate_hand_path_segment(raw_hand_id)
        .map_err(|err| invalid_arg_error(&err.to_string(), Some(raw_hand_id)))?;

    match action.as_str() {
        "start" => {
            let include_hosts = parse_optional_string_array(args, "include_hosts")?;
            let ignore_static_assets =
                parse_optional_bool(args, "ignore_static_assets")?.unwrap_or(true);
            let max_entries = parse_optional_positive_usize(args, "max_entries", Some(hand_id))?;

            ensure_hand_enclave_allowed(hand_id, config, client).await?;
            let req = StartScriptRecordingRequest {
                include_hosts,
                ignore_static_assets,
                max_entries,
            };
            let status = client
                .start_script_recording(hand_id, &req)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(status)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        "status" => {
            ensure_hand_enclave_allowed(hand_id, config, client).await?;
            let status = client
                .get_script_recording_status(hand_id)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(status)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        "stop" => {
            let script_name = parse_optional_trimmed_str(args, "script_name", Some(hand_id))?;
            let description = parse_optional_trimmed_str(args, "description", Some(hand_id))?;
            let save_script = parse_optional_bool(args, "save_script")?.unwrap_or(false);
            let save_cookies_to_vault =
                parse_optional_bool(args, "save_cookies_to_vault")?.unwrap_or(true);
            let vault_session_key =
                parse_optional_trimmed_str(args, "vault_session_key", Some(hand_id))?;
            let min_status = parse_optional_http_status(args, "min_status")?;
            let max_status = parse_optional_http_status(args, "max_status")?;
            if let (Some(min), Some(max)) = (min_status, max_status)
                && min > max
            {
                return Err(invalid_arg_error(
                    "`min_status` must not exceed `max_status`",
                    Some(hand_id),
                ));
            }

            ensure_hand_enclave_allowed(hand_id, config, client).await?;
            let req = StopScriptRecordingRequest {
                script_name,
                description,
                save_script,
                save_cookies_to_vault,
                vault_session_key,
                min_status,
                max_status,
            };
            let resp = client
                .stop_script_recording(hand_id, &req)
                .await
                .map_err(|err| cli_error_to_mcp(&err, Some(hand_id)))?;
            serde_json::to_value(resp)
                .map_err(|err| internal_mcp_error(&err.to_string(), Some(hand_id)))
        }
        other => Err(invalid_arg_error(
            &format!("invalid `action` `{other}`; expected `start`, `status`, or `stop`"),
            Some(hand_id),
        )),
    }
}

fn parse_mcp_script_kind(args: &Value) -> Result<Option<ScriptKindDto>, McpToolErrorPayload> {
    let Some(raw) = args.get("kind").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(kind_str) = raw.as_str() else {
        return Err(invalid_arg_error(
            "`kind` must be one of `protocol_pipeline`, `python`, `bun`, `node`, or `shell`",
            None,
        ));
    };
    match kind_str.trim().to_ascii_lowercase().as_str() {
        "protocol_pipeline" | "pipeline" => Ok(Some(ScriptKindDto::ProtocolPipeline)),
        "python" | "py" => Ok(Some(ScriptKindDto::Python)),
        "bun" => Ok(Some(ScriptKindDto::Bun)),
        "node" | "nodejs" => Ok(Some(ScriptKindDto::Node)),
        "shell" | "sh" => Ok(Some(ScriptKindDto::Shell)),
        other => Err(invalid_arg_error(
            &format!(
                "invalid script `kind` `{other}`; expected `protocol_pipeline`, `python`, `bun`, `node`, or `shell`"
            ),
            None,
        )),
    }
}

fn parse_optional_raw_str(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<String>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(invalid_arg_error(
            &format!("`{field}` must be a string"),
            hand_id,
        )),
    }
}

fn parse_optional_json_object(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<Value>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) if val.is_object() => Ok(Some(val.clone())),
        Some(_) => Err(invalid_arg_error(
            &format!("`{field}` must be a JSON object"),
            hand_id,
        )),
    }
}

fn parse_optional_string_array(
    args: &Value,
    field: &str,
) -> Result<Vec<String>, McpToolErrorPayload> {
    let Some(raw) = args.get(field).filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(arr) = raw.as_array() else {
        return Err(invalid_arg_error(
            &format!("`{field}` must be an array of strings"),
            None,
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(invalid_arg_error(
                &format!("all entries in `{field}` must be strings"),
                None,
            ));
        };
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn parse_mcp_string_map(
    raw: Option<&Value>,
    field: &str,
    hand_id: Option<&str>,
) -> Result<BTreeMap<String, String>, McpToolErrorPayload> {
    let mut result = BTreeMap::new();
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(result);
    };
    let Some(map) = val.as_object() else {
        return Err(invalid_arg_error(
            &format!("`{field}` must be a JSON object mapping keys to string values"),
            hand_id,
        ));
    };
    for (key, value) in map {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(invalid_arg_error(
                &format!("`{field}` contains an empty key"),
                hand_id,
            ));
        }
        let Some(str_val) = value.as_str() else {
            return Err(invalid_arg_error(
                &format!("`{field}.{trimmed_key}` value must be a string"),
                hand_id,
            ));
        };
        result.insert(trimmed_key.to_owned(), str_val.to_owned());
    }
    Ok(result)
}

fn parse_mcp_headers(
    raw: Option<&Value>,
    hand_id: Option<&str>,
) -> Result<BTreeMap<String, String>, McpToolErrorPayload> {
    let mut headers = BTreeMap::new();
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(headers);
    };
    let Some(map) = val.as_object() else {
        return Err(invalid_arg_error(
            "`headers` must be a JSON object mapping header names to string values",
            hand_id,
        ));
    };
    for (key, value) in map {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() {
            return Err(invalid_arg_error(
                "`headers` contains an empty header name",
                hand_id,
            ));
        }
        let Some(str_val) = value.as_str() else {
            return Err(invalid_arg_error(
                &format!("header `{trimmed_key}` value must be a string"),
                hand_id,
            ));
        };
        headers.insert(trimmed_key.to_owned(), str_val.to_owned());
    }
    Ok(headers)
}

fn parse_optional_positive_u64(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<u64>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw.as_u64().ok_or_else(|| {
                invalid_arg_error(&format!("`{field}` must be a positive integer"), hand_id)
            })?;
            if parsed == 0 {
                return Err(invalid_arg_error(
                    &format!("`{field}` must be at least 1"),
                    hand_id,
                ));
            }
            Ok(Some(parsed))
        }
    }
}

fn parse_optional_positive_usize(
    args: &Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<usize>, McpToolErrorPayload> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => {
            let parsed = raw
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| {
                    invalid_arg_error(&format!("`{field}` must be a positive integer"), hand_id)
                })?;
            if parsed == 0 {
                return Err(invalid_arg_error(
                    &format!("`{field}` must be at least 1"),
                    hand_id,
                ));
            }
            Ok(Some(parsed))
        }
    }
}

fn parse_mcp_action(val: &Value, hand_id: Option<&str>) -> Result<ActKind, McpToolErrorPayload> {
    if val.get("kind").is_some() {
        let kind = serde_json::from_value::<ActKind>(val.clone()).map_err(|_| {
            invalid_arg_error("invalid wire action or unsupported options", hand_id)
        })?;
        return validate_wire_mcp_action(execution::checked(kind, hand_id)?, val, hand_id);
    }

    let action = val.get("action").and_then(Value::as_str).ok_or_else(|| {
        invalid_arg_error("action object requires string `action` or `kind`", hand_id)
    })?;
    execution::validate_step(val, action, hand_id)?;

    match action {
        "navigate" | "goto" => {
            let url = required_str(val, "url", hand_id)?.to_owned();
            Ok(ActKind::Navigate { url })
        }
        "click" => execution::click(val, hand_id),
        "drag" => parse_mcp_drag_action(val, hand_id),
        "type" | "fill" | "wait_for_value" => parse_text_action(val, action, hand_id),
        "clear" => Ok(ActKind::Clear {
            handle: required_action_handle(val, "`clear`", hand_id)?,
        }),
        "check" => Ok(ActKind::Check {
            handle: required_action_handle(val, "`check`", hand_id)?,
        }),
        "uncheck" => Ok(ActKind::Uncheck {
            handle: required_action_handle(val, "`uncheck`", hand_id)?,
        }),
        "focus" => Ok(ActKind::Focus {
            handle: required_action_handle(val, "`focus`", hand_id)?,
        }),
        "double_click" => Ok(ActKind::DoubleClick {
            handle: required_action_handle(val, "`double_click`", hand_id)?,
        }),
        "key" | "press" => {
            let key = required_str(val, "key", hand_id)?.to_owned();
            Ok(ActKind::Key { key })
        }
        "wait" | "wait_ms" => {
            let ms = match get_non_null_alias(val, "ms", "timeout_ms") {
                None => 500,
                Some(raw) => raw.as_u64().ok_or_else(|| {
                    invalid_arg_error("`ms` must be a non-negative integer", hand_id)
                })?,
            };
            Ok(ActKind::WaitMs { ms })
        }
        "eval" => {
            let expression = required_str(val, "expression", hand_id)?.to_owned();
            Ok(ActKind::Eval { expression })
        }
        "hover" => Ok(ActKind::Hover {
            handle: required_action_handle(val, "`hover`", hand_id)?,
        }),
        "select" => {
            let handle = required_action_handle(val, "`select`", hand_id)?;
            let value = get_non_null_alias(val, "value", "text")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid_arg_error("`select` requires `value` or `text`", hand_id))?
                .to_owned();
            Ok(ActKind::Select { handle, value })
        }
        "scroll" => parse_mcp_scroll_action(val, hand_id),
        "upload" => parse_mcp_upload_action(val, hand_id),
        "wait_for_text" | "wait_text" | "wait_for_url" | "wait_url" | "wait_for_selector"
        | "wait_selector" => parse_mcp_wait_action(action, val, hand_id),
        other => Err(invalid_arg_error(
            &format!(
                "unsupported action `{other}`; expected click|drag|double_click|type|fill|clear|check|uncheck|focus|key|press|hover|select|scroll|upload|wait|wait_for_text|wait_for_value|wait_for_url|wait_for_selector|eval|navigate"
            ),
            hand_id,
        )),
    }
}

fn parse_text_action(
    val: &Value,
    action: &str,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    let handle = required_action_handle(val, &format!("`{action}`"), hand_id)?;
    let text = get_non_null_alias(val, "text", "value")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid_arg_error(&format!("`{action}` requires `text` or `value`"), hand_id)
        })?
        .to_owned();
    if action == "wait_for_value" {
        return execution::checked(
            ActKind::WaitForValue {
                handle,
                text,
                stable_ms: parse_optional_u64(val, "stable_ms", hand_id)?.unwrap_or(0),
                timeout_ms: parse_optional_wait_timeout_ms(val, hand_id)?,
            },
            hand_id,
        );
    }
    let submit = parse_optional_bool_for(val, "submit", hand_id)?.unwrap_or(false);
    if action == "fill" {
        if submit {
            return Err(invalid_arg_error(
                "`submit` is available on `type` only",
                hand_id,
            ));
        }
        return match val.get("normalization") {
            None => Ok(ActKind::Fill { handle, text }),
            Some(v) if v == "exact" => Ok(ActKind::Fill { handle, text }),
            Some(v) if v == "digits" => {
                execution::checked(ActKind::FillDigits { handle, text }, hand_id)
            }
            Some(_) => Err(invalid_arg_error(
                "normalization must be exact or digits",
                hand_id,
            )),
        };
    }
    Ok(ActKind::Type {
        handle,
        text,
        submit,
    })
}

fn validate_wire_mcp_action(
    kind: ActKind,
    val: &Value,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    match &kind {
        ActKind::Click { handle }
        | ActKind::Type { handle, .. }
        | ActKind::Fill { handle, .. }
        | ActKind::Clear { handle }
        | ActKind::Check { handle }
        | ActKind::Uncheck { handle }
        | ActKind::Focus { handle }
        | ActKind::DoubleClick { handle }
        | ActKind::Hover { handle }
        | ActKind::Select { handle, .. }
            if handle.trim().is_empty() =>
        {
            return Err(invalid_arg_error(
                "action requires a non-empty `handle`",
                hand_id,
            ));
        }
        ActKind::Upload { handle, files } => {
            if handle.trim().is_empty() {
                return Err(invalid_arg_error(
                    "`upload` requires non-empty `handle`",
                    hand_id,
                ));
            }
            if files.is_empty() || files.iter().any(|f| f.trim().is_empty()) {
                return Err(invalid_arg_error(
                    "`upload` requires a non-empty `files` array of file paths",
                    hand_id,
                ));
            }
        }
        ActKind::Drag {
            handle,
            target_handle,
        } if handle.trim().is_empty() || target_handle.trim().is_empty() => {
            return Err(invalid_arg_error(
                "`drag` requires non-empty `handle` and `target_handle`",
                hand_id,
            ));
        }
        _ => {}
    }
    if matches!(kind, ActKind::Fill { .. })
        && parse_optional_bool_for(val, "submit", hand_id)?.unwrap_or(false)
    {
        return Err(invalid_arg_error(
            "`submit` is available on `type` only",
            hand_id,
        ));
    }
    Ok(kind)
}

fn parse_mcp_drag_action(
    val: &Value,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    let handle = required_action_handle(val, "`drag`", hand_id)?;
    let target_handle = get_non_null_alias(val, "value", "target_ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .ok_or_else(|| {
            invalid_arg_error("`drag` requires non-empty `value` or `target_ref`", hand_id)
        })?
        .to_owned();
    Ok(ActKind::Drag {
        handle,
        target_handle,
    })
}

fn parse_mcp_upload_action(
    val: &Value,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    let handle = required_action_handle(val, "`upload`", hand_id)?;
    let files = match val.get("files") {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                return Err(invalid_arg_error(
                    "`upload` `files` must contain at least one file path",
                    hand_id,
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(path) = item.as_str() else {
                    return Err(invalid_arg_error(
                        "`upload` `files` entries must be strings",
                        hand_id,
                    ));
                };
                if path.trim().is_empty() {
                    return Err(invalid_arg_error(
                        "`upload` `files` entries must not be empty",
                        hand_id,
                    ));
                }
                out.push(path.to_owned());
            }
            out
        }
        Some(Value::String(single)) => {
            if single.trim().is_empty() {
                return Err(invalid_arg_error(
                    "`upload` `files` path must not be empty",
                    hand_id,
                ));
            }
            vec![single.clone()]
        }
        Some(Value::Null) | None => {
            let single = get_non_null_alias(val, "file", "path")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    invalid_arg_error(
                        "`upload` requires `files` (non-empty array of paths) or `file`/`path`",
                        hand_id,
                    )
                })?;
            vec![single.to_owned()]
        }
        Some(_) => {
            return Err(invalid_arg_error(
                "`upload` `files` must be a string array or string path",
                hand_id,
            ));
        }
    };
    Ok(ActKind::Upload { handle, files })
}

fn required_action_handle(
    val: &Value,
    action_label: &str,
    hand_id: Option<&str>,
) -> Result<String, McpToolErrorPayload> {
    get_non_null_alias(val, "ref", "handle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            invalid_arg_error(
                &format!("{action_label} requires non-empty `ref` or `handle`"),
                hand_id,
            )
        })
}

fn parse_mcp_scroll_action(
    val: &Value,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    let handle = match get_non_null_alias(val, "ref", "handle") {
        None => None,
        Some(raw) => {
            let Some(s) = raw.as_str() else {
                return Err(invalid_arg_error(
                    "`scroll` `ref`/`handle` must be a string",
                    hand_id,
                ));
            };
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let horizontal_raw = get_non_null_alias(val, "delta_x", "dx");
    let vertical_raw = get_non_null_alias(val, "delta_y", "dy");
    let horizontal_set = horizontal_raw.is_some();
    let vertical_set = vertical_raw.is_some();
    let delta_x = parse_optional_i32(horizontal_raw, "delta_x", hand_id)?.unwrap_or(0);
    let mut delta_y = parse_optional_i32(vertical_raw, "delta_y", hand_id)?.unwrap_or(0);
    if !horizontal_set && !vertical_set && handle.is_none() {
        delta_y = 400;
    }
    Ok(ActKind::Scroll {
        handle,
        delta_x,
        delta_y,
    })
}

fn parse_mcp_wait_action(
    action: &str,
    val: &Value,
    hand_id: Option<&str>,
) -> Result<ActKind, McpToolErrorPayload> {
    let timeout_ms = parse_optional_wait_timeout_ms(val, hand_id)?;
    match action {
        "wait_for_text" | "wait_text" => {
            let text = required_str(val, "text", hand_id)?.to_owned();
            let absent = parse_optional_bool_for(val, "absent", hand_id)?.unwrap_or(false);
            Ok(ActKind::WaitForText {
                text,
                absent,
                timeout_ms,
            })
        }
        "wait_for_url" | "wait_url" => {
            let pattern = get_non_null_alias(val, "pattern", "url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    invalid_arg_error("`wait_for_url` requires `pattern` or `url`", hand_id)
                })?
                .to_owned();
            Ok(ActKind::WaitForUrl {
                pattern,
                timeout_ms,
            })
        }
        _ => {
            let selector = required_str(val, "selector", hand_id)?.to_owned();
            let state = match val.get("state") {
                None => sahasra_core::SelectorState::Attached,
                Some(_) => required_str(val, "state", hand_id)?
                    .parse()
                    .map_err(|msg| invalid_arg_error(msg, hand_id))?,
            };
            Ok(ActKind::WaitForSelector {
                selector,
                state,
                timeout_ms,
            })
        }
    }
}

fn parse_optional_i32(
    raw: Option<&Value>,
    field: &str,
    hand_id: Option<&str>,
) -> Result<Option<i32>, McpToolErrorPayload> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                invalid_arg_error(&format!("`{field}` must be a 32-bit integer"), hand_id)
            }),
    }
}

fn parse_optional_wait_timeout_ms(
    val: &Value,
    hand_id: Option<&str>,
) -> Result<u64, McpToolErrorPayload> {
    match get_non_null_alias(val, "timeout_ms", "ms") {
        None => Ok(5_000),
        Some(raw) => raw.as_u64().ok_or_else(|| {
            invalid_arg_error("`timeout_ms` must be a non-negative integer", hand_id)
        }),
    }
}

fn parse_swarm_task_spec(val: &Value, index: usize) -> Result<SwarmTaskSpec, McpToolErrorPayload> {
    if let Ok(spec) = serde_json::from_value::<SwarmTaskSpec>(val.clone()) {
        return Ok(spec);
    }

    let id =
        parse_optional_trimmed_str(val, "id", None)?.unwrap_or_else(|| format!("t{}", index + 1));
    let url = required_str(val, "url", None)?.to_owned();
    let name = parse_optional_raw_str(val, "name", None)?;
    let enclave = parse_optional_trimmed_str(val, "enclave", None)?;
    let timeout_secs = parse_optional_positive_u64(val, "timeout_secs", None)?;
    let mut actions = Vec::new();
    if let Some(raw_steps) = get_non_null_alias(val, "actions", "steps") {
        let Some(arr) = raw_steps.as_array() else {
            return Err(invalid_arg_error(
                "swarm task `actions`/`steps` must be an array",
                None,
            ));
        };
        for step in arr {
            actions.push(parse_mcp_action(step, None)?);
        }
    }

    Ok(SwarmTaskSpec {
        id,
        name,
        enclave,
        url,
        actions,
        timeout_secs,
    })
}

fn required_str<'a>(
    obj: &'a Value,
    field: &str,
    hand_id: Option<&str>,
) -> Result<&'a str, McpToolErrorPayload> {
    obj.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            invalid_arg_error(
                &format!("missing required string argument `{field}`"),
                hand_id,
            )
        })
}

fn policy_forbidden_enclave(enclave: &str, hand_id: Option<&str>) -> McpToolErrorPayload {
    McpToolErrorPayload {
        code: "POLICY_FORBIDDEN".to_owned(),
        message: format!("enclave `{enclave}` is not permitted by `--enclave-allow` policy"),
        hand_id: hand_id.map(ToOwned::to_owned),
        execution: None,
        snapshot_rev: None,
        suggested_action:
            "Restrict operations to Enclaves granted in `--enclave-allow` or ask the operator to broaden permissions."
                .to_owned(),
    }
}

fn invalid_arg_error(message: &str, hand_id: Option<&str>) -> McpToolErrorPayload {
    McpToolErrorPayload {
        code: "INVALID_PARAMS".to_owned(),
        message: message.to_owned(),
        hand_id: hand_id.map(ToOwned::to_owned),
        execution: None,
        snapshot_rev: None,
        suggested_action: "Verify tool arguments against the JSON schema from `tools/list`."
            .to_owned(),
    }
}

fn internal_mcp_error(message: &str, hand_id: Option<&str>) -> McpToolErrorPayload {
    McpToolErrorPayload {
        code: "INTERNAL".to_owned(),
        message: message.to_owned(),
        hand_id: hand_id.map(ToOwned::to_owned),
        execution: None,
        snapshot_rev: None,
        suggested_action: "Retry once or inspect `sahasrad` stderr logs.".to_owned(),
    }
}

fn cli_error_to_mcp(err: &CliError, hand_id: Option<&str>) -> McpToolErrorPayload {
    let hand_opt = hand_id.map(ToOwned::to_owned);
    match err {
        CliError::DaemonUnreachable { .. } => McpToolErrorPayload {
            code: "DAEMON_UNREACHABLE".to_owned(),
            message: err.to_string(),
            hand_id: hand_opt,
            execution: None,
            snapshot_rev: None,
            suggested_action: "Ask the operator to run `sahasra start`.".to_owned(),
        },
        CliError::Server(api_err) => {
            let (code, default_action) = match api_err.code {
                ErrorCode::HandNotFound => (
                    "HAND_NOT_FOUND",
                    "Call `hand_list` to verify active Hand IDs.",
                ),
                ErrorCode::NetworkRequestNotFound => (
                    "NETWORK_REQUEST_NOT_FOUND",
                    "List network requests on the current Hand target to find a retained request ID.",
                ),
                ErrorCode::EnclaveNotFound => (
                    "ENCLAVE_NOT_FOUND",
                    "Verify the target Enclave name or use `default`.",
                ),
                ErrorCode::RamBudgetExceeded => (
                    "BUDGET_EXCEEDED",
                    "Call `hand_close(mode=\"hibernate\")` on an idle Hand to reclaim memory.",
                ),
                ErrorCode::PolicyDenied | ErrorCode::NetworkBlocked => (
                    "POLICY_FORBIDDEN",
                    "Stop the blocked operation and notify the human operator of the Enclave policy restriction.",
                ),
                ErrorCode::BrowserNotFound | ErrorCode::ProtocolError => (
                    "ENGINE_TIMEOUT",
                    "Retry or call `hand_snapshot` to inspect current page state.",
                ),
                ErrorCode::LicenseRequired => (
                    "LICENSE_REQUIRED",
                    "Do not retry; inform the user that this feature requires a higher Sahasra edition.",
                ),
                other => (
                    other.as_str(),
                    "Inspect the error message and adjust parameters.",
                ),
            };
            McpToolErrorPayload {
                code: code.to_owned(),
                message: api_err.message.clone(),
                hand_id: hand_opt,
                execution: api_err.execution.clone(),
                snapshot_rev: api_err.execution.as_ref().and_then(|p| p.snapshot_rev),
                suggested_action: api_err
                    .hint
                    .clone()
                    .unwrap_or_else(|| default_action.to_owned()),
            }
        }
        other => McpToolErrorPayload {
            code: other.to_error_body().code,
            message: other.to_string(),
            hand_id: hand_opt,
            execution: None,
            snapshot_rev: None,
            suggested_action: "Check parameters and daemon health.".to_owned(),
        },
    }
}

fn tool_output_ok_result(output: &McpToolOutput) -> Value {
    match output {
        McpToolOutput::Json(value) => tool_ok_result(value),
        McpToolOutput::Content(content) => json!({
            "content": content,
            "isError": false
        }),
    }
}

fn tool_ok_result(value: &Value) -> Value {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": false
    })
}

fn tool_error_result(payload: &McpToolErrorPayload) -> Value {
    let text = serde_json::to_string(payload).unwrap_or_else(|_| {
        "{\"code\":\"INTERNAL\",\"message\":\"serialization error\"}".to_owned()
    });
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": true
    })
}

fn jsonrpc_ok(id: &Value, result: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: &Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// Returns the JSON Schema definitions for all 10 Sahasra MVP MCP tools (`docs/05` §3.3).
pub fn mvp_tool_definitions() -> Vec<Value> {
    let mut defs = hand_core_tool_definitions();
    defs.extend(action_and_swarm_tool_definitions());
    defs
}

/// Returns the JSON Schema definitions for all 25 Sahasra MCP tools
/// (10 MVP + 4 Phase 4–6 + 5 Phase 7 + 2 Wave E + 2 Wave F + 1 Wave G + 1 Wave L).
pub fn all_tool_definitions() -> Vec<Value> {
    let mut defs = mvp_tool_definitions();
    defs.extend(phase456_tool_definitions());
    defs.extend(phase7_tool_definitions());
    defs.extend(wave_e_tool_definitions());
    defs.extend(wave_f_tool_definitions());
    defs.extend(wave_g_tool_definitions());
    defs.extend(wave_l_tool_definitions());
    defs
}

/// Returns the JSON Schema definitions enabled for the selected [`McpProfile`].
pub fn tool_definitions_for_profile(profile: McpProfile) -> Vec<Value> {
    match profile {
        McpProfile::Full => all_tool_definitions(),
        McpProfile::Core => {
            let all = all_tool_definitions();
            CORE_TOOL_NAMES
                .iter()
                .filter_map(|&name| {
                    all.iter()
                        .find(|def| def.get("name").and_then(Value::as_str) == Some(name))
                        .cloned()
                        .map(compact_tool)
                })
                .collect()
        }
    }
}

/// Keep one canonical way to request evidence in the small tool catalog.
/// The wire parser is identical in both profiles. A one-step batch has all
/// the same guard/diff options as a single action.
fn compact_tool(mut tool: Value) -> Value {
    let name = tool["name"].as_str().unwrap_or_default().to_owned();
    if name == "hand_act" {
        tool["description"] = json!("Guard/diff via hand_batch");
    }
    if let Some(fields) = tool["inputSchema"]["properties"].as_object_mut() {
        for field in fields.values_mut().filter_map(Value::as_object_mut) {
            field.remove("default");
        }
        match name.as_str() {
            "hand_act" => {
                // timeout_ms is the canonical spelling for wait in this profile.
                fields.retain(|key, _| !execution::is_call_option(key) && key != "ms");
            }
            "hand_request_takeover" => {
                // The takeover endpoint persists the reason only.
                fields.remove("category");
            }
            "hand_create" => {
                fields.insert("driver".into(), json!({"type":"string"}));
            }
            _ => {}
        }
    }
    tool
}

/// Returns the JSON Schema definitions enabled for the active [`McpConfig`]
/// (applying both `--profile` and `--read-only` filtering).
pub fn tool_definitions_for_config(config: &McpConfig) -> Vec<Value> {
    let mut defs = tool_definitions_for_profile(config.profile);
    if config.read_only {
        defs.retain(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .is_some_and(McpConfig::is_read_only_tool)
        });
    }
    defs
}

fn wave_l_tool_definitions() -> Vec<Value> {
    vec![json!({
        "name": "hand_inspect",
        "description": "Inspect",
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": { "type": "string" },
                "kind": { "enum": ["console", "network", "screenshot", "pdf", "dialog", "tabs", "downloads", "operation"] },
                "operation_id": { "type": "string" },
                "level": { "type": "string" },
                "status_min": { "type": "integer" },
                "url_contains": { "type": "string" },
                "failed_only": { "type": "boolean" },
                "limit": { "type": "integer" },
                "request_id": { "type": "string" },
                "include_body": { "type": "boolean" },
                "full_page": { "type": "boolean" },
                "format": { "enum": ["png", "jpeg"] },
                "quality": { "type": "integer" },
                "selector": { "type": "string" },
                "landscape": { "type": "boolean" },
                "print_background": { "type": "boolean" },
                "scale": { "type": "number" },
                "page_ranges": { "type": "string" },
                "prefer_css_page_size": { "type": "boolean" }
            },
            "required": ["hand_id", "kind"]
        }
    })]
}

fn wave_g_tool_definitions() -> Vec<Value> {
    vec![json!({
        "name": "sahasra_script_record",
        "description": "Record HTTP",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": false,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["start", "status", "stop"] },
                "hand_id": { "type": "string" },
                "include_hosts": { "type": "array", "items": { "type": "string" } },
                "ignore_static_assets": { "type": "boolean", "default": true },
                "max_entries": { "type": "integer", "minimum": 1 },
                "script_name": { "type": "string" },
                "description": { "type": "string" },
                "save_script": { "type": "boolean", "default": false },
                "save_cookies_to_vault": { "type": "boolean", "default": true },
                "vault_session_key": { "type": "string" },
                "min_status": { "type": "integer", "minimum": 100, "maximum": 599 },
                "max_status": { "type": "integer", "minimum": 100, "maximum": 599 }
            },
            "required": ["action", "hand_id"]
        }
    })]
}

fn wave_f_tool_definitions() -> Vec<Value> {
    vec![
        script_run_tool_definition(),
        script_manage_tool_definition(),
    ]
}

fn script_run_tool_definition() -> Value {
    json!({
        "name": "sahasra_script_run",
        "description": "Run script",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "script_name": { "type": "string" },
                "kind": { "type": "string", "enum": ["protocol_pipeline", "python", "bun", "node", "shell"] },
                "content": { "type": "string" },
                "pipeline": { "type": "object" },
                "enclave": { "type": "string", "default": "default" },
                "source_hand_id": { "type": "string" },
                "vars": { "type": "object", "additionalProperties": { "type": "string" } },
                "timeout_ms": { "type": "integer", "minimum": 1 },
                "materialize_browser_on_handoff": { "type": "boolean" },
                "notify_desktop": { "type": "boolean" }
            }
        }
    })
}

fn script_manage_tool_definition() -> Value {
    json!({
        "name": "sahasra_script_manage",
        "description": "Manage scripts",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "get", "save", "delete"] },
                "name": { "type": "string" },
                "kind": { "type": "string", "enum": ["protocol_pipeline", "python", "bun", "node", "shell"] },
                "description": { "type": "string" },
                "content": { "type": "string" },
                "pipeline": { "type": "object" },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["action"]
        }
    })
}

fn wave_e_tool_definitions() -> Vec<Value> {
    vec![
        system_update_tool_definition(),
        system_reload_tool_definition(),
    ]
}

fn system_update_tool_definition() -> Value {
    json!({
        "name": "sahasra_system_update",
        "description": "Manage updates",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "check", "stage", "apply", "rollback", "policy_get", "policy_set"]
                },
                "channel": { "type": "string", "enum": ["stable", "beta", "nightly"] },
                "manifest_url": { "type": "string" },
                "version": { "type": "string" },
                "artifact_url": { "type": "string" },
                "sha256": { "type": "string" },
                "signature_b64": { "type": "string" },
                "public_key_b64": { "type": "string" },
                "defer_while_busy": { "type": "boolean" },
                "force": { "type": "boolean" },
                "dry_run": { "type": "boolean" },
                "enabled": { "type": "boolean" },
                "check_interval_secs": { "type": "integer", "minimum": 1 },
                "auto_stage": { "type": "boolean" },
                "auto_apply_when_idle": { "type": "boolean" },
                "require_ed25519_signature": { "type": "boolean" }
            },
            "required": ["action"]
        }
    })
}

fn system_reload_tool_definition() -> Value {
    json!({
        "name": "sahasra_system_reload",
        "description": "Reload config",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "config_path": { "type": "string" },
                "enclaves_dir": { "type": "string" }
            }
        }
    })
}

fn phase7_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "sahasra_engines_matrix",
            "description": "List engines",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "sahasra_audit_export",
            "description": "Export audit",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "format": { "type": "string", "enum": ["jsonl", "csv"], "default": "jsonl" },
                    "enclave": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1 }
                }
            }
        }),
        api_invoke_tool_definition(),
        json!({
            "name": "sahasra_fleet_status",
            "description": "Fleet status",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        schedule_watch_tool_definition(),
    ]
}

fn api_invoke_tool_definition() -> Value {
    json!({
        "name": "sahasra_api_invoke",
        "description": "HTTP/GraphQL",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "enclave": { "type": "string", "default": "default" },
                "hand_id": { "type": "string" },
                "method": {
                    "type": "string",
                    "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"],
                    "default": "GET"
                },
                "url": { "type": "string" },
                "headers": { "type": "object", "additionalProperties": { "type": "string" } },
                "body": { "description": "JSON body" },
                "graphql_query": { "type": "string" },
                "graphql_variables": { "description": "GraphQL vars" },
                "timeout_ms": { "type": "integer", "minimum": 1 },
                "max_response_bytes": { "type": "integer", "minimum": 1 }
            },
            "required": ["url"]
        }
    })
}

fn schedule_watch_tool_definition() -> Value {
    json!({
        "name": "sahasra_schedule_watch",
        "description": "Schedule watch",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "url": { "type": "string" },
                "enclave": { "type": "string" },
                "hand_id": { "type": "string" },
                "run_at": { "type": "string" },
                "prewarm_secs": { "type": "integer", "minimum": 0 },
                "interval_ms": { "type": "integer", "minimum": 500 },
                "max_attempts": { "type": "integer", "minimum": 1 },
                "until_text": { "type": "string" },
                "until_absent": { "type": "string" },
                "clicks": { "type": "array", "items": { "type": "string" } },
                "notify_desktop": { "type": "boolean" },
                "execution_profile": {
                    "type": "string",
                    "enum": ["standard_browser", "turbo_browser", "hybrid_protocol", "script_pipeline"],
                    "default": "standard_browser"
                },
                "calibrate_server_clock": { "type": "boolean" },
                "protocol_probe": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string" },
                        "method": { "type": "string" },
                        "headers": { "type": "object", "additionalProperties": { "type": "string" } },
                        "match_json_path": { "type": "string" },
                        "match_contains": { "type": "string" },
                        "absent_contains": { "type": "string" },
                        "respect_etag": { "type": "boolean" }
                    },
                    "required": ["url"]
                },
                "protocol_action": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string" },
                        "method": { "type": "string" },
                        "headers": { "type": "object", "additionalProperties": { "type": "string" } },
                        "body": { "type": "string" },
                        "extract_checkout_url_json_path": { "type": "string" },
                        "extract_order_id_json_path": { "type": "string" },
                        "expected_status_min": { "type": "integer", "minimum": 100, "maximum": 599 },
                        "expected_status_max": { "type": "integer", "minimum": 100, "maximum": 599 }
                    },
                    "required": ["url"]
                },
                "script_name": { "type": "string" },
                "script_pipeline": { "type": "object" },
                "script_vars": { "type": "object", "additionalProperties": { "type": "string" } }
            },
            "required": ["url"]
        }
    })
}

// Advertise the canonical migration fields (to, engine) once. The parser
// continues to accept target_mode and target_engine from older clients.
fn phase456_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "hand_hibernate",
            "description": "Hibernate",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["hand_id"]
            }
        }),
        json!({
            "name": "hand_migrate",
            "description": "Migrate",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "to": { "enum": ["eco", "full"] },
                    "engine": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["hand_id", "to"]
            }
        }),
        json!({
            "name": "dag_run",
            "description": "Run workflow",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "default": "mcp-dag" },
                    "enclave": { "type": "string", "default": "default" },
                    "max_parallel": { "type": "integer", "minimum": 1 },
                    "nodes": { "type": "array", "minItems": 1, "items": { "type": "object" } }
                },
                "required": ["nodes"]
            }
        }),
        json!({
            "name": "dag_approve",
            "description": "Decide DAG gate",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run_id": { "type": "string" },
                    "node_id": { "type": "string" },
                    "node": { "type": "string" },
                    "approved": { "type": "boolean", "default": true },
                    "note": { "type": "string" }
                },
                "required": ["run_id", "node_id"]
            }
        }),
    ]
}

fn hand_core_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "hand_create",
            "description": "Create",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "enclave": { "type": "string" },
                    "engine": { "enum": ["full", "eco"] },
                    "driver": { "enum": ["chromium", "native_http_eco", "obscura", "moli", "lightpanda", "camoufox"] },
                    "interaction": { "enum": ["headless", "observe"] },
                    "url": { "type": "string" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "hand_list",
            "description": "List",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state_filter": { "type": "string" },
                    "enclave": { "type": "string" },
                    "include_hibernated": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "hand_navigate",
            "description": "Navigate",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "action": { "enum": ["goto", "back", "forward", "reload"] },
                    "url": { "type": "string" },
                    "return_snapshot": { "type": "boolean" },
                    "include_text": { "type": "boolean", "default": false },
                    "include_iframes": { "type": "boolean" }
                },
                "required": ["hand_id"]
            }
        }),
        json!({
            "name": "hand_snapshot",
            "description": "Snapshot/diff",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "mode": { "enum": ["full", "diff"], "default": "full" },
                    "since_rev": { "type": "integer" },
                    "max_nodes": { "type": "integer" },
                    "include_text": { "type": "boolean", "default": false },
                    "selector": { "type": "string" },
                    "include_iframes": { "type": "boolean", "default": false },
                    "include_nodes": { "type": "boolean", "default": false }
                },
                "required": ["hand_id"]
            }
        }),
        hand_act_tool_definition(),
    ]
}

fn hand_act_tool_definition() -> Value {
    json!({
        "name": "hand_act",
        "description": "Act. Drag to value.",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "hand_id": { "type": "string" },
                "action": {
                    "enum": [
                        "click",
                        "dialog",
                        "drag",
                        "type",
                        "fill",
                        "clear",
                        "check",
                        "uncheck",
                        "focus",
                        "double_click",
                        "key",
                        "press",
                        "hover",
                        "select",
                        "scroll",
                        "upload",
                        "wait",
                        "wait_for_text",
                        "wait_for_value",
                        "wait_for_url",
                        "wait_for_selector",
                        "eval",
                        "navigate",
                        "back",
                        "forward",
                        "reload",
                        "tab",
                        "download_enable",
                        "download_cancel"
                    ]
                },
                "ref": { "type": "string" },
                "button": { "enum": ["left","middle","right"] },
                "modifiers": { "type": "array", "items": { "enum": ["Shift","Ctrl","Meta","Alt"] } },
                "normalization": { "enum": ["exact","digits"] },
                "stable_ms": { "type": "integer" },
                "url": { "type": "string" },
                "files": { "type": "array", "items": { "type": "string" } },
                "text": { "type": "string" },
                "value": { "type": "string" },
                "submit": { "type": "boolean" },
                "key": { "type": "string" },
                "delta_x": { "type": "integer" },
                "delta_y": { "type": "integer" },
                "pattern": { "type": "string" },
                "selector": { "type": "string" },
                "state": { "enum": ["attached", "detached", "visible", "hidden"] },
                "absent": { "type": "boolean" },
                "ms": { "type": "integer" },
                "timeout_ms": { "type": "integer" },
                "expression": { "type": "string" },
                "expected_rev": { "type": "integer" },
                "operation_id": { "type": "string" },
                "if_rev": { "type": "integer" },
                "if_url": { "type": "string" },
                "if_tab_id": { "type": "string" },
                "expect_text": { "type": "string" },
                "expect_timeout_ms": { "type": "integer" },
                "return_diff": { "type": "boolean" },
                "include_text": { "type": "boolean", "default": false },
                "include_iframes": { "type": "boolean" }
            },
            "required": ["hand_id", "action"]
        }
    })
}

fn action_and_swarm_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "hand_batch",
            "description": "Batch",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "expected_rev": { "type": "integer" },
                    "operation_id": { "type": "string" },
                    "if_rev": { "type": "integer" },
                    "if_url": { "type": "string" },
                    "if_tab_id": { "type": "string" },
                    "expect_text": { "type": "string" },
                    "expect_timeout_ms": { "type": "integer" },
                    "return_diff": { "type": "boolean" },
                    "include_text": { "type": "boolean", "default": false },
                    "include_iframes": { "type": "boolean" },
                    "steps": { "type": "array", "minItems": 1, "items": { "type": "object" } }
                },
                "required": ["hand_id", "steps"]
            }
        }),
        swarm_run_tool_definition(),
        json!({
            "name": "swarm_status",
            "description": "Swarm status",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm_id": { "type": "string" },
                    "include_results": { "type": "boolean", "default": true }
                },
                "required": ["swarm_id"]
            }
        }),
        json!({
            "name": "hand_request_takeover",
            "description": "Request takeover",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "reason": { "type": "string" },
                    "category": { "enum": ["auth", "captcha", "payment", "approval", "other"] }
                },
                "required": ["hand_id"]
            }
        }),
        json!({
            "name": "hand_close",
            "description": "Close/hibernate",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hand_id": { "type": "string" },
                    "mode": { "enum": ["close", "hibernate"], "default": "close" }
                },
                "required": ["hand_id"]
            }
        }),
    ]
}

fn swarm_run_tool_definition() -> Value {
    json!({
        "name": "swarm_run",
        "description": "Run swarm",
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        },
        "inputSchema": {
            "type": "object",
            "properties": {
                "concurrency": { "type": "integer", "minimum": 1, "default": 4 },
                "enclave": { "type": "string", "default": "default" },
                "tasks": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "name": { "type": "string" },
                            "enclave": { "type": "string" },
                            "url": { "type": "string" },
                            "actions": { "type": "array", "items": { "type": "object" } },
                            "timeout_secs": { "type": "integer", "minimum": 1 }
                        },
                        "required": ["id", "url"]
                    }
                }
            },
            "required": ["tasks"]
        }
    })
}

#[cfg(test)]
mod drag_tests {
    use super::{ActKind, json, parse_mcp_action};

    #[test]
    fn parses_drag_endpoints_in_shorthand_and_wire_actions() {
        let expected = ActKind::Drag {
            handle: "@h1:e1".into(),
            target_handle: "@h1:e2".into(),
        };
        for destination_key in ["value", "target_ref"] {
            let mut action = json!({"action": "drag", "ref": "@h1:e1"});
            action[destination_key] = json!("@h1:e2");
            assert_eq!(
                parse_mcp_action(&action, Some("h1")).ok(),
                Some(expected.clone())
            );
        }
        let action = json!({"kind": "drag", "handle": "@h1:e1", "target_handle": "@h1:e2"});
        assert_eq!(parse_mcp_action(&action, Some("h1")).ok(), Some(expected));

        for invalid in [
            json!({"action": "drag", "ref": "@h1:e1"}),
            json!({"action": "drag", "value": "@h1:e2"}),
            json!({"action": "drag", "ref": "@h1:e1", "value": "  "}),
            json!({"kind": "drag", "handle": "@h1:e1", "target_handle": ""}),
        ] {
            assert!(parse_mcp_action(&invalid, Some("h1")).is_err(), "{invalid}");
        }
    }
}
