//! Sahasra Desk Tauri v2 desktop bridge.
//!
//! Connects the `apps/sahasra-desk` Control Deck directly to the local
//! `sahasrad` Unix Domain Socket (`~/.sahasra/sahasrad.sock`) via a pure-`std`
//! HTTP/1.1 UDS client without exposing unauthenticated TCP control plane ports.

pub mod uds_client;

use std::{fmt::Write as _, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::uds_client::{EXPORT_TIMEOUT, UdsClient, UdsError, resolve_bearer_token};

const DEFAULT_MAX_HANDS: u32 = 12;
const DEFAULT_RAM_LIMIT_MB: u64 = 4096;
const MAX_AUDIT_LIMIT: usize = 1000;
const BROWSER_OPERATION_TIMEOUT: Duration = Duration::from_secs(45);

/// Global RAM budget summary returned inside [`DaemonHealthDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RamBudgetDto {
    pub used_mb: u64,
    pub limit_mb: u64,
    pub ratio: f64,
    pub watermark: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_eviction_hand_id: Option<String>,
}

/// Normalized health response returned by the `daemon_health` Tauri command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonHealthDto {
    pub daemon_connected: bool,
    pub status: String,
    pub daemon_version: String,
    pub pid: u32,
    pub uptime_sec: u64,
    pub socket_path: String,
    pub available_engines: Vec<String>,
    pub active_hands: u32,
    pub max_hands: u32,
    pub ram_budget: RamBudgetDto,
    pub edition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    pub error_message: Option<String>,
}

impl DaemonHealthDto {
    fn offline(socket_path: String, error_message: String) -> Self {
        Self {
            daemon_connected: false,
            status: "offline".to_owned(),
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: 0,
            uptime_sec: 0,
            socket_path,
            available_engines: vec!["full".to_owned()],
            active_hands: 0,
            max_hands: DEFAULT_MAX_HANDS,
            ram_budget: RamBudgetDto {
                used_mb: 0,
                limit_mb: DEFAULT_RAM_LIMIT_MB,
                ratio: 0.0,
                watermark: "normal".to_owned(),
                last_eviction_hand_id: None,
            },
            edition: "community".to_owned(),
            driver: None,
            error_message: Some(error_message),
        }
    }
}

/// Hands collection returned by the `list_hands` Tauri command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandsListDto {
    pub daemon_connected: bool,
    pub hands: Vec<Value>,
    pub error_message: Option<String>,
}

/// Generic structured response for UDS bridge commands (`create_hand`, `delete_hand`,
/// `send_hand_input`, `hibernate_hand`, `migrate_hand`, `launch_swarm_run`,
/// DAG workflows, enclave proxies/isolation, RAM governor controls, audit export,
/// multi-kind hands, licensing, RBAC, and cloud fleet operations).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeResponseDto {
    pub daemon_connected: bool,
    pub ok: bool,
    pub data: Option<Value>,
    pub error_message: Option<String>,
}

/// Zero-restart human takeover acknowledgment returned by `takeover_hand`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverAckDto {
    pub daemon_connected: bool,
    pub hand_id: String,
    pub state: String,
    pub pause_reason: String,
    pub takeover_token: String,
    pub agent_queue_frozen: bool,
    pub zero_restart: bool,
    pub error_message: Option<String>,
}

/// Resume acknowledgment returned by `resume_hand`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeAckDto {
    pub daemon_connected: bool,
    pub hand_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    pub previous_state: String,
    pub state: String,
    pub url: String,
    pub snapshot_rev: u64,
    pub human_note: Option<String>,
    pub error_message: Option<String>,
}

/// Audit log collection returned by `list_audit_events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEventsDto {
    pub daemon_connected: bool,
    pub events: Vec<Value>,
    pub error_message: Option<String>,
}

fn validate_path_segment<'a>(field: &str, value: &'a str) -> Result<&'a str, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed != value {
        return Err(format!(
            "{field} must not contain leading or trailing whitespace"
        ));
    }
    if trimmed == "."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('%')
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(format!("invalid {field} `{value}`"));
    }
    Ok(trimmed)
}

fn validate_hand_id(hand_id: &str) -> Result<&str, String> {
    validate_path_segment("hand_id", hand_id)
}

fn validate_target_mode(target_mode: &str) -> Result<&'static str, String> {
    match target_mode.trim().to_ascii_lowercase().as_str() {
        "eco" => Ok("eco"),
        "full" => Ok("full"),
        _ => Err(format!(
            "invalid target_mode `{target_mode}`: expected `eco` or `full`"
        )),
    }
}

fn validate_audit_export_format(format: Option<String>) -> Result<&'static str, String> {
    match format.as_deref() {
        None => Ok("jsonl"),
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "jsonl" => Ok("jsonl"),
            "csv" => Ok("csv"),
            _ => Err(format!(
                "invalid audit export format `{raw}`: expected `jsonl` or `csv`"
            )),
        },
    }
}

fn validate_ota_channel(channel: Option<String>) -> Result<Option<&'static str>, String> {
    match clean_optional_str(channel) {
        None => Ok(None),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "stable" => Ok(Some("stable")),
            "beta" => Ok(Some("beta")),
            "nightly" => Ok(Some("nightly")),
            _ => Err(format!(
                "invalid OTA channel `{raw}`: expected `stable`, `beta`, or `nightly`"
            )),
        },
    }
}

fn clean_optional_str(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn is_unreachable(err: &UdsError) -> bool {
    err.is_offline() || matches!(err, UdsError::Timeout(_))
}

fn map_bridge_result(result: Result<Value, UdsError>) -> Result<BridgeResponseDto, String> {
    match result {
        Ok(data) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(data),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn value_as_u64(val: Option<&Value>) -> Option<u64> {
    val.and_then(Value::as_u64)
}

fn value_as_u32(val: Option<&Value>) -> Option<u32> {
    value_as_u64(val).and_then(|v| u32::try_from(v).ok())
}

fn value_as_nonempty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn watermark_for_ratio(ratio: f64) -> String {
    if ratio >= 0.85 {
        "hard".to_owned()
    } else if ratio >= 0.70 {
        "soft".to_owned()
    } else {
        "normal".to_owned()
    }
}

fn normalize_health_payload(raw: &Value, fallback_socket: &str) -> DaemonHealthDto {
    let budget_obj = raw.get("ram_budget").and_then(Value::as_object);

    let used_mb = budget_obj
        .and_then(|b| value_as_u64(b.get("used_mb")))
        .or_else(|| value_as_u64(raw.get("total_rss_mb")))
        .or_else(|| value_as_u64(raw.get("used_mb")))
        .unwrap_or(0);

    let limit_mb = budget_obj
        .and_then(|b| value_as_u64(b.get("limit_mb")))
        .or_else(|| value_as_u64(raw.get("max_ram_mb")))
        .or_else(|| value_as_u64(raw.get("ram_budget_mb")))
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_RAM_LIMIT_MB);

    let computed_ratio = if limit_mb == 0 {
        0.0
    } else {
        (used_mb as f64 / limit_mb as f64).clamp(0.0, 1.0)
    };

    let ratio = budget_obj
        .and_then(|b| b.get("ratio").and_then(Value::as_f64))
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(computed_ratio);

    let watermark = budget_obj
        .and_then(|b| value_as_nonempty_str(b.get("watermark")))
        .map(|w| w.to_ascii_lowercase())
        .unwrap_or_else(|| watermark_for_ratio(ratio));

    let last_eviction_hand_id =
        budget_obj.and_then(|b| value_as_nonempty_str(b.get("last_eviction_hand_id")));

    let available_engines: Vec<String> = raw
        .get("available_engines")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| value_as_nonempty_str(Some(item)))
                .collect::<Vec<_>>()
        })
        .filter(|items| !items.is_empty())
        .unwrap_or_else(|| vec!["full".to_owned()]);

    let status = value_as_nonempty_str(raw.get("status")).unwrap_or_else(|| "ok".to_owned());
    let daemon_version = value_as_nonempty_str(raw.get("daemon_version"))
        .or_else(|| value_as_nonempty_str(raw.get("version")))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let pid = value_as_u32(raw.get("pid")).unwrap_or(0);
    let uptime_sec = value_as_u64(raw.get("uptime_sec"))
        .or_else(|| value_as_u64(raw.get("uptime_secs")))
        .unwrap_or(0);
    let socket_path = value_as_nonempty_str(raw.get("socket_path"))
        .or_else(|| value_as_nonempty_str(raw.get("socket")))
        .unwrap_or_else(|| fallback_socket.to_owned());
    let active_hands = value_as_u32(raw.get("active_hands")).unwrap_or(0);
    let max_hands = value_as_u32(raw.get("max_hands"))
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_MAX_HANDS);
    let edition = value_as_nonempty_str(raw.get("edition"))
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_else(|| "community".to_owned());
    let driver = value_as_nonempty_str(raw.get("driver"));

    DaemonHealthDto {
        daemon_connected: true,
        status,
        daemon_version,
        pid,
        uptime_sec,
        socket_path,
        available_engines,
        active_hands,
        max_hands,
        ram_budget: RamBudgetDto {
            used_mb,
            limit_mb,
            ratio,
            watermark,
            last_eviction_hand_id,
        },
        edition,
        driver,
        error_message: None,
    }
}

fn offline_community_license(daemon_connected: bool, error_message: Option<String>) -> Value {
    let mut map = Map::new();
    map.insert("daemon_connected".to_owned(), Value::Bool(daemon_connected));
    map.insert("edition".to_owned(), Value::String("community".to_owned()));
    map.insert(
        "display_name".to_owned(),
        Value::String("Community".to_owned()),
    );
    map.insert("license_id".to_owned(), Value::Null);
    map.insert(
        "holder".to_owned(),
        Value::String("Local Open-Core Workstation".to_owned()),
    );
    map.insert(
        "issuer".to_owned(),
        Value::String("Sahasra Open-Core (Apache-2.0)".to_owned()),
    );
    map.insert("signature_valid".to_owned(), Value::Bool(true));
    map.insert("offline_verified".to_owned(), Value::Bool(true));
    map.insert("expires_at".to_owned(), Value::Null);
    map.insert("seats".to_owned(), Value::from(1_u32));
    map.insert("capabilities".to_owned(), Value::Array(Vec::new()));
    map.insert(
        "verification_note".to_owned(),
        Value::String(if daemon_connected {
            "Running Apache-2.0 Community Edition via Tauri v2 UDS bridge.".to_owned()
        } else {
            "Daemon offline; displaying Apache-2.0 Community Edition defaults.".to_owned()
        }),
    );
    if let Some(msg) = error_message {
        map.insert("error_message".to_owned(), Value::String(msg));
    }
    Value::Object(map)
}

fn daemon_health_with_client(client: &UdsClient) -> Result<DaemonHealthDto, String> {
    let fallback_socket = client.socket_path_display();
    match client.get_json::<Value>("/v1/health") {
        Ok(raw) => Ok(normalize_health_payload(&raw, &fallback_socket)),
        Err(err) => Ok(DaemonHealthDto::offline(fallback_socket, err.to_string())),
    }
}

fn list_hands_with_client(client: &UdsClient) -> Result<HandsListDto, String> {
    match client.get_json::<Value>("/v1/hands") {
        Ok(Value::Array(hands)) => Ok(HandsListDto {
            daemon_connected: true,
            hands,
            error_message: None,
        }),
        Ok(Value::Object(mut obj)) => {
            let hands = match obj.remove("hands") {
                Some(Value::Array(items)) => items,
                _ => return Err("unexpected Hand list from GET /v1/hands".to_owned()),
            };
            Ok(HandsListDto {
                daemon_connected: true,
                hands,
                error_message: None,
            })
        }
        Ok(_) => Err("unexpected non-array payload from GET /v1/hands".to_owned()),
        Err(err) if is_unreachable(&err) => Ok(HandsListDto {
            daemon_connected: false,
            hands: Vec::new(),
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn create_hand_with_client(
    client: &UdsClient,
    name: String,
    enclave: Option<String>,
    url: Option<String>,
    engine_mode: Option<String>,
    engine: Option<String>,
    interaction_mode: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err("hand name must not be empty".to_owned());
    }

    let mut body = Map::new();
    body.insert("name".to_owned(), Value::String(trimmed_name.to_owned()));

    let enclave_val = enclave
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    body.insert("enclave".to_owned(), Value::String(enclave_val.to_owned()));

    if let Some(clean_url) = url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.insert("url".to_owned(), Value::String(clean_url.to_owned()));
    }
    if let Some(clean_engine) = engine_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert(
            "engine_mode".to_owned(),
            Value::String(clean_engine.to_owned()),
        );
    }
    if let Some(driver) = engine.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        body.insert("engine".to_owned(), Value::String(driver.to_owned()));
    }
    if let Some(clean_interaction) = interaction_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert(
            "interaction_mode".to_owned(),
            Value::String(clean_interaction.to_owned()),
        );
    }

    match client.post_json::<Value, Value>("/v1/hands", &Value::Object(body)) {
        Ok(data) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(data),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn delete_hand_with_client(
    client: &UdsClient,
    hand_id: String,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let path = format!("/v1/hands/{valid_id}");

    match client.delete_json::<Value>(&path) {
        Ok(data) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(data),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn get_hand_with_client(client: &UdsClient, hand_id: &str) -> Result<BridgeResponseDto, String> {
    let hand_id = validate_hand_id(hand_id)?;
    map_bridge_result(client.get_json::<Value>(&format!("/v1/hands/{hand_id}")))
}

fn hand_page_operation(
    client: &UdsClient,
    hand_id: &str,
    operation: &str,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    let hand_id = validate_hand_id(hand_id)?;
    if !payload.is_object() {
        return Err("Hand page payload must be a JSON object".to_owned());
    }
    let path = format!("/v1/hands/{hand_id}/{operation}");
    map_bridge_result(client.post_json::<Value, Value>(&path, &payload))
}

fn takeover_hand_with_client(
    client: &UdsClient,
    hand_id: String,
    reason: Option<String>,
) -> Result<TakeoverAckDto, String> {
    let valid_id = validate_hand_id(&hand_id)?.to_owned();
    let path = format!("/v1/hands/{valid_id}/takeover");
    let cleaned_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let body = json!({ "reason": cleaned_reason });

    match client.post_json::<Value, Value>(&path, &body) {
        Ok(raw) => Ok(TakeoverAckDto {
            daemon_connected: true,
            hand_id: value_as_nonempty_str(raw.get("hand_id")).unwrap_or_else(|| valid_id.clone()),
            state: value_as_nonempty_str(raw.get("state")).unwrap_or_else(|| "Paused".to_owned()),
            pause_reason: value_as_nonempty_str(raw.get("pause_reason"))
                .unwrap_or_else(|| "Takeover".to_owned()),
            takeover_token: value_as_nonempty_str(raw.get("takeover_token"))
                .ok_or_else(|| "daemon response is missing the takeover token".to_owned())?,
            agent_queue_frozen: raw
                .get("agent_queue_frozen")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            zero_restart: raw
                .get("zero_restart")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(TakeoverAckDto {
            daemon_connected: false,
            takeover_token: format!("tk_offline_{valid_id}"),
            hand_id: valid_id,
            state: "Paused".to_owned(),
            pause_reason: "Takeover".to_owned(),
            agent_queue_frozen: true,
            zero_restart: true,
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn resume_hand_with_client(
    client: &UdsClient,
    hand_id: String,
    human_note: Option<String>,
    snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    let valid_id = validate_hand_id(&hand_id)?.to_owned();
    let path = format!("/v1/hands/{valid_id}/resume");
    let cleaned_note = human_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let refresh_snapshot = snapshot.unwrap_or(true);

    let body = json!({
        "note": cleaned_note,
        "snapshot": refresh_snapshot,
    });

    match client.post_json::<Value, Value>(&path, &body) {
        Ok(raw) => Ok(ResumeAckDto {
            daemon_connected: true,
            hand_id: value_as_nonempty_str(raw.get("hand_id")).unwrap_or(valid_id),
            engine: value_as_nonempty_str(raw.get("engine")),
            previous_state: value_as_nonempty_str(raw.get("previous_state"))
                .unwrap_or_else(|| "Paused".to_owned()),
            state: value_as_nonempty_str(raw.get("state")).unwrap_or_else(|| "Running".to_owned()),
            url: value_as_nonempty_str(raw.get("url")).unwrap_or_else(|| "about:blank".to_owned()),
            snapshot_rev: value_as_u64(raw.get("snapshot_rev"))
                .or_else(|| value_as_u64(raw.get("new_snapshot_rev")))
                .unwrap_or(1),
            human_note: value_as_nonempty_str(raw.get("human_note"))
                .or_else(|| value_as_nonempty_str(raw.get("note")))
                .or(cleaned_note),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(ResumeAckDto {
            daemon_connected: false,
            hand_id: valid_id,
            engine: None,
            previous_state: "Paused".to_owned(),
            state: "Running".to_owned(),
            url: "about:blank".to_owned(),
            snapshot_rev: 1,
            human_note: cleaned_note,
            error_message: Some(err.to_string()),
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn send_hand_input_with_client(
    client: &UdsClient,
    hand_id: String,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    if !payload.is_object() {
        return Err("hand input payload must be a JSON object".to_owned());
    }
    let path = format!("/v1/hands/{valid_id}/input");

    map_bridge_result(client.post_json::<Value, Value>(&path, &payload))
}

fn hibernate_hand_with_client(
    client: &UdsClient,
    hand_id: String,
    reason: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let path = format!("/v1/hands/{valid_id}/hibernate");
    let cleaned_reason = clean_optional_str(reason);
    let body = json!({ "reason": cleaned_reason });

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn migrate_hand_with_client(
    client: &UdsClient,
    hand_id: String,
    target_mode: String,
    target_engine: Option<String>,
    reason: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let normalized_mode = validate_target_mode(&target_mode)?;
    let path = format!("/v1/hands/{valid_id}/migrate");

    let mut body = Map::new();
    body.insert(
        "target_mode".to_owned(),
        Value::String(normalized_mode.to_owned()),
    );
    if let Some(clean_engine) = clean_optional_str(target_engine) {
        body.insert("target_engine".to_owned(), Value::String(clean_engine));
    }
    if let Some(clean_reason) = clean_optional_str(reason) {
        body.insert("reason".to_owned(), Value::String(clean_reason));
    }

    map_bridge_result(client.post_json::<Value, Value>(&path, &Value::Object(body)))
}

fn launch_swarm_run_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("swarm run payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/swarms", &payload))
}

fn start_dag_run_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("dag run payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/dags/runs", &payload))
}

fn list_dag_runs_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    match client.get_json::<Value>("/v1/dags/runs") {
        Ok(Value::Array(runs)) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "runs": runs })),
            error_message: None,
        }),
        Ok(Value::Object(mut obj)) => {
            if !obj.get("runs").is_some_and(Value::is_array) {
                obj.insert("runs".to_owned(), Value::Array(Vec::new()));
            }
            Ok(BridgeResponseDto {
                daemon_connected: true,
                ok: true,
                data: Some(Value::Object(obj)),
                error_message: None,
            })
        }
        Ok(Value::Null) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "runs": [] })),
            error_message: None,
        }),
        Ok(_) => Err("unexpected non-array payload from GET /v1/dags/runs".to_owned()),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "runs": [] })),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn approve_dag_node_with_client(
    client: &UdsClient,
    run_id: String,
    node_id: String,
    approved: bool,
    note: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let valid_run_id = validate_path_segment("run_id", &run_id)?;
    let valid_node_id = validate_path_segment("node_id", &node_id)?;
    let path = format!("/v1/dags/runs/{valid_run_id}/approve");
    let cleaned_note = clean_optional_str(note);
    let body = json!({
        "node_id": valid_node_id,
        "approved": approved,
        "note": cleaned_note,
    });

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn enclave_proxy_status_with_client(
    client: &UdsClient,
    enclave: String,
) -> Result<BridgeResponseDto, String> {
    let valid_enclave = validate_path_segment("enclave", &enclave)?;
    let path = format!("/v1/enclaves/{valid_enclave}/proxy/status");

    match client.get_json::<Value>(&path) {
        Ok(data) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(data),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({
                "enclave": valid_enclave,
                "running": false,
                "fail_closed": true,
                "allowed_requests": 0,
                "blocked_requests": 0,
                "fail_closed_blocks": 0,
                "active_tunnels": 0,
            })),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn toggle_enclave_proxy_with_client(
    client: &UdsClient,
    enclave: String,
    start: bool,
    upstream_url: Option<String>,
    fail_closed: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    let valid_enclave = validate_path_segment("enclave", &enclave)?;
    let (action, body) = if start {
        let mut map = Map::new();
        let clean_upstream = clean_optional_str(upstream_url);
        let routing_mode = if clean_upstream.is_some() {
            "proxy"
        } else {
            "direct"
        };
        map.insert(
            "routing_mode".to_owned(),
            Value::String(routing_mode.to_owned()),
        );
        if let Some(upstream_endpoint) = clean_upstream {
            map.insert(
                "upstream_endpoint".to_owned(),
                Value::String(upstream_endpoint),
            );
        }
        if fail_closed.unwrap_or(true) {
            map.insert("strict_isolation".to_owned(), Value::Bool(true));
        }
        ("start", Value::Object(map))
    } else {
        ("stop", json!({}))
    };
    let path = format!("/v1/enclaves/{valid_enclave}/proxy/{action}");

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn governor_status_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    match client.get_json::<Value>("/v1/governor/status") {
        Ok(data) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(data),
            error_message: None,
        }),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({
                "watermark": "normal",
                "used_mb": 0,
                "limit_mb": DEFAULT_RAM_LIMIT_MB,
                "utilization_pct": 0,
                "overshoot_pct": 0.0,
                "active_hands": 0,
                "hibernated_hands": 0,
                "recommended_evictions": [],
            })),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn enforce_ram_governor_with_client(
    client: &UdsClient,
    dry_run: Option<bool>,
    force_target_mb: Option<u64>,
) -> Result<BridgeResponseDto, String> {
    let mut body = Map::new();
    body.insert("dry_run".to_owned(), Value::Bool(dry_run.unwrap_or(false)));
    if let Some(target_mb) = force_target_mb {
        body.insert("force_target_mb".to_owned(), Value::from(target_mb));
    }

    map_bridge_result(
        client.post_json::<Value, Value>("/v1/governor/enforce", &Value::Object(body)),
    )
}

fn list_audit_events_with_client(
    client: &UdsClient,
    limit: Option<usize>,
) -> Result<AuditEventsDto, String> {
    let path = match limit {
        Some(n) => format!("/v1/audit?limit={}", n.min(MAX_AUDIT_LIMIT)),
        None => "/v1/audit".to_owned(),
    };

    match client.get_json::<Value>(&path) {
        Ok(Value::Array(events)) => Ok(AuditEventsDto {
            daemon_connected: true,
            events,
            error_message: None,
        }),
        Ok(Value::Object(mut obj)) => {
            let events = match obj.remove("events").or_else(|| obj.remove("records")) {
                Some(Value::Array(items)) => items,
                _ => Vec::new(),
            };
            Ok(AuditEventsDto {
                daemon_connected: true,
                events,
                error_message: None,
            })
        }
        Ok(Value::Null) => Ok(AuditEventsDto {
            daemon_connected: true,
            events: Vec::new(),
            error_message: None,
        }),
        Ok(_) => Err("unexpected non-array payload from GET /v1/audit".to_owned()),
        Err(err) if is_unreachable(&err) => Ok(AuditEventsDto {
            daemon_connected: false,
            events: Vec::new(),
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(AuditEventsDto {
            daemon_connected: true,
            events: Vec::new(),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn license_status_with_client(client: &UdsClient) -> Result<Value, String> {
    match client.get_json::<Value>("/v1/license") {
        Ok(Value::Object(mut obj)) => {
            obj.insert("daemon_connected".to_owned(), Value::Bool(true));
            Ok(Value::Object(obj))
        }
        Ok(other) => Ok(json!({
            "daemon_connected": true,
            "data": other,
        })),
        Err(err) if is_unreachable(&err) => {
            Ok(offline_community_license(false, Some(err.to_string())))
        }
        Err(err) if err.is_http_not_found() => Ok(offline_community_license(true, None)),
        Err(err) => Err(err.to_string()),
    }
}

fn resume_dag_run_with_client(
    client: &UdsClient,
    run_id: String,
    concurrency: Option<usize>,
) -> Result<BridgeResponseDto, String> {
    let valid_run_id = validate_path_segment("run_id", &run_id)?;
    if concurrency == Some(0) {
        return Err("concurrency must be at least 1".to_owned());
    }
    let mut body = Map::new();
    if let Some(n) = concurrency {
        body.insert("concurrency".to_owned(), Value::from(n));
    }
    let path = format!("/v1/dags/runs/{valid_run_id}/resume");

    map_bridge_result(client.post_json::<Value, Value>(&path, &Value::Object(body)))
}

fn get_engine_matrix_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.get_json::<Value>("/v1/engines"))
}

fn get_enclave_isolation_with_client(
    client: &UdsClient,
    enclave: String,
) -> Result<BridgeResponseDto, String> {
    let valid_enclave = validate_path_segment("enclave", &enclave)?;
    let path = format!("/v1/enclaves/{valid_enclave}/isolation");

    map_bridge_result(client.get_json::<Value>(&path))
}

fn export_audit_chain_with_client(
    client: &UdsClient,
    format: Option<String>,
    enclave: Option<String>,
    limit: Option<usize>,
) -> Result<BridgeResponseDto, String> {
    let fmt = validate_audit_export_format(format)?;
    let mut path = format!("/v1/audit/export?format={fmt}");

    if let Some(enc) = clean_optional_str(enclave) {
        let valid_enc = validate_path_segment("enclave", &enc)?;
        if valid_enc.contains('&') || valid_enc.contains('=') {
            return Err(format!("invalid enclave `{valid_enc}`"));
        }
        path.push_str("&enclave=");
        path.push_str(valid_enc);
    }
    if let Some(n) = limit {
        let clamped = n.min(MAX_AUDIT_LIMIT);
        path.push_str("&limit=");
        path.push_str(&clamped.to_string());
    }

    map_bridge_result(client.get_json::<Value>(&path))
}

fn invoke_api_hand_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("api hand payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/hands/api/invoke", &payload))
}

fn invoke_mcp_hand_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("mcp hand payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/hands/mcp/call", &payload))
}

fn invoke_desktop_action_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("desktop action payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/hands/desktop/action", &payload))
}

fn verify_license_key_with_client(
    client: &UdsClient,
    license_key: String,
) -> Result<BridgeResponseDto, String> {
    let trimmed = license_key.trim();
    if trimmed.is_empty() {
        return Err("license_key must not be empty".to_owned());
    }
    let body = json!({ "license_key": trimmed });

    map_bridge_result(client.post_json::<Value, Value>("/v1/license/verify", &body))
}

fn activate_license_key_with_client(
    client: &UdsClient,
    license_key: String,
) -> Result<BridgeResponseDto, String> {
    let trimmed = license_key.trim();
    if trimmed.is_empty() {
        return Err("license_key must not be empty".to_owned());
    }
    let body = json!({ "license_key": trimmed });

    map_bridge_result(client.post_json::<Value, Value>("/v1/license/activate", &body))
}

fn get_rbac_status_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.get_json::<Value>("/v1/rbac/status"))
}

fn get_fleet_snapshot_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.get_json::<Value>("/v1/fleet/nodes"))
}

fn register_fleet_node_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("fleet node payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/fleet/nodes", &payload))
}

fn list_schedules_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    match client.get_json::<Value>("/v1/schedules") {
        Ok(Value::Array(schedules)) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "schedules": schedules })),
            error_message: None,
        }),
        Ok(Value::Object(mut obj)) => {
            if !obj.get("schedules").is_some_and(Value::is_array) {
                obj.insert("schedules".to_owned(), Value::Array(Vec::new()));
            }
            Ok(BridgeResponseDto {
                daemon_connected: true,
                ok: true,
                data: Some(Value::Object(obj)),
                error_message: None,
            })
        }
        Ok(Value::Null) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "schedules": [] })),
            error_message: None,
        }),
        Ok(_) => Err("unexpected non-array payload from GET /v1/schedules".to_owned()),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "schedules": [] })),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn create_schedule_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("schedule payload must be a JSON object".to_owned());
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/schedules", &payload))
}

fn get_schedule_with_client(
    client: &UdsClient,
    schedule_id: String,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("schedule_id", &schedule_id)?;
    let path = format!("/v1/schedules/{valid_id}");

    map_bridge_result(client.get_json::<Value>(&path))
}

fn trigger_schedule_with_client(
    client: &UdsClient,
    schedule_id: String,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("schedule_id", &schedule_id)?;
    let path = format!("/v1/schedules/{valid_id}/trigger");

    map_bridge_result(client.post_json::<Value, Value>(&path, &json!({})))
}

fn complete_schedule_with_client(
    client: &UdsClient,
    schedule_id: String,
    note: Option<String>,
    resume_after_verification: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("schedule_id", &schedule_id)?;
    let path = format!("/v1/schedules/{valid_id}/complete");

    let mut body = Map::new();
    if let Some(clean_note) = clean_optional_str(note) {
        body.insert("note".to_owned(), Value::String(clean_note));
    }
    if let Some(resume) = resume_after_verification {
        body.insert("resume_after_verification".to_owned(), Value::Bool(resume));
    }

    map_bridge_result(client.post_json::<Value, Value>(&path, &Value::Object(body)))
}

fn cancel_schedule_with_client(
    client: &UdsClient,
    schedule_id: String,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("schedule_id", &schedule_id)?;
    let path = format!("/v1/schedules/{valid_id}");

    map_bridge_result(client.delete_json::<Value>(&path))
}

fn ota_update_status_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.get_json::<Value>("/v1/system/update/status"))
}

fn ota_update_check_with_client(
    client: &UdsClient,
    channel: Option<String>,
    manifest_url: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let normalized_channel = validate_ota_channel(channel)?;
    let mut body = Map::new();
    if let Some(ch) = normalized_channel {
        body.insert("channel".to_owned(), Value::String(ch.to_owned()));
    }
    if let Some(url) = clean_optional_str(manifest_url) {
        body.insert("manifest_url".to_owned(), Value::String(url));
    }

    map_bridge_result(
        client.post_json::<Value, Value>("/v1/system/update/check", &Value::Object(body)),
    )
}

fn ota_update_stage_with_client(
    client: &UdsClient,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let body = match payload {
        None | Some(Value::Null) => json!({}),
        Some(val) if val.is_object() => val,
        Some(_) => return Err("ota stage payload must be a JSON object".to_owned()),
    };

    map_bridge_result(client.post_json::<Value, Value>("/v1/system/update/stage", &body))
}

fn ota_update_apply_with_client(
    client: &UdsClient,
    defer_while_busy: Option<bool>,
    force: Option<bool>,
    dry_run: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    let body = json!({
        "defer_while_busy": defer_while_busy.unwrap_or(true),
        "force": force.unwrap_or(false),
        "dry_run": dry_run.unwrap_or(false),
    });

    map_bridge_result(client.post_json::<Value, Value>("/v1/system/update/apply", &body))
}

fn ota_update_rollback_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.post_json::<Value, Value>("/v1/system/update/rollback", &json!({})))
}

fn system_reload_config_with_client(
    client: &UdsClient,
    config_path: Option<String>,
    enclaves_dir: Option<String>,
) -> Result<BridgeResponseDto, String> {
    let mut body = Map::new();
    if let Some(path) = clean_optional_str(config_path) {
        body.insert("config_path".to_owned(), Value::String(path));
    }
    if let Some(dir) = clean_optional_str(enclaves_dir) {
        body.insert("enclaves_dir".to_owned(), Value::String(dir));
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/system/reload", &Value::Object(body)))
}

fn list_scripts_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    match client.get_json::<Value>("/v1/scripts") {
        Ok(Value::Array(scripts)) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "scripts": scripts })),
            error_message: None,
        }),
        Ok(Value::Object(mut obj)) => {
            if !obj.get("scripts").is_some_and(Value::is_array) {
                obj.insert("scripts".to_owned(), Value::Array(Vec::new()));
            }
            Ok(BridgeResponseDto {
                daemon_connected: true,
                ok: true,
                data: Some(Value::Object(obj)),
                error_message: None,
            })
        }
        Ok(Value::Null) => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "scripts": [] })),
            error_message: None,
        }),
        Ok(_) => Err("unexpected non-array payload from GET /v1/scripts".to_owned()),
        Err(err) if is_unreachable(&err) => Ok(BridgeResponseDto {
            daemon_connected: false,
            ok: false,
            data: None,
            error_message: Some(err.to_string()),
        }),
        Err(err) if err.is_http_not_found() => Ok(BridgeResponseDto {
            daemon_connected: true,
            ok: true,
            data: Some(json!({ "scripts": [] })),
            error_message: None,
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn get_script_with_client(client: &UdsClient, name: String) -> Result<BridgeResponseDto, String> {
    let valid_name = validate_path_segment("script_name", &name)?;
    let path = format!("/v1/scripts/{valid_name}");

    map_bridge_result(client.get_json::<Value>(&path))
}

fn save_script_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("script payload must be a JSON object".to_owned());
    }
    let raw_name = payload
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "script payload must include a non-empty `name` string".to_owned())?;
    validate_path_segment("script_name", raw_name)?;

    map_bridge_result(client.post_json::<Value, Value>("/v1/scripts", &payload))
}

fn delete_script_with_client(
    client: &UdsClient,
    name: String,
) -> Result<BridgeResponseDto, String> {
    let valid_name = validate_path_segment("script_name", &name)?;
    let path = format!("/v1/scripts/{valid_name}");

    map_bridge_result(client.delete_json::<Value>(&path))
}

fn run_script_hand_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("script run payload must be a JSON object".to_owned());
    }
    if let Some(raw_name) = payload.get("script_name") {
        match raw_name {
            Value::Null => {}
            Value::String(name) => {
                validate_path_segment("script_name", name)?;
            }
            _ => return Err("script run `script_name` must be a string".to_owned()),
        }
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/hands/script/run", &payload))
}

fn ota_get_policy_with_client(client: &UdsClient) -> Result<BridgeResponseDto, String> {
    map_bridge_result(client.get_json::<Value>("/v1/system/update/policy"))
}

fn ota_set_policy_with_client(
    client: &UdsClient,
    mut payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("ota policy payload must be a JSON object".to_owned());
    }
    if let Some(obj) = payload.as_object_mut()
        && let Some(raw_ch) = obj.get("channel")
    {
        match raw_ch {
            Value::Null => {}
            Value::String(ch) => {
                let normalized = validate_ota_channel(Some(ch.clone()))?;
                if let Some(clean) = normalized {
                    obj.insert("channel".to_owned(), Value::String(clean.to_owned()));
                }
            }
            _ => return Err("ota policy `channel` must be a string".to_owned()),
        }
    }

    map_bridge_result(client.post_json::<Value, Value>("/v1/system/update/policy", &payload))
}

fn uds_client_for_endpoint(endpoint: Option<String>) -> UdsClient {
    uds_client_for_endpoint_and_token(endpoint, None)
}

fn uds_client_for_endpoint_and_token(
    endpoint: Option<String>,
    bearer_token: Option<String>,
) -> UdsClient {
    let base = match clean_optional_str(endpoint) {
        Some(raw) => {
            let home_dir = std::env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    std::env::var("USERPROFILE")
                        .ok()
                        .filter(|value| !value.trim().is_empty())
                });
            let resolved = crate::uds_client::resolve_endpoint_target_from(
                Some(&raw),
                None,
                home_dir.as_deref(),
                cfg!(unix),
            );
            UdsClient::new(resolved)
        }
        None => UdsClient::from_env(),
    };
    let effective_token = crate::uds_client::normalize_optional_bearer_token(bearer_token)
        .or_else(resolve_bearer_token);
    base.with_bearer_token(effective_token)
}

fn encode_query_component(raw: &str) -> String {
    let mut encoded = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn get_hand_console_logs_with_client(
    client: &UdsClient,
    hand_id: String,
    query: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let mut path = format!("/v1/hands/{valid_id}/console");
    let mut sep = '?';

    match query {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            if let Some(raw_level) = map.get("level") {
                match raw_level {
                    Value::Null => {}
                    Value::String(level) => {
                        let trimmed = level.trim();
                        if !trimmed.is_empty() {
                            let _ = write!(path, "{sep}level={}", encode_query_component(trimmed));
                            sep = '&';
                        }
                    }
                    _ => return Err("console query `level` must be a string".to_owned()),
                }
            }
            if let Some(raw_limit) = map.get("limit") {
                match raw_limit {
                    Value::Null => {}
                    Value::Number(num) => {
                        let Some(limit) = num.as_u64() else {
                            return Err(
                                "console query `limit` must be a non-negative integer".to_owned()
                            );
                        };
                        let _ = write!(path, "{sep}limit={limit}");
                        sep = '&';
                    }
                    _ => {
                        return Err(
                            "console query `limit` must be a non-negative integer".to_owned()
                        );
                    }
                }
            }
            if let Some(raw_clear) = map.get("clear") {
                match raw_clear {
                    Value::Null => {}
                    Value::Bool(clear) => {
                        if *clear {
                            let _ = write!(path, "{sep}clear=true");
                        }
                    }
                    _ => return Err("console query `clear` must be a boolean".to_owned()),
                }
            }
        }
        Some(_) => return Err("console logs query must be a JSON object".to_owned()),
    }

    map_bridge_result(client.get_json::<Value>(&path))
}

fn get_hand_network_logs_with_client(
    client: &UdsClient,
    hand_id: String,
    query: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let mut path = format!("/v1/hands/{valid_id}/network");
    let mut sep = '?';

    match query {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            if let Some(raw_status) = map.get("status_min") {
                match raw_status {
                    Value::Null => {}
                    Value::Number(num) => {
                        let Some(status_min) = num.as_u64().and_then(|v| u16::try_from(v).ok())
                        else {
                            return Err(
                                "network query `status_min` must be an integer between 0 and 65535"
                                    .to_owned(),
                            );
                        };
                        let _ = write!(path, "{sep}status_min={status_min}");
                        sep = '&';
                    }
                    _ => {
                        return Err(
                            "network query `status_min` must be an integer between 0 and 65535"
                                .to_owned(),
                        );
                    }
                }
            }
            if let Some(raw_url_contains) = map.get("url_contains") {
                match raw_url_contains {
                    Value::Null => {}
                    Value::String(url_contains) => {
                        let trimmed = url_contains.trim();
                        if !trimmed.is_empty() {
                            let _ = write!(
                                path,
                                "{sep}url_contains={}",
                                encode_query_component(trimmed)
                            );
                            sep = '&';
                        }
                    }
                    _ => return Err("network query `url_contains` must be a string".to_owned()),
                }
            }
            if let Some(raw_failed_only) = map.get("failed_only") {
                match raw_failed_only {
                    Value::Null => {}
                    Value::Bool(failed_only) => {
                        if *failed_only {
                            let _ = write!(path, "{sep}failed_only=true");
                            sep = '&';
                        }
                    }
                    _ => return Err("network query `failed_only` must be a boolean".to_owned()),
                }
            }
            if let Some(raw_limit) = map.get("limit") {
                match raw_limit {
                    Value::Null => {}
                    Value::Number(num) => {
                        let Some(limit) = num.as_u64() else {
                            return Err(
                                "network query `limit` must be a non-negative integer".to_owned()
                            );
                        };
                        let _ = write!(path, "{sep}limit={limit}");
                        sep = '&';
                    }
                    _ => {
                        return Err(
                            "network query `limit` must be a non-negative integer".to_owned()
                        );
                    }
                }
            }
            if let Some(raw_clear) = map.get("clear") {
                match raw_clear {
                    Value::Null => {}
                    Value::Bool(clear) => {
                        if *clear {
                            let _ = write!(path, "{sep}clear=true");
                        }
                    }
                    _ => return Err("network query `clear` must be a boolean".to_owned()),
                }
            }
        }
        Some(_) => return Err("network logs query must be a JSON object".to_owned()),
    }

    map_bridge_result(client.get_json::<Value>(&path))
}

fn capture_hand_screenshot_with_client(
    client: &UdsClient,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let body = match payload {
        None | Some(Value::Null) => json!({}),
        Some(obj) if obj.is_object() => obj,
        Some(_) => return Err("screenshot payload must be a JSON object".to_owned()),
    };
    let path = format!("/v1/hands/{valid_id}/screenshot");

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn capture_hand_pdf_with_client(
    client: &UdsClient,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_hand_id(&hand_id)?;
    let body = match payload {
        None | Some(Value::Null) => json!({}),
        Some(obj) if obj.is_object() => obj,
        Some(_) => return Err("pdf export payload must be a JSON object".to_owned()),
    };
    let path = format!("/v1/hands/{valid_id}/pdf");

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn start_script_recording_with_client(
    client: &UdsClient,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("hand_id", &hand_id)?;
    let body = match payload {
        None | Some(Value::Null) => json!({}),
        Some(obj) if obj.is_object() => obj,
        Some(_) => {
            return Err("script recording start payload must be a JSON object".to_owned());
        }
    };
    let path = format!("/v1/hands/{valid_id}/record/start");

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

fn get_script_recording_status_with_client(
    client: &UdsClient,
    hand_id: String,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("hand_id", &hand_id)?;
    let path = format!("/v1/hands/{valid_id}/record/status");

    map_bridge_result(client.get_json::<Value>(&path))
}

fn stop_script_recording_with_client(
    client: &UdsClient,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    let valid_id = validate_path_segment("hand_id", &hand_id)?;
    let body = match payload {
        None | Some(Value::Null) => json!({}),
        Some(obj) if obj.is_object() => obj,
        Some(_) => {
            return Err("script recording stop payload must be a JSON object".to_owned());
        }
    };
    if let Some(raw_name) = body.get("script_name") {
        match raw_name {
            Value::Null => {}
            Value::String(name) => {
                validate_path_segment("script_name", name)?;
            }
            _ => return Err("script recording stop `script_name` must be a string".to_owned()),
        }
    }
    let path = format!("/v1/hands/{valid_id}/record/stop");

    map_bridge_result(client.post_json::<Value, Value>(&path, &body))
}

#[tauri::command]
fn daemon_health() -> Result<DaemonHealthDto, String> {
    daemon_health_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn list_hands() -> Result<HandsListDto, String> {
    list_hands_with_client(&UdsClient::from_env())
}

async fn browser_operation<T: Send + 'static>(
    operation: impl FnOnce(UdsClient) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        operation(UdsClient::from_env().with_timeout_duration(BROWSER_OPERATION_TIMEOUT))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn create_hand(
    name: String,
    enclave: Option<String>,
    url: Option<String>,
    engine_mode: Option<String>,
    engine: Option<String>,
    interaction_mode: Option<String>,
) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| {
        create_hand_with_client(
            &client,
            name,
            enclave,
            url,
            engine_mode,
            engine,
            interaction_mode,
        )
    })
    .await
}

#[tauri::command]
async fn delete_hand(hand_id: String) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| delete_hand_with_client(&client, hand_id)).await
}

#[tauri::command]
fn get_hand(hand_id: String) -> Result<BridgeResponseDto, String> {
    get_hand_with_client(&UdsClient::from_env(), &hand_id)
}

#[tauri::command]
async fn navigate_hand(hand_id: String, payload: Value) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| hand_page_operation(&client, &hand_id, "navigate", payload))
        .await
}

#[tauri::command]
async fn snapshot_hand(hand_id: String, payload: Value) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| hand_page_operation(&client, &hand_id, "snapshot", payload))
        .await
}

#[tauri::command]
async fn takeover_hand(hand_id: String, reason: Option<String>) -> Result<TakeoverAckDto, String> {
    browser_operation(move |client| takeover_hand_with_client(&client, hand_id, reason)).await
}

#[tauri::command]
async fn resume_hand(
    hand_id: String,
    human_note: Option<String>,
    snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    browser_operation(move |client| resume_hand_with_client(&client, hand_id, human_note, snapshot))
        .await
}

#[tauri::command]
async fn send_hand_input(hand_id: String, payload: Value) -> Result<BridgeResponseDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        send_hand_input_with_client(&UdsClient::from_env(), hand_id, payload)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn hibernate_hand(
    hand_id: String,
    reason: Option<String>,
) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| hibernate_hand_with_client(&client, hand_id, reason)).await
}

#[tauri::command]
async fn migrate_hand(
    hand_id: String,
    target_mode: String,
    target_engine: Option<String>,
    reason: Option<String>,
) -> Result<BridgeResponseDto, String> {
    browser_operation(move |client| {
        migrate_hand_with_client(&client, hand_id, target_mode, target_engine, reason)
    })
    .await
}

#[tauri::command]
fn launch_swarm_run(payload: Value) -> Result<BridgeResponseDto, String> {
    launch_swarm_run_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn start_dag_run(payload: Value) -> Result<BridgeResponseDto, String> {
    start_dag_run_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn list_dag_runs() -> Result<BridgeResponseDto, String> {
    list_dag_runs_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn approve_dag_node(
    run_id: String,
    node_id: String,
    approved: bool,
    note: Option<String>,
) -> Result<BridgeResponseDto, String> {
    approve_dag_node_with_client(&UdsClient::from_env(), run_id, node_id, approved, note)
}

#[tauri::command]
fn enclave_proxy_status(enclave: String) -> Result<BridgeResponseDto, String> {
    enclave_proxy_status_with_client(&UdsClient::from_env(), enclave)
}

#[tauri::command]
fn toggle_enclave_proxy(
    enclave: String,
    start: bool,
    upstream_url: Option<String>,
    fail_closed: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    toggle_enclave_proxy_with_client(
        &UdsClient::from_env(),
        enclave,
        start,
        upstream_url,
        fail_closed,
    )
}

#[tauri::command]
fn governor_status() -> Result<BridgeResponseDto, String> {
    governor_status_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn enforce_ram_governor(
    dry_run: Option<bool>,
    force_target_mb: Option<u64>,
) -> Result<BridgeResponseDto, String> {
    enforce_ram_governor_with_client(&UdsClient::from_env(), dry_run, force_target_mb)
}

#[tauri::command]
fn list_audit_events(limit: Option<usize>) -> Result<AuditEventsDto, String> {
    list_audit_events_with_client(&UdsClient::from_env(), limit)
}

#[tauri::command]
fn license_status() -> Result<Value, String> {
    license_status_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn resume_dag_run(run_id: String, concurrency: Option<usize>) -> Result<BridgeResponseDto, String> {
    resume_dag_run_with_client(&UdsClient::from_env(), run_id, concurrency)
}

#[tauri::command]
fn get_engine_matrix() -> Result<BridgeResponseDto, String> {
    get_engine_matrix_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn get_enclave_isolation(enclave: String) -> Result<BridgeResponseDto, String> {
    get_enclave_isolation_with_client(&UdsClient::from_env(), enclave)
}

#[tauri::command]
fn export_audit_chain(
    format: Option<String>,
    enclave: Option<String>,
    limit: Option<usize>,
) -> Result<BridgeResponseDto, String> {
    export_audit_chain_with_client(&UdsClient::from_env(), format, enclave, limit)
}

#[tauri::command]
fn invoke_api_hand(payload: Value) -> Result<BridgeResponseDto, String> {
    invoke_api_hand_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn invoke_mcp_hand(payload: Value) -> Result<BridgeResponseDto, String> {
    invoke_mcp_hand_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn invoke_desktop_action(payload: Value) -> Result<BridgeResponseDto, String> {
    invoke_desktop_action_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn verify_license_key(license_key: String) -> Result<BridgeResponseDto, String> {
    verify_license_key_with_client(&UdsClient::from_env(), license_key)
}

#[tauri::command]
fn activate_license_key(license_key: String) -> Result<BridgeResponseDto, String> {
    activate_license_key_with_client(&UdsClient::from_env(), license_key)
}

#[tauri::command]
fn get_rbac_status() -> Result<BridgeResponseDto, String> {
    get_rbac_status_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn get_fleet_snapshot() -> Result<BridgeResponseDto, String> {
    get_fleet_snapshot_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn register_fleet_node(payload: Value) -> Result<BridgeResponseDto, String> {
    register_fleet_node_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn list_schedules() -> Result<BridgeResponseDto, String> {
    list_schedules_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn create_schedule(payload: Value) -> Result<BridgeResponseDto, String> {
    create_schedule_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn get_schedule(schedule_id: String) -> Result<BridgeResponseDto, String> {
    get_schedule_with_client(&UdsClient::from_env(), schedule_id)
}

#[tauri::command]
fn trigger_schedule(schedule_id: String) -> Result<BridgeResponseDto, String> {
    trigger_schedule_with_client(&UdsClient::from_env(), schedule_id)
}

#[tauri::command]
fn complete_schedule(
    schedule_id: String,
    note: Option<String>,
    resume_after_verification: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    complete_schedule_with_client(
        &UdsClient::from_env(),
        schedule_id,
        note,
        resume_after_verification,
    )
}

#[tauri::command]
fn cancel_schedule(schedule_id: String) -> Result<BridgeResponseDto, String> {
    cancel_schedule_with_client(&UdsClient::from_env(), schedule_id)
}

#[tauri::command]
fn ota_update_status() -> Result<BridgeResponseDto, String> {
    ota_update_status_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn ota_update_check(
    channel: Option<String>,
    manifest_url: Option<String>,
) -> Result<BridgeResponseDto, String> {
    ota_update_check_with_client(&UdsClient::from_env(), channel, manifest_url)
}

#[tauri::command]
fn ota_update_stage(payload: Option<Value>) -> Result<BridgeResponseDto, String> {
    ota_update_stage_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn ota_update_apply(
    defer_while_busy: Option<bool>,
    force: Option<bool>,
    dry_run: Option<bool>,
) -> Result<BridgeResponseDto, String> {
    ota_update_apply_with_client(&UdsClient::from_env(), defer_while_busy, force, dry_run)
}

#[tauri::command]
fn ota_update_rollback() -> Result<BridgeResponseDto, String> {
    ota_update_rollback_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn system_reload_config(
    config_path: Option<String>,
    enclaves_dir: Option<String>,
) -> Result<BridgeResponseDto, String> {
    system_reload_config_with_client(&UdsClient::from_env(), config_path, enclaves_dir)
}

#[tauri::command]
fn list_scripts() -> Result<BridgeResponseDto, String> {
    list_scripts_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn get_script(name: String) -> Result<BridgeResponseDto, String> {
    get_script_with_client(&UdsClient::from_env(), name)
}

#[tauri::command]
fn save_script(payload: Value) -> Result<BridgeResponseDto, String> {
    save_script_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn delete_script(name: String) -> Result<BridgeResponseDto, String> {
    delete_script_with_client(&UdsClient::from_env(), name)
}

#[tauri::command]
fn run_script_hand(payload: Value) -> Result<BridgeResponseDto, String> {
    run_script_hand_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn ota_get_policy() -> Result<BridgeResponseDto, String> {
    ota_get_policy_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn ota_set_policy(payload: Value) -> Result<BridgeResponseDto, String> {
    ota_set_policy_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn start_script_recording(
    endpoint: Option<String>,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    start_script_recording_with_client(&uds_client_for_endpoint(endpoint), hand_id, payload)
}

#[tauri::command]
fn get_script_recording_status(
    endpoint: Option<String>,
    hand_id: String,
) -> Result<BridgeResponseDto, String> {
    get_script_recording_status_with_client(&uds_client_for_endpoint(endpoint), hand_id)
}

#[tauri::command]
fn stop_script_recording(
    endpoint: Option<String>,
    hand_id: String,
    payload: Option<Value>,
) -> Result<BridgeResponseDto, String> {
    stop_script_recording_with_client(&uds_client_for_endpoint(endpoint), hand_id, payload)
}

#[tauri::command]
fn get_hand_console_logs(
    endpoint: Option<String>,
    hand_id: String,
    query: Option<Value>,
    bearer_token: Option<String>,
) -> Result<BridgeResponseDto, String> {
    get_hand_console_logs_with_client(
        &uds_client_for_endpoint_and_token(endpoint, bearer_token),
        hand_id,
        query,
    )
}

#[tauri::command]
fn get_hand_network_logs(
    endpoint: Option<String>,
    hand_id: String,
    query: Option<Value>,
    bearer_token: Option<String>,
) -> Result<BridgeResponseDto, String> {
    get_hand_network_logs_with_client(
        &uds_client_for_endpoint_and_token(endpoint, bearer_token),
        hand_id,
        query,
    )
}

#[tauri::command]
async fn capture_hand_screenshot(
    endpoint: Option<String>,
    hand_id: String,
    payload: Option<Value>,
    bearer_token: Option<String>,
) -> Result<BridgeResponseDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        capture_hand_screenshot_with_client(
            &uds_client_for_endpoint_and_token(endpoint, bearer_token)
                .with_timeout_duration(EXPORT_TIMEOUT),
            hand_id,
            payload,
        )
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
fn capture_hand_pdf(
    endpoint: Option<String>,
    hand_id: String,
    payload: Option<Value>,
    bearer_token: Option<String>,
) -> Result<BridgeResponseDto, String> {
    capture_hand_pdf_with_client(
        &uds_client_for_endpoint_and_token(endpoint, bearer_token)
            .with_timeout_duration(EXPORT_TIMEOUT),
        hand_id,
        payload,
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        daemon_health,
        list_hands,
        create_hand,
        get_hand,
        delete_hand,
        navigate_hand,
        snapshot_hand,
        takeover_hand,
        resume_hand,
        send_hand_input,
        hibernate_hand,
        migrate_hand,
        launch_swarm_run,
        start_dag_run,
        list_dag_runs,
        approve_dag_node,
        enclave_proxy_status,
        toggle_enclave_proxy,
        governor_status,
        enforce_ram_governor,
        list_audit_events,
        license_status,
        resume_dag_run,
        get_engine_matrix,
        get_enclave_isolation,
        export_audit_chain,
        invoke_api_hand,
        invoke_mcp_hand,
        invoke_desktop_action,
        verify_license_key,
        activate_license_key,
        get_rbac_status,
        get_fleet_snapshot,
        register_fleet_node,
        list_schedules,
        create_schedule,
        get_schedule,
        trigger_schedule,
        complete_schedule,
        cancel_schedule,
        ota_update_status,
        ota_update_check,
        ota_update_stage,
        ota_update_apply,
        ota_update_rollback,
        system_reload_config,
        list_scripts,
        get_script,
        save_script,
        delete_script,
        run_script_hand,
        ota_get_policy,
        ota_set_policy,
        start_script_recording,
        get_script_recording_status,
        stop_script_recording,
        get_hand_console_logs,
        get_hand_network_logs,
        capture_hand_screenshot,
        capture_hand_pdf,
    ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("sahasra-desk failed to launch Tauri runtime: {err}");
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use super::*;

    static NEXT_TEST_SOCK: AtomicU64 = AtomicU64::new(1);

    struct TestSocket {
        path: PathBuf,
    }

    impl TestSocket {
        fn new(tag: &str) -> Self {
            let id = NEXT_TEST_SOCK.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("shs-lib-{tag}-{pid}-{id}.sock"));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }

        fn client(&self) -> UdsClient {
            UdsClient::new(&self.path)
        }
    }

    impl Drop for TestSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn serve_once(
        sock: &TestSocket,
        status: &str,
        body: &str,
    ) -> thread::JoinHandle<(String, String)> {
        let listener = UnixListener::bind(&sock.path).unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut req_body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut req_body).unwrap();
            }
            drop(reader);
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            (
                req_line.trim().to_owned(),
                String::from_utf8(req_body).unwrap(),
            )
        })
    }

    #[test]
    fn daemon_health_normalizes_core_and_docs_payloads_and_offline() {
        // sahasra-core HealthResponse keys
        let sock = TestSocket::new("hcore");
        let core_body = r#"{"ok":true,"data":{"status":"ok","version":"0.2.1","pid":48210,"uptime_secs":345,"edition":"pro","active_hands":4,"total_rss_mb":1600,"max_ram_mb":2048,"socket_path":"/tmp/sahasrad.sock"},"error":null}"#;
        let handle = serve_once(&sock, "200 OK", core_body);

        let dto = daemon_health_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/health HTTP/1.1");
        assert!(dto.daemon_connected);
        assert_eq!(dto.status, "ok");
        assert_eq!(dto.daemon_version, "0.2.1");
        assert_eq!(dto.pid, 48210);
        assert_eq!(dto.uptime_sec, 345);
        assert_eq!(dto.active_hands, 4);
        assert_eq!(dto.edition, "pro");
        assert_eq!(dto.ram_budget.used_mb, 1600);
        assert_eq!(dto.ram_budget.limit_mb, 2048);
        assert_eq!(dto.ram_budget.watermark, "soft");
        assert!(dto.error_message.is_none());

        // docs/05 HealthResponse keys
        let sock2 = TestSocket::new("hdoc");
        let docs_body = r#"{"status":"degraded","daemon_version":"0.3.0","pid":99,"uptime_sec":77,"socket_path":"/tmp/doc.sock","available_engines":["full","eco"],"active_hands":2,"max_hands":8,"ram_budget":{"used_mb":3600,"limit_mb":4000,"ratio":0.9,"watermark":"hard"},"edition":"team"}"#;
        let handle = serve_once(&sock2, "200 OK", docs_body);

        let dto2 = daemon_health_with_client(&sock2.client()).unwrap();
        let _ = handle.join().unwrap();
        assert!(dto2.daemon_connected);
        assert_eq!(dto2.status, "degraded");
        assert_eq!(dto2.daemon_version, "0.3.0");
        assert_eq!(dto2.uptime_sec, 77);
        assert_eq!(dto2.available_engines, vec!["full", "eco"]);
        assert_eq!(dto2.max_hands, 8);
        assert_eq!(dto2.ram_budget.watermark, "hard");
        assert_eq!(dto2.edition, "team");

        // Offline fallback (no listener)
        let missing = TestSocket::new("hoff");
        let offline = daemon_health_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert_eq!(offline.status, "offline");
        assert!(offline.error_message.is_some());
    }

    #[test]
    fn list_hands_supports_array_and_wrapped_object_and_offline() {
        let sock = TestSocket::new("hlist1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hands":[{"hand_id":"h1"},{"hand_id":"h2"}]},"error":null}"#,
        );
        let res = list_hands_with_client(&sock.client()).unwrap();
        let _ = handle.join().unwrap();
        assert!(res.daemon_connected);
        assert_eq!(res.hands.len(), 2);

        let sock2 = TestSocket::new("hlist2");
        let handle = serve_once(&sock2, "200 OK", r#"[{"hand_id":"h3"}]"#);
        let res2 = list_hands_with_client(&sock2.client()).unwrap();
        let _ = handle.join().unwrap();
        assert!(res2.daemon_connected);
        assert_eq!(res2.hands.len(), 1);
        assert_eq!(res2.hands[0]["hand_id"], "h3");

        let missing = TestSocket::new("hlistoff");
        let offline = list_hands_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(offline.hands.is_empty());
        assert!(offline.error_message.is_some());
    }

    #[test]
    fn create_and_delete_hand_validate_and_forward() {
        // create_hand forwards JSON body
        let sock = TestSocket::new("hcreate");
        let handle = serve_once(
            &sock,
            "201 Created",
            r#"{"ok":true,"data":{"hand_id":"h8","name":"worker-1"},"error":null}"#,
        );
        let res = create_hand_with_client(
            &sock.client(),
            "worker-1".to_owned(),
            Some("research".to_owned()),
            Some("https://example.com".to_owned()),
            Some("eco".to_owned()),
            Some("native_http_eco".to_owned()),
            Some("observe".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands HTTP/1.1");
        let parsed_body: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(parsed_body["name"], "worker-1");
        assert_eq!(parsed_body["enclave"], "research");
        assert_eq!(parsed_body["url"], "https://example.com");
        assert_eq!(parsed_body["engine_mode"], "eco");
        assert_eq!(parsed_body["engine"], "native_http_eco");
        assert_eq!(parsed_body["interaction_mode"], "observe");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["hand_id"], "h8");

        // delete_hand rejects dangerous IDs
        let missing = TestSocket::new("hdelbad");
        for bad in [
            "",
            "h1/extra",
            "h1?force=1",
            "h1#frag",
            "../etc",
            "a..b",
            "h1 h2",
        ] {
            assert!(
                delete_hand_with_client(&missing.client(), bad.to_owned()).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        // delete_hand forwards valid ID
        let sock2 = TestSocket::new("hdelok");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h8","deleted":true},"error":null}"#,
        );
        let del = delete_hand_with_client(&sock2.client(), "h8".to_owned()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "DELETE /v1/hands/h8 HTTP/1.1");
        assert!(del.daemon_connected);
        assert!(del.ok);
    }

    #[test]
    fn takeover_and_resume_hand_forward_payloads() {
        let sock = TestSocket::new("take");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","state":"Paused","pause_reason":"Takeover","takeover_token":"tk_live_9","agent_queue_frozen":true,"zero_restart":true},"error":null}"#,
        );
        let ack = takeover_hand_with_client(
            &sock.client(),
            "h3".to_owned(),
            Some("MFA verification".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h3/takeover HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap()["reason"],
            "MFA verification"
        );
        assert!(ack.daemon_connected);
        assert_eq!(ack.takeover_token, "tk_live_9");
        assert!(ack.agent_queue_frozen);
        assert!(ack.zero_restart);

        let sock2 = TestSocket::new("res");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","previous_state":"Paused","state":"Running","url":"https://app.example.com/home","snapshot_rev":14,"human_note":"2FA done"},"error":null}"#,
        );
        let res = resume_hand_with_client(
            &sock2.client(),
            "h3".to_owned(),
            Some("2FA done".to_owned()),
            Some(true),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h3/resume HTTP/1.1");
        let sent: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(sent["note"], "2FA done");
        assert_eq!(sent["snapshot"], true);
        assert!(res.daemon_connected);
        assert_eq!(res.snapshot_rev, 14);
        assert_eq!(res.human_note.as_deref(), Some("2FA done"));
    }

    #[test]
    fn browser_page_operations_forward_paths_payloads_and_errors() {
        let socket = TestSocket::new("gethand");
        let server = serve_once(
            &socket,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","state":"running","pid":7},"error":null}"#,
        );
        let response = get_hand_with_client(&socket.client(), "h7").unwrap();
        assert_eq!(server.join().unwrap().0, "GET /v1/hands/h7 HTTP/1.1");
        assert_eq!(response.data.unwrap()["pid"], 7);

        let socket = TestSocket::new("nav");
        let server = serve_once(
            &socket,
            "200 OK",
            r#"{"ok":true,"data":{"url":"about:blank","title":"","snapshot_rev":1}}"#,
        );
        let payload = json!({"action": "reload"});
        let response =
            hand_page_operation(&socket.client(), "h7", "navigate", payload.clone()).unwrap();
        let (line, body) = server.join().unwrap();
        assert_eq!(line, "POST /v1/hands/h7/navigate HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), payload);
        assert_eq!(response.data.unwrap()["url"], "about:blank");

        let socket = TestSocket::new("axs");
        let server = serve_once(
            &socket,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"POLICY_DENIED","message":"cannot inspect Hand","retryable":false}}"#,
        );
        let error =
            hand_page_operation(&socket.client(), "h7", "snapshot", json!({"mode": "full"}))
                .unwrap_err();
        assert_eq!(
            server.join().unwrap().0,
            "POST /v1/hands/h7/snapshot HTTP/1.1"
        );
        assert!(error.contains("HTTP 403"));
        assert!(error.contains("cannot inspect Hand"));

        let missing = TestSocket::new("pageoff").client();
        assert!(
            !get_hand_with_client(&missing, "h7")
                .unwrap()
                .daemon_connected
        );
        assert!(hand_page_operation(&missing, "../h7", "snapshot", json!({})).is_err());
        assert!(hand_page_operation(&missing, "h7", "snapshot", Value::Null).is_err());
    }

    #[test]
    fn swarm_audit_and_license_commands_work_online_and_offline() {
        // launch_swarm_run
        let sock = TestSocket::new("swarm");
        let handle = serve_once(
            &sock,
            "201 Created",
            r#"{"ok":true,"data":{"swarm_id":"sw_42","total":2},"error":null}"#,
        );
        let swarm_res = launch_swarm_run_with_client(
            &sock.client(),
            json!({"concurrency": 2, "enclave": "research", "tasks": []}),
        )
        .unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/swarms HTTP/1.1");
        assert!(swarm_res.daemon_connected);
        assert_eq!(swarm_res.data.unwrap()["swarm_id"], "sw_42");

        // list_audit_events with ?limit=N and 404 fallback
        let sock2 = TestSocket::new("aud1");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"events":[{"id":"e1","action":"hand.create"}]},"error":null}"#,
        );
        let audit = list_audit_events_with_client(&sock2.client(), Some(25)).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/audit?limit=25 HTTP/1.1");
        assert!(audit.daemon_connected);
        assert_eq!(audit.events.len(), 1);

        let sock3 = TestSocket::new("aud404");
        let handle = serve_once(
            &sock3,
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"audit endpoint unavailable","retryable":false}}"#,
        );
        let audit_404 = list_audit_events_with_client(&sock3.client(), None).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/audit HTTP/1.1");
        assert!(audit_404.daemon_connected);
        assert!(audit_404.events.is_empty());

        // license_status online & offline
        let sock4 = TestSocket::new("lic");
        let handle = serve_once(
            &sock4,
            "200 OK",
            r#"{"ok":true,"data":{"edition":"pro","valid":true,"seats":1},"error":null}"#,
        );
        let lic = license_status_with_client(&sock4.client()).unwrap();
        let _ = handle.join().unwrap();
        assert_eq!(lic["daemon_connected"], true);
        assert_eq!(lic["edition"], "pro");

        let missing = TestSocket::new("licoff");
        let lic_off = license_status_with_client(&missing.client()).unwrap();
        assert_eq!(lic_off["daemon_connected"], false);
        assert_eq!(lic_off["edition"], "community");
        assert_eq!(lic_off["offline_verified"], true);
    }

    const INVALID_PATH_SEGMENTS: [&str; 12] = [
        "",
        "   ",
        " h1",
        "h1 ",
        ".",
        "../etc",
        "a..b",
        "h1/extra",
        "h1\\extra",
        "h1?force=1",
        "h1#frag",
        "h1%20x",
    ];

    #[test]
    fn hibernate_hand_validates_forwards_and_handles_offline() {
        let missing = TestSocket::new("hibbad");
        for bad in INVALID_PATH_SEGMENTS
            .into_iter()
            .chain(["h1 h2", "h1\nh2", "h1\th2"])
        {
            assert!(
                hibernate_hand_with_client(&missing.client(), bad.to_owned(), None).is_err(),
                "expected hand_id `{bad}` to be rejected"
            );
        }

        // Online forwarding with trimmed reason
        let sock = TestSocket::new("hib1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h4","previous_state":"Running","state":"Hibernated","checkpoint_rev":7,"reclaimed_mb":162,"rss_mb":0},"error":null}"#,
        );
        let res = hibernate_hand_with_client(
            &sock.client(),
            "h4".to_owned(),
            Some("  idle eviction  ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h4/hibernate HTTP/1.1");
        let sent: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(sent, json!({ "reason": "idle eviction" }));
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["state"], "Hibernated");
        assert_eq!(data["checkpoint_rev"], 7);
        assert_eq!(data["rss_mb"], 0);

        // Whitespace-only reason normalizes to null
        let sock2 = TestSocket::new("hib2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h4","state":"Hibernated"},"error":null}"#,
        );
        let res2 =
            hibernate_hand_with_client(&sock2.client(), "h4".to_owned(), Some("   ".to_owned()))
                .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h4/hibernate HTTP/1.1");
        let sent2: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(sent2, json!({ "reason": null }));
        assert!(res2.daemon_connected);
        assert!(res2.ok);

        // Offline fallback
        let offline = hibernate_hand_with_client(&missing.client(), "h4".to_owned(), None).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP error surfaces as Err
        let sock3 = TestSocket::new("hiberr");
        let handle = serve_once(
            &sock3,
            "409 Conflict",
            r#"{"ok":false,"data":null,"error":{"code":"INVALID_STATE","message":"hand already closed","retryable":false}}"#,
        );
        let err = hibernate_hand_with_client(&sock3.client(), "h4".to_owned(), None).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err.contains("hand already closed"));
    }

    #[test]
    fn migrate_hand_validates_mode_and_id_forwards_and_handles_offline() {
        let missing = TestSocket::new("migbad");
        for bad in INVALID_PATH_SEGMENTS {
            assert!(
                migrate_hand_with_client(
                    &missing.client(),
                    bad.to_owned(),
                    "eco".to_owned(),
                    None,
                    None
                )
                .is_err(),
                "expected hand_id `{bad}` to be rejected"
            );
        }
        for bad_mode in ["", "   ", "cli", "turbo", "eco-mode", "full2"] {
            assert!(
                migrate_hand_with_client(
                    &missing.client(),
                    "h2".to_owned(),
                    bad_mode.to_owned(),
                    None,
                    None
                )
                .is_err(),
                "expected target_mode `{bad_mode}` to be rejected"
            );
        }

        // Online forwarding normalizing mode + trimming optional fields
        let sock = TestSocket::new("mig1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h2","from_mode":"full","to_mode":"eco","new_rss_mb":68},"error":null}"#,
        );
        let res = migrate_hand_with_client(
            &sock.client(),
            "h2".to_owned(),
            " ECO ".to_owned(),
            Some("  lite-chromium  ".to_owned()),
            Some("  RAM pressure  ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h2/migrate HTTP/1.1");
        let sent: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(
            sent,
            json!({
                "target_mode": "eco",
                "target_engine": "lite-chromium",
                "reason": "RAM pressure",
            })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["to_mode"], "eco");

        // Optional empty/None target_engine and reason omitted from JSON body
        let sock2 = TestSocket::new("mig2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h2","from_mode":"eco","to_mode":"full"},"error":null}"#,
        );
        let res2 = migrate_hand_with_client(
            &sock2.client(),
            "h2".to_owned(),
            "Full".to_owned(),
            Some("   ".to_owned()),
            None,
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h2/migrate HTTP/1.1");
        let sent2: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(sent2, json!({ "target_mode": "full" }));
        assert!(res2.daemon_connected);
        assert!(res2.ok);

        // Offline fallback
        let offline = migrate_hand_with_client(
            &missing.client(),
            "h2".to_owned(),
            "eco".to_owned(),
            None,
            None,
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP error surfaces as Err
        let sock3 = TestSocket::new("migerr");
        let handle = serve_once(
            &sock3,
            "400 Bad Request",
            r#"{"ok":false,"data":null,"error":{"code":"UNSUPPORTED","message":"eco engine unavailable","retryable":false}}"#,
        );
        let err = migrate_hand_with_client(
            &sock3.client(),
            "h2".to_owned(),
            "eco".to_owned(),
            None,
            None,
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err.contains("eco engine unavailable"));
    }

    #[test]
    fn start_dag_run_validates_object_forwards_and_handles_offline() {
        let missing = TestSocket::new("dagstbad");
        for bad in [
            json!([]),
            json!("workflow"),
            json!(42),
            json!(true),
            Value::Null,
        ] {
            assert!(
                start_dag_run_with_client(&missing.client(), bad).is_err(),
                "expected non-object payload to be rejected"
            );
        }

        // Online forwarding
        let sock = TestSocket::new("dagst1");
        let handle = serve_once(
            &sock,
            "201 Created",
            r#"{"ok":true,"data":{"run_id":"dag_99","workflow_name":"release-check-dag","status":"paused_for_approval"},"error":null}"#,
        );
        let payload = json!({
            "workflow_name": "release-check-dag",
            "enclave": "work",
            "nodes": [
                { "id": "pr_check", "kind": "browser", "url": "https://github.com/org/repo/pull/1" },
                { "id": "gate_1", "kind": "approval", "depends_on": ["pr_check"] }
            ]
        });
        let res = start_dag_run_with_client(&sock.client(), payload.clone()).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/dags/runs HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["run_id"], "dag_99");

        // Offline fallback
        let offline =
            start_dag_run_with_client(&missing.client(), json!({"workflow_name": "demo"})).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // HTTP error surfaces as Err
        let sock2 = TestSocket::new("dagsterr");
        let handle = serve_once(
            &sock2,
            "422 Unprocessable Entity",
            r#"{"ok":false,"data":null,"error":{"code":"CYCLE","message":"dag contains cycle","retryable":false}}"#,
        );
        let err = start_dag_run_with_client(&sock2.client(), json!({"workflow_name": "bad"}))
            .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err.contains("dag contains cycle"));
    }

    #[test]
    fn list_dag_runs_normalizes_payloads_handles_404_and_offline() {
        // Bare array -> { "runs": [...] }
        let sock = TestSocket::new("dagls1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"[{"run_id":"dag_1"},{"run_id":"dag_2"}]"#,
        );
        let res = list_dag_runs_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/dags/runs HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(
            res.data.unwrap(),
            json!({ "runs": [{ "run_id": "dag_1" }, { "run_id": "dag_2" }] })
        );

        // Object with "runs" array -> kept as-is
        let sock2 = TestSocket::new("dagls2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"runs":[{"run_id":"dag_3"}],"total":1},"error":null}"#,
        );
        let res2 = list_dag_runs_with_client(&sock2.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/dags/runs HTTP/1.1");
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert_eq!(
            res2.data.unwrap(),
            json!({ "runs": [{ "run_id": "dag_3" }], "total": 1 })
        );

        // Null payload -> { "runs": [] }
        let sock3 = TestSocket::new("dagls3");
        let handle = serve_once(&sock3, "200 OK", r#"{"ok":true,"data":null,"error":null}"#);
        let res3 = list_dag_runs_with_client(&sock3.client()).unwrap();
        let _ = handle.join().unwrap();
        assert!(res3.daemon_connected);
        assert!(res3.ok);
        assert_eq!(res3.data.unwrap(), json!({ "runs": [] }));

        // HTTP 404 -> online empty runs fallback
        let sock4 = TestSocket::new("dagls404");
        let handle = serve_once(
            &sock4,
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"dag route unavailable","retryable":false}}"#,
        );
        let res404 = list_dag_runs_with_client(&sock4.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/dags/runs HTTP/1.1");
        assert!(res404.daemon_connected);
        assert!(res404.ok);
        assert!(res404.error_message.is_none());
        assert_eq!(res404.data.unwrap(), json!({ "runs": [] }));

        // Offline fallback
        let missing = TestSocket::new("daglsoff");
        let offline = list_dag_runs_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Unexpected primitive payload -> Err
        let sock5 = TestSocket::new("daglsbad");
        let handle = serve_once(&sock5, "200 OK", r#"42"#);
        assert!(list_dag_runs_with_client(&sock5.client()).is_err());
        let _ = handle.join().unwrap();
    }

    #[test]
    fn approve_dag_node_validates_segments_forwards_and_handles_offline() {
        let missing = TestSocket::new("dagapbad");
        for bad in INVALID_PATH_SEGMENTS {
            assert!(
                approve_dag_node_with_client(
                    &missing.client(),
                    bad.to_owned(),
                    "gate_1".to_owned(),
                    true,
                    None
                )
                .is_err(),
                "expected run_id `{bad}` to be rejected"
            );
            assert!(
                approve_dag_node_with_client(
                    &missing.client(),
                    "dag_1".to_owned(),
                    bad.to_owned(),
                    true,
                    None
                )
                .is_err(),
                "expected node_id `{bad}` to be rejected"
            );
        }

        // Online approve with trimmed note
        let sock = TestSocket::new("dagap1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"dag_1","status":"completed"},"error":null}"#,
        );
        let res = approve_dag_node_with_client(
            &sock.client(),
            "dag_1".to_owned(),
            "gate_prod".to_owned(),
            true,
            Some("  Verified diff and tests  ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/dags/runs/dag_1/approve HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "node_id": "gate_prod",
                "approved": true,
                "note": "Verified diff and tests",
            })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["status"], "completed");

        // Online reject with empty note -> null
        let sock2 = TestSocket::new("dagap2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"dag_1","status":"rejected"},"error":null}"#,
        );
        let res2 = approve_dag_node_with_client(
            &sock2.client(),
            "dag_1".to_owned(),
            "gate_prod".to_owned(),
            false,
            Some("   ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/dags/runs/dag_1/approve HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "node_id": "gate_prod",
                "approved": false,
                "note": null,
            })
        );
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert_eq!(res2.data.unwrap()["status"], "rejected");

        // Offline fallback
        let offline = approve_dag_node_with_client(
            &missing.client(),
            "dag_1".to_owned(),
            "gate_prod".to_owned(),
            true,
            None,
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());
    }

    #[test]
    fn enclave_proxy_status_validates_handles_404_and_offline() {
        let missing = TestSocket::new("pxstbad");
        for bad in INVALID_PATH_SEGMENTS {
            assert!(
                enclave_proxy_status_with_client(&missing.client(), bad.to_owned()).is_err(),
                "expected enclave `{bad}` to be rejected"
            );
        }

        // Online 200 OK
        let sock = TestSocket::new("pxst1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"research","running":true,"listen_addr":"127.0.0.1:49101","fail_closed":true,"allowed_requests":42,"blocked_requests":3,"fail_closed_blocks":1,"active_tunnels":2},"error":null}"#,
        );
        let res = enclave_proxy_status_with_client(&sock.client(), "research".to_owned()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/enclaves/research/proxy/status HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        let data = res.data.unwrap();
        assert_eq!(data["enclave"], "research");
        assert_eq!(data["running"], true);
        assert_eq!(data["allowed_requests"], 42);
        assert_eq!(data["fail_closed_blocks"], 1);

        // Online 404 Not Found -> default stopped fail-closed DTO
        let sock404 = TestSocket::new("pxst404");
        let handle = serve_once(
            &sock404,
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"proxy not started","retryable":false}}"#,
        );
        let res404 =
            enclave_proxy_status_with_client(&sock404.client(), "staging".to_owned()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/enclaves/staging/proxy/status HTTP/1.1");
        assert!(res404.daemon_connected);
        assert!(res404.ok);
        assert!(res404.error_message.is_none());
        assert_eq!(
            res404.data.unwrap(),
            json!({
                "enclave": "staging",
                "running": false,
                "fail_closed": true,
                "allowed_requests": 0,
                "blocked_requests": 0,
                "fail_closed_blocks": 0,
                "active_tunnels": 0,
            })
        );

        // Offline fallback
        let offline =
            enclave_proxy_status_with_client(&missing.client(), "research".to_owned()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-404 HTTP error surfaces as Err
        let sock500 = TestSocket::new("pxst500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"INTERNAL","message":"proxy probe failed","retryable":true}}"#,
        );
        let err =
            enclave_proxy_status_with_client(&sock500.client(), "research".to_owned()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err.contains("proxy probe failed"));
    }

    #[test]
    fn toggle_enclave_proxy_validates_start_and_stop_and_handles_offline() {
        let missing = TestSocket::new("pxtgbad");
        for bad in INVALID_PATH_SEGMENTS {
            assert!(
                toggle_enclave_proxy_with_client(
                    &missing.client(),
                    bad.to_owned(),
                    true,
                    None,
                    None
                )
                .is_err(),
                "expected enclave `{bad}` to be rejected"
            );
        }

        // Start with explicit upstream_url and fail_closed = Some(false)
        let sock = TestSocket::new("pxtg1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"work","running":true,"fail_closed":false,"listen_addr":"127.0.0.1:49102"},"error":null}"#,
        );
        let res = toggle_enclave_proxy_with_client(
            &sock.client(),
            "work".to_owned(),
            true,
            Some("  http://127.0.0.1:8888  ".to_owned()),
            Some(false),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/enclaves/work/proxy/start HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "routing_mode": "proxy",
                "upstream_endpoint": "http://127.0.0.1:8888",
            })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["running"], true);

        // Start with explicit upstream_url and fail_closed = Some(true)
        let sock_strict = TestSocket::new("pxtg1b");
        let handle = serve_once(
            &sock_strict,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"work","running":true,"fail_closed":true,"routing_mode":"proxy","listen_addr":"127.0.0.1:49103"},"error":null}"#,
        );
        let res_strict = toggle_enclave_proxy_with_client(
            &sock_strict.client(),
            "work".to_owned(),
            true,
            Some("http://127.0.0.1:8889".to_owned()),
            Some(true),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/enclaves/work/proxy/start HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "routing_mode": "proxy",
                "upstream_endpoint": "http://127.0.0.1:8889",
                "strict_isolation": true,
            })
        );
        assert!(res_strict.daemon_connected);
        assert!(res_strict.ok);

        // Start with default fail_closed (None -> strict_isolation: true) and blank upstream_url -> direct mode
        let sock2 = TestSocket::new("pxtg2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"work","running":true,"fail_closed":true},"error":null}"#,
        );
        let res2 = toggle_enclave_proxy_with_client(
            &sock2.client(),
            "work".to_owned(),
            true,
            Some("   ".to_owned()),
            None,
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/enclaves/work/proxy/start HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "routing_mode": "direct",
                "strict_isolation": true,
            })
        );
        assert!(res2.daemon_connected);
        assert!(res2.ok);

        // Stop ignores upstream_url / fail_closed and sends {}
        let sock3 = TestSocket::new("pxtg3");
        let handle = serve_once(
            &sock3,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"work","running":false},"error":null}"#,
        );
        let res3 = toggle_enclave_proxy_with_client(
            &sock3.client(),
            "work".to_owned(),
            false,
            Some("http://ignored".to_owned()),
            Some(false),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/enclaves/work/proxy/stop HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), json!({}));
        assert!(res3.daemon_connected);
        assert!(res3.ok);
        assert_eq!(res3.data.unwrap()["running"], false);

        // Offline fallback
        let offline = toggle_enclave_proxy_with_client(
            &missing.client(),
            "work".to_owned(),
            true,
            None,
            Some(true),
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());
    }

    #[test]
    fn send_hand_input_validates_forwards_and_handles_offline() {
        let missing = TestSocket::new("inpbad");
        for bad in INVALID_PATH_SEGMENTS
            .into_iter()
            .chain(["h1 h2", "h1\nh2", "h1\th2"])
        {
            assert!(
                send_hand_input_with_client(
                    &missing.client(),
                    bad.to_owned(),
                    json!({ "kind": "click", "x": 120, "y": 240 })
                )
                .is_err(),
                "expected hand_id `{bad}` to be rejected"
            );
        }

        for bad_payload in [
            json!([]),
            json!("click"),
            json!(42),
            json!(true),
            Value::Null,
        ] {
            let err = send_hand_input_with_client(&missing.client(), "h7".to_owned(), bad_payload)
                .unwrap_err();
            assert_eq!(err, "hand input payload must be a JSON object");
        }

        // Online forwarding: canonical pointer input payload
        let sock = TestSocket::new("inp1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","accepted":true,"kind":"pointer","rtt_ms":4},"error":null}"#,
        );
        let pointer_payload = json!({
            "kind": "pointer",
            "event": "down",
            "x": 120.5,
            "y": 240.0,
            "button": "left",
            "click_count": 1,
        });
        let res =
            send_hand_input_with_client(&sock.client(), "h7".to_owned(), pointer_payload.clone())
                .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h7/input HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            pointer_payload
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["hand_id"], "h7");
        assert_eq!(data["accepted"], true);
        assert_eq!(data["kind"], "pointer");
        assert_eq!(data["rtt_ms"], 4);

        // Online forwarding: canonical keyboard input payload
        let sock2 = TestSocket::new("inp2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","accepted":true,"kind":"key","rtt_ms":3},"error":null}"#,
        );
        let key_payload = json!({
            "kind": "key",
            "event": "down",
            "key": "Enter",
            "code": "Enter",
            "text": "\r",
            "modifiers": 0,
        });
        let res2 =
            send_hand_input_with_client(&sock2.client(), "h7".to_owned(), key_payload.clone())
                .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h7/input HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            key_payload
        );
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert!(res2.error_message.is_none());
        assert_eq!(res2.data.unwrap()["kind"], "key");

        // Offline fallback
        let offline = send_hand_input_with_client(
            &missing.client(),
            "h7".to_owned(),
            json!({ "kind": "pointer", "event": "move", "x": 10.0, "y": 20.0, "button": "none" }),
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock409 = TestSocket::new("inp409");
        let handle = serve_once(
            &sock409,
            "409 Conflict",
            r#"{"ok":false,"data":null,"error":{"code":"TAKEOVER_REQUIRED","message":"hand is not in takeover mode","retryable":false}}"#,
        );
        let err409 = send_hand_input_with_client(
            &sock409.client(),
            "h7".to_owned(),
            json!({ "kind": "pointer", "event": "down", "x": 1.0, "y": 2.0 }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err409.contains("hand is not in takeover mode"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("inp500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"CDP_DISPATCH_FAILED","message":"cdp target disconnected","retryable":true}}"#,
        );
        let err500 = send_hand_input_with_client(
            &sock500.client(),
            "h7".to_owned(),
            json!({ "kind": "key", "event": "down", "key": "Enter" }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("cdp target disconnected"));
    }

    #[test]
    fn governor_status_forwards_handles_404_offline_and_errors() {
        // Online 200 OK (canonical v0.2.0-mvp RamGovernorStatus)
        let sock = TestSocket::new("govst1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"watermark":"critical","used_mb":1820,"limit_mb":2048,"utilization_pct":88,"overshoot_pct":13.9,"active_hands":5,"hibernated_hands":1,"recommended_evictions":["h2","h5"]},"error":null}"#,
        );
        let res = governor_status_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/governor/status HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["used_mb"], 1820);
        assert_eq!(data["limit_mb"], 2048);
        assert_eq!(data["watermark"], "critical");
        assert_eq!(data["utilization_pct"], 88);
        assert_eq!(data["recommended_evictions"], json!(["h2", "h5"]));

        // Online 404 Not Found -> default normal governor status DTO
        let sock404 = TestSocket::new("govst404");
        let handle = serve_once(
            &sock404,
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"governor route unavailable","retryable":false}}"#,
        );
        let res404 = governor_status_with_client(&sock404.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/governor/status HTTP/1.1");
        assert!(res404.daemon_connected);
        assert!(res404.ok);
        assert!(res404.error_message.is_none());
        assert_eq!(
            res404.data.unwrap(),
            json!({
                "watermark": "normal",
                "used_mb": 0,
                "limit_mb": DEFAULT_RAM_LIMIT_MB,
                "utilization_pct": 0,
                "overshoot_pct": 0.0,
                "active_hands": 0,
                "hibernated_hands": 0,
                "recommended_evictions": [],
            })
        );

        // Offline fallback
        let missing = TestSocket::new("govstoff");
        let offline = governor_status_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-404 HTTP 4xx error propagation
        let sock403 = TestSocket::new("govst403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"FORBIDDEN","message":"governor telemetry disabled","retryable":false}}"#,
        );
        let err403 = governor_status_with_client(&sock403.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("governor telemetry disabled"));

        // Non-404 HTTP 5xx error propagation
        let sock500 = TestSocket::new("govst500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"INTERNAL","message":"ram sample collector failed","retryable":true}}"#,
        );
        let err500 = governor_status_with_client(&sock500.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("ram sample collector failed"));
    }

    #[test]
    fn enforce_ram_governor_forwards_body_handles_offline_and_errors() {
        // Online dry_run=true with explicit force_target_mb (canonical v0.2.0-mvp RamGovernorEnforceResponse)
        let sock1 = TestSocket::new("govenf1");
        let handle = serve_once(
            &sock1,
            "200 OK",
            r#"{"ok":true,"data":{"watermark_before":"critical","watermark_after":"normal","used_mb_before":1820,"used_mb_after":1480,"limit_mb":2048,"overshoot_pct":0.0,"evicted_hands":["h2"],"enforcement_ms":9,"dry_run":true},"error":null}"#,
        );
        let res1 =
            enforce_ram_governor_with_client(&sock1.client(), Some(true), Some(1536)).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/governor/enforce HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "dry_run": true,
                "force_target_mb": 1536,
            })
        );
        assert!(res1.daemon_connected);
        assert!(res1.ok);
        assert!(res1.error_message.is_none());
        let data1 = res1.data.unwrap();
        assert_eq!(data1["dry_run"], true);
        assert_eq!(data1["evicted_hands"], json!(["h2"]));
        assert_eq!(data1["enforcement_ms"], 9);

        // Online default args (None, None) -> dry_run=false and force_target_mb omitted
        let sock2 = TestSocket::new("govenf2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"watermark_before":"warn","watermark_after":"normal","used_mb_before":1610,"used_mb_after":1400,"limit_mb":2048,"overshoot_pct":0.0,"evicted_hands":["h4"],"enforcement_ms":12,"dry_run":false},"error":null}"#,
        );
        let res2 = enforce_ram_governor_with_client(&sock2.client(), None, None).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/governor/enforce HTTP/1.1");
        let parsed2: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(parsed2, json!({ "dry_run": false }));
        assert!(parsed2.get("force_target_mb").is_none());
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert!(res2.error_message.is_none());
        assert_eq!(res2.data.unwrap()["evicted_hands"], json!(["h4"]));

        // Online explicit dry_run=false with force_target_mb
        let sock3 = TestSocket::new("govenf3");
        let handle = serve_once(
            &sock3,
            "200 OK",
            r#"{"ok":true,"data":{"watermark_before":"critical","watermark_after":"normal","used_mb_before":1900,"used_mb_after":900,"limit_mb":2048,"overshoot_pct":0.0,"evicted_hands":["h2","h3"],"enforcement_ms":14,"dry_run":false},"error":null}"#,
        );
        let res3 =
            enforce_ram_governor_with_client(&sock3.client(), Some(false), Some(1024)).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/governor/enforce HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "dry_run": false,
                "force_target_mb": 1024,
            })
        );
        assert!(res3.daemon_connected);
        assert!(res3.ok);
        assert_eq!(res3.data.unwrap()["used_mb_after"], 900);

        // Offline fallback
        let missing = TestSocket::new("govenfoff");
        let offline =
            enforce_ram_governor_with_client(&missing.client(), Some(true), None).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock422 = TestSocket::new("govenf422");
        let handle = serve_once(
            &sock422,
            "422 Unprocessable Entity",
            r#"{"ok":false,"data":null,"error":{"code":"INVALID_TARGET","message":"force_target_mb exceeds ram limit","retryable":false}}"#,
        );
        let err422 =
            enforce_ram_governor_with_client(&sock422.client(), Some(false), Some(999_999))
                .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err422.contains("force_target_mb exceeds ram limit"));

        // Non-offline HTTP 5xx error propagation
        let sock503 = TestSocket::new("govenf503");
        let handle = serve_once(
            &sock503,
            "503 Service Unavailable",
            r#"{"ok":false,"data":null,"error":{"code":"GOVERNOR_BUSY","message":"eviction sweep already in progress","retryable":true}}"#,
        );
        let err503 =
            enforce_ram_governor_with_client(&sock503.client(), Some(false), None).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err503.contains("eviction sweep already in progress"));
    }

    #[test]
    fn resume_dag_run_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("dagresbad");
        for bad in INVALID_PATH_SEGMENTS
            .into_iter()
            .chain(["dag 1", "dag\n1", "dag\t1"])
        {
            assert!(
                resume_dag_run_with_client(&missing.client(), bad.to_owned(), None).is_err(),
                "expected run_id `{bad}` to be rejected"
            );
        }

        let zero_err = resume_dag_run_with_client(&missing.client(), "dag_42".to_owned(), Some(0))
            .unwrap_err();
        assert_eq!(zero_err, "concurrency must be at least 1");

        // Online forwarding with explicit concurrency
        let sock = TestSocket::new("dagres1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"dag_42","status":"running","resumed_from_checkpoint":true,"concurrency":4},"error":null}"#,
        );
        let res = resume_dag_run_with_client(&sock.client(), "dag_42".to_owned(), Some(4)).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/dags/runs/dag_42/resume HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({ "concurrency": 4 })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["run_id"], "dag_42");
        assert_eq!(data["status"], "running");

        // Online forwarding with default concurrency (None -> {})
        let sock2 = TestSocket::new("dagres2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"dag_42","status":"completed"},"error":null}"#,
        );
        let res2 = resume_dag_run_with_client(&sock2.client(), "dag_42".to_owned(), None).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/dags/runs/dag_42/resume HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), json!({}));
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert_eq!(res2.data.unwrap()["status"], "completed");

        // Offline fallback
        let offline =
            resume_dag_run_with_client(&missing.client(), "dag_42".to_owned(), Some(2)).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock409 = TestSocket::new("dagres409");
        let handle = serve_once(
            &sock409,
            "409 Conflict",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_RESUMABLE","message":"dag run already completed","retryable":false}}"#,
        );
        let err409 =
            resume_dag_run_with_client(&sock409.client(), "dag_42".to_owned(), None).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err409.contains("dag run already completed"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("dagres500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"CHECKPOINT_IO","message":"failed to restore checkpoint","retryable":true}}"#,
        );
        let err500 = resume_dag_run_with_client(&sock500.client(), "dag_42".to_owned(), Some(2))
            .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("failed to restore checkpoint"));
    }

    #[test]
    fn get_engine_matrix_forwards_handles_offline_and_errors() {
        let sock = TestSocket::new("eng1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"host_os":"macos","host_arch":"aarch64","default_full_engine":"chromium","default_eco_engine":"native_http_eco","entries":[{"engine_id":"native_http_eco","engine":null,"engine_mode":"eco","available":true,"built_in":true,"byob_agpl_external":false},{"engine_id":"lightpanda","engine":"lightpanda","engine_mode":"eco","available":false,"built_in":false,"byob_agpl_external":true}]},"error":null}"#,
        );
        let res = get_engine_matrix_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/engines HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["default_full_engine"], "chromium");
        assert_eq!(data["entries"][1]["byob_agpl_external"], true);

        // Offline fallback
        let missing = TestSocket::new("engoff");
        let offline = get_engine_matrix_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock403 = TestSocket::new("eng403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"FORBIDDEN","message":"engine probe denied","retryable":false}}"#,
        );
        let err403 = get_engine_matrix_with_client(&sock403.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("engine probe denied"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("eng500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"PROBE_FAILED","message":"engine matrix discovery crashed","retryable":true}}"#,
        );
        let err500 = get_engine_matrix_with_client(&sock500.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("engine matrix discovery crashed"));
    }

    #[test]
    fn get_enclave_isolation_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("isobad");
        for bad in INVALID_PATH_SEGMENTS
            .into_iter()
            .chain(["enc 1", "enc\n1", "enc\t1"])
        {
            assert!(
                get_enclave_isolation_with_client(&missing.client(), bad.to_owned()).is_err(),
                "expected enclave `{bad}` to be rejected"
            );
        }

        // Online 200 OK
        let sock = TestSocket::new("iso1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"enclave":"research","os":"macos","arch":"aarch64","isolation_level":"l2","routing_mode":"proxy","strict_isolation":true,"preflight_passed":true},"error":null}"#,
        );
        let res = get_enclave_isolation_with_client(&sock.client(), "research".to_owned()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/enclaves/research/isolation HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["enclave"], "research");
        assert_eq!(data["isolation_level"], "l2");
        assert_eq!(data["preflight_passed"], true);

        // Offline fallback
        let offline =
            get_enclave_isolation_with_client(&missing.client(), "research".to_owned()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock404 = TestSocket::new("iso404");
        let handle = serve_once(
            &sock404,
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"enclave not configured","retryable":false}}"#,
        );
        let err404 =
            get_enclave_isolation_with_client(&sock404.client(), "ghost".to_owned()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err404.contains("enclave not configured"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("iso500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"ISOLATION_PROBE","message":"nftables capability probe failed","retryable":true}}"#,
        );
        let err500 = get_enclave_isolation_with_client(&sock500.client(), "research".to_owned())
            .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("nftables capability probe failed"));
    }

    #[test]
    fn export_audit_chain_validates_normalizes_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("audexpbad");
        for bad_fmt in ["", "   ", "json", "xml", "yaml", "parquet", "jsonl2"] {
            assert!(
                export_audit_chain_with_client(
                    &missing.client(),
                    Some(bad_fmt.to_owned()),
                    None,
                    None
                )
                .is_err(),
                "expected format `{bad_fmt}` to be rejected"
            );
        }

        for bad_enclave in [
            ".",
            "../etc",
            "a..b",
            "enc/extra",
            "enc\\extra",
            "enc?force=1",
            "enc#frag",
            "enc%20x",
            "enc 1",
            "enc\n1",
            "enc&limit=1",
            "enc=1",
        ] {
            assert!(
                export_audit_chain_with_client(
                    &missing.client(),
                    Some("jsonl".to_owned()),
                    Some(bad_enclave.to_owned()),
                    None,
                )
                .is_err(),
                "expected enclave `{bad_enclave}` to be rejected"
            );
        }

        // Online default args: format defaults to jsonl, no enclave/limit query params
        let sock1 = TestSocket::new("audexp1");
        let handle = serve_once(
            &sock1,
            "200 OK",
            r#"{"ok":true,"data":{"format":"jsonl","enclave":null,"entry_count":2,"chain_valid":true,"head_hash":"abcd1234"},"error":null}"#,
        );
        let res1 = export_audit_chain_with_client(&sock1.client(), None, None, None).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/audit/export?format=jsonl HTTP/1.1");
        assert!(res1.daemon_connected);
        assert!(res1.ok);
        assert_eq!(res1.data.unwrap()["chain_valid"], true);

        // Online normalized format + trimmed enclave + limit
        let sock2 = TestSocket::new("audexp2");
        let handle = serve_once(
            &sock2,
            "200 OK",
            r#"{"ok":true,"data":{"format":"csv","enclave":"work","entry_count":10,"chain_valid":true},"error":null}"#,
        );
        let res2 = export_audit_chain_with_client(
            &sock2.client(),
            Some("  CSV  ".to_owned()),
            Some("  work  ".to_owned()),
            Some(50),
        )
        .unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(
            req_line,
            "GET /v1/audit/export?format=csv&enclave=work&limit=50 HTTP/1.1"
        );
        assert!(res2.daemon_connected);
        assert!(res2.ok);
        assert_eq!(res2.data.unwrap()["format"], "csv");

        // Online blank enclave omitted + limit clamped to MAX_AUDIT_LIMIT
        let sock3 = TestSocket::new("audexp3");
        let handle = serve_once(
            &sock3,
            "200 OK",
            r#"{"ok":true,"data":{"format":"jsonl","enclave":null,"entry_count":1000,"chain_valid":true},"error":null}"#,
        );
        let res3 = export_audit_chain_with_client(
            &sock3.client(),
            Some(" JSONL ".to_owned()),
            Some("   ".to_owned()),
            Some(MAX_AUDIT_LIMIT + 500),
        )
        .unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(
            req_line,
            format!("GET /v1/audit/export?format=jsonl&limit={MAX_AUDIT_LIMIT} HTTP/1.1")
        );
        assert!(res3.daemon_connected);
        assert!(res3.ok);

        // Offline fallback
        let offline = export_audit_chain_with_client(
            &missing.client(),
            Some("csv".to_owned()),
            Some("research".to_owned()),
            Some(25),
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock400 = TestSocket::new("audexp400");
        let handle = serve_once(
            &sock400,
            "400 Bad Request",
            r#"{"ok":false,"data":null,"error":{"code":"INVALID_QUERY","message":"unsupported export filter","retryable":false}}"#,
        );
        let err400 =
            export_audit_chain_with_client(&sock400.client(), None, None, None).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err400.contains("unsupported export filter"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("audexp500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"CHAIN_READ","message":"audit sqlite ledger locked","retryable":true}}"#,
        );
        let err500 =
            export_audit_chain_with_client(&sock500.client(), Some("csv".to_owned()), None, None)
                .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("audit sqlite ledger locked"));
    }

    #[test]
    fn invoke_api_hand_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("apibad");
        for bad_payload in [json!([]), json!("GET"), json!(42), json!(true), Value::Null] {
            let err = invoke_api_hand_with_client(&missing.client(), bad_payload).unwrap_err();
            assert_eq!(err, "api hand payload must be a JSON object");
        }

        // Online forwarding
        let sock = TestSocket::new("api1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"api_h1","enclave":"work","method":"POST","url":"https://api.example.com/graphql","status_code":200,"body_json":{"viewer":"ops"},"truncated":false,"latency_ms":18},"error":null}"#,
        );
        let payload = json!({
            "enclave": "work",
            "method": "POST",
            "url": "https://api.example.com/graphql",
            "graphql_query": "{ viewer { login } }",
        });
        let res = invoke_api_hand_with_client(&sock.client(), payload.clone()).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/api/invoke HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["hand_id"], "api_h1");
        assert_eq!(data["status_code"], 200);

        // Offline fallback
        let offline = invoke_api_hand_with_client(&missing.client(), payload).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock403 = TestSocket::new("api403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"POLICY_DENIED","message":"destination host blocked by enclave egress policy","retryable":false}}"#,
        );
        let err403 = invoke_api_hand_with_client(
            &sock403.client(),
            json!({ "enclave": "work", "method": "GET", "url": "https://blocked.invalid" }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("destination host blocked by enclave egress policy"));

        // Non-offline HTTP 5xx error propagation
        let sock502 = TestSocket::new("api502");
        let handle = serve_once(
            &sock502,
            "502 Bad Gateway",
            r#"{"ok":false,"data":null,"error":{"code":"UPSTREAM_ERROR","message":"upstream TLS handshake failed","retryable":true}}"#,
        );
        let err502 = invoke_api_hand_with_client(
            &sock502.client(),
            json!({ "enclave": "work", "method": "GET", "url": "https://api.example.com/health" }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err502.contains("upstream TLS handshake failed"));
    }

    #[test]
    fn invoke_desktop_action_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("deskbad");
        for bad_payload in [
            json!([]),
            json!("list_windows"),
            json!(7),
            json!(false),
            Value::Null,
        ] {
            let err =
                invoke_desktop_action_with_client(&missing.client(), bad_payload).unwrap_err();
            assert_eq!(err, "desktop action payload must be a JSON object");
        }

        // Online forwarding
        let sock = TestSocket::new("desk1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"desk_h1","action_kind":"list_windows","ok":true,"summary":"enumerated 1 window","windows":[{"window_id":"w1","app_name":"Terminal","title":"zsh","bounds":{"x":0,"y":0,"width":1200,"height":800},"focused":true}],"latency_ms":6},"error":null}"#,
        );
        let payload = json!({
            "enclave": "work",
            "action": { "kind": "list_windows" },
            "approved": false,
        });
        let res = invoke_desktop_action_with_client(&sock.client(), payload.clone()).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/desktop/action HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["action_kind"], "list_windows");
        assert_eq!(data["windows"][0]["app_name"], "Terminal");

        // Offline fallback
        let offline = invoke_desktop_action_with_client(&missing.client(), payload).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock403 = TestSocket::new("desk403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"SUPERVISION_REQUIRED","message":"desktop mutation requires operator approval","retryable":false}}"#,
        );
        let err403 = invoke_desktop_action_with_client(
            &sock403.client(),
            json!({ "enclave": "work", "action": { "kind": "click", "x": 10, "y": 20, "button": "left" }, "approved": false }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("desktop mutation requires operator approval"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("desk500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"AX_UNAVAILABLE","message":"accessibility bridge disconnected","retryable":true}}"#,
        );
        let err500 = invoke_desktop_action_with_client(
            &sock500.client(),
            json!({ "enclave": "work", "action": { "kind": "list_windows" } }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("accessibility bridge disconnected"));
    }

    #[test]
    fn verify_license_key_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("licvbad");
        for bad_key in ["", "   ", "\t\n\r"] {
            let err =
                verify_license_key_with_client(&missing.client(), bad_key.to_owned()).unwrap_err();
            assert_eq!(err, "license_key must not be empty");
        }

        // Online forwarding trims key
        let sock = TestSocket::new("licv1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"valid":true,"activated":false,"edition":"pro","license_id":"lic_pro_01","seats":1,"offline_verified":true},"error":null}"#,
        );
        let res =
            verify_license_key_with_client(&sock.client(), "  SHSR-PRO-2026-VALID  \n".to_owned())
                .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/license/verify HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({ "license_key": "SHSR-PRO-2026-VALID" })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["valid"], true);
        assert_eq!(data["edition"], "pro");

        // Offline fallback
        let offline =
            verify_license_key_with_client(&missing.client(), "SHSR-PRO-2026-VALID".to_owned())
                .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock400 = TestSocket::new("licv400");
        let handle = serve_once(
            &sock400,
            "400 Bad Request",
            r#"{"ok":false,"data":null,"error":{"code":"INVALID_SIGNATURE","message":"ed25519 license signature mismatch","retryable":false}}"#,
        );
        let err400 = verify_license_key_with_client(&sock400.client(), "SHSR-BAD-SIG".to_owned())
            .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err400.contains("ed25519 license signature mismatch"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("licv500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"KEYRING_ERROR","message":"verifier public key unavailable","retryable":true}}"#,
        );
        let err500 =
            verify_license_key_with_client(&sock500.client(), "SHSR-PRO-2026-VALID".to_owned())
                .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("verifier public key unavailable"));
    }

    #[test]
    fn activate_license_key_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("licabad");
        for bad_key in ["", "   ", "\n\t"] {
            let err = activate_license_key_with_client(&missing.client(), bad_key.to_owned())
                .unwrap_err();
            assert_eq!(err, "license_key must not be empty");
        }

        // Online forwarding trims key
        let sock = TestSocket::new("lica1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"valid":true,"activated":true,"edition":"team","license_id":"lic_team_07","seats":10,"offline_verified":true},"error":null}"#,
        );
        let res = activate_license_key_with_client(
            &sock.client(),
            "  SAHASRA-LIC-V1.payload.sig  ".to_owned(),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/license/activate HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({ "license_key": "SAHASRA-LIC-V1.payload.sig" })
        );
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["activated"], true);
        assert_eq!(data["edition"], "team");

        // Offline fallback
        let offline = activate_license_key_with_client(
            &missing.client(),
            "SAHASRA-LIC-V1.payload.sig".to_owned(),
        )
        .unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock422 = TestSocket::new("lica422");
        let handle = serve_once(
            &sock422,
            "422 Unprocessable Entity",
            r#"{"ok":false,"data":null,"error":{"code":"LICENSE_EXPIRED","message":"license key expired on 2025-12-31","retryable":false}}"#,
        );
        let err422 = activate_license_key_with_client(&sock422.client(), "SHSR-EXPIRED".to_owned())
            .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err422.contains("license key expired on 2025-12-31"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("lica500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"STORAGE_ERROR","message":"failed to persist license file","retryable":true}}"#,
        );
        let err500 = activate_license_key_with_client(
            &sock500.client(),
            "SAHASRA-LIC-V1.payload.sig".to_owned(),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("failed to persist license file"));
    }

    #[test]
    fn get_rbac_status_forwards_handles_offline_and_errors() {
        let sock = TestSocket::new("rbac1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"enabled":true,"edition":"team","fallback_local_community":false,"active_principal":"ops-lead","active_role":"admin","token_count":3,"active_token_count":2},"error":null}"#,
        );
        let res = get_rbac_status_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/rbac/status HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["enabled"], true);
        assert_eq!(data["active_role"], "admin");

        // Offline fallback
        let missing = TestSocket::new("rbacoff");
        let offline = get_rbac_status_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock401 = TestSocket::new("rbac401");
        let handle = serve_once(
            &sock401,
            "401 Unauthorized",
            r#"{"ok":false,"data":null,"error":{"code":"UNAUTHORIZED","message":"bearer token revoked","retryable":false}}"#,
        );
        let err401 = get_rbac_status_with_client(&sock401.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err401.contains("bearer token revoked"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("rbac500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"RBAC_STORE","message":"token registry corrupted","retryable":true}}"#,
        );
        let err500 = get_rbac_status_with_client(&sock500.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("token registry corrupted"));
    }

    #[test]
    fn get_fleet_snapshot_forwards_handles_offline_and_errors() {
        let sock = TestSocket::new("fleet1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"overflow_mode":"hybrid","total_nodes":2,"healthy_nodes":2,"total_ram_mb":32768,"used_ram_mb":8192,"total_active_hands":14,"nodes":[{"node_id":"us-west-1a","region":"us-west-1"}]},"error":null}"#,
        );
        let res = get_fleet_snapshot_with_client(&sock.client()).unwrap();
        let (req_line, _) = handle.join().unwrap();
        assert_eq!(req_line, "GET /v1/fleet/nodes HTTP/1.1");
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["total_nodes"], 2);
        assert_eq!(data["nodes"][0]["node_id"], "us-west-1a");

        // Offline fallback
        let missing = TestSocket::new("fleetoff");
        let offline = get_fleet_snapshot_with_client(&missing.client()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock403 = TestSocket::new("fleet403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"ENTITLEMENT_REQUIRED","message":"cloud overflow requires Team or Enterprise edition","retryable":false}}"#,
        );
        let err403 = get_fleet_snapshot_with_client(&sock403.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("cloud overflow requires Team or Enterprise edition"));

        // Non-offline HTTP 5xx error propagation
        let sock503 = TestSocket::new("fleet503");
        let handle = serve_once(
            &sock503,
            "503 Service Unavailable",
            r#"{"ok":false,"data":null,"error":{"code":"FLEET_SYNC","message":"control plane heartbeat store unavailable","retryable":true}}"#,
        );
        let err503 = get_fleet_snapshot_with_client(&sock503.client()).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err503.contains("control plane heartbeat store unavailable"));
    }

    #[test]
    fn register_fleet_node_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("fregbad");
        for bad_payload in [
            json!([]),
            json!("node-1"),
            json!(123),
            json!(true),
            Value::Null,
        ] {
            let err = register_fleet_node_with_client(&missing.client(), bad_payload).unwrap_err();
            assert_eq!(err, "fleet node payload must be a JSON object");
        }

        // Online forwarding
        let sock = TestSocket::new("freg1");
        let handle = serve_once(
            &sock,
            "201 Created",
            r#"{"ok":true,"data":{"overflow_mode":"hybrid","total_nodes":3,"healthy_nodes":3,"nodes":[{"node_id":"ap-sg-1","region":"ap-southeast-1"}]},"error":null}"#,
        );
        let payload = json!({
            "node_id": "ap-sg-1",
            "region": "ap-southeast-1",
            "endpoint_url": "https://sg-1.fleet.example.internal",
            "total_ram_mb": 16384,
            "max_hands": 24,
        });
        let res = register_fleet_node_with_client(&sock.client(), payload.clone()).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/fleet/nodes HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert!(res.error_message.is_none());
        let data = res.data.unwrap();
        assert_eq!(data["total_nodes"], 3);
        assert_eq!(data["nodes"][0]["node_id"], "ap-sg-1");

        // Offline fallback
        let offline = register_fleet_node_with_client(&missing.client(), payload).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP 4xx error propagation
        let sock409 = TestSocket::new("freg409");
        let handle = serve_once(
            &sock409,
            "409 Conflict",
            r#"{"ok":false,"data":null,"error":{"code":"INVALID_NODE","message":"endpoint_url must use https scheme","retryable":false}}"#,
        );
        let err409 = register_fleet_node_with_client(
            &sock409.client(),
            json!({ "node_id": "bad-node", "endpoint_url": "http://insecure" }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err409.contains("endpoint_url must use https scheme"));

        // Non-offline HTTP 5xx error propagation
        let sock500 = TestSocket::new("freg500");
        let handle = serve_once(
            &sock500,
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"FLEET_WRITE","message":"failed to persist fleet node registration","retryable":true}}"#,
        );
        let err500 = register_fleet_node_with_client(
            &sock500.client(),
            json!({ "node_id": "ap-sg-1", "region": "ap-southeast-1" }),
        )
        .unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err500.contains("failed to persist fleet node registration"));
    }

    #[test]
    fn invoke_mcp_hand_validates_forwards_handles_offline_and_errors() {
        let missing = TestSocket::new("mcpbad");
        for bad_payload in [
            json!([]),
            json!("call"),
            json!(99),
            json!(false),
            Value::Null,
        ] {
            let err = invoke_mcp_hand_with_client(&missing.client(), bad_payload).unwrap_err();
            assert_eq!(err, "mcp hand payload must be a JSON object");
        }

        // Online forwarding to canonical POST /v1/hands/mcp/call
        let sock = TestSocket::new("mcp1");
        let handle = serve_once(
            &sock,
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"mcp_1","tool_name":"list_directory","is_error":false,"content":[{"type":"text","text":"ok"}],"latency_ms":14},"error":null}"#,
        );
        let payload = json!({
            "enclave": "work",
            "server_command": "npx",
            "server_args": ["-y", "@modelcontextprotocol/server-filesystem"],
            "tool_name": "list_directory",
            "arguments": { "path": "." },
            "allowed_tools": ["list_directory"],
        });
        let res = invoke_mcp_hand_with_client(&sock.client(), payload.clone()).unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/mcp/call HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(res.daemon_connected);
        assert!(res.ok);
        assert_eq!(res.data.unwrap()["hand_id"], "mcp_1");

        // Offline fallback
        let offline = invoke_mcp_hand_with_client(&missing.client(), payload.clone()).unwrap();
        assert!(!offline.daemon_connected);
        assert!(!offline.ok);
        assert!(offline.data.is_none());
        assert!(offline.error_message.is_some());

        // Non-offline HTTP error propagation
        let sock403 = TestSocket::new("mcp403");
        let handle = serve_once(
            &sock403,
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"POLICY_DENIED","message":"tool not in allowlist","retryable":false}}"#,
        );
        let err403 = invoke_mcp_hand_with_client(&sock403.client(), payload).unwrap_err();
        let _ = handle.join().unwrap();
        assert!(err403.contains("tool not in allowlist"));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod wave_e_tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::thread;

    use super::*;

    const BAD_SEGMENTS: [&str; 12] = [
        "",
        "   ",
        " s1",
        "s1 ",
        ".",
        "../etc",
        "a..b",
        "s1/extra",
        "s1\\extra",
        "s1?force=1",
        "s1#frag",
        "s1%20x",
    ];

    fn closed_loopback_client() -> UdsClient {
        let port = {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.local_addr().unwrap().port()
        };
        UdsClient::new(format!("127.0.0.1:{port}"))
    }

    fn serve_tcp_once(
        status: &str,
        body: &str,
    ) -> (UdsClient, thread::JoinHandle<(String, String)>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut req_body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut req_body).unwrap();
            }
            drop(reader);
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            (
                req_line.trim().to_owned(),
                String::from_utf8(req_body).unwrap(),
            )
        });
        (UdsClient::new(format!("http://{addr}")), handle)
    }

    #[test]
    fn list_and_create_schedules_validate_normalize_and_handle_offline() {
        let offline_client = closed_loopback_client();
        for bad in [
            json!([]),
            json!("sched"),
            json!(42),
            json!(true),
            Value::Null,
        ] {
            let err = create_schedule_with_client(&offline_client, bad).unwrap_err();
            assert_eq!(err, "schedule payload must be a JSON object");
        }

        // Bare array from GET /v1/schedules wraps into { "schedules": [...] }
        let (client1, handle1) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":[{"id":"sched_1","name":"Limited Drop","state":"watching","execution_profile":"hybrid_protocol","trigger_dispatch_latency_ms":11}],"error":null}"#,
        );
        let list_res = list_schedules_with_client(&client1).unwrap();
        let (req_line, _) = handle1.join().unwrap();
        assert_eq!(req_line, "GET /v1/schedules HTTP/1.1");
        assert!(list_res.daemon_connected);
        assert!(list_res.ok);
        let schedules = list_res.data.unwrap()["schedules"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0]["id"], "sched_1");
        assert_eq!(schedules[0]["trigger_dispatch_latency_ms"], 11);

        // HTTP 404 fallback returns empty schedules array
        let (client404, handle404) = serve_tcp_once(
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"schedules disabled","retryable":false}}"#,
        );
        let res404 = list_schedules_with_client(&client404).unwrap();
        let _ = handle404.join().unwrap();
        assert!(res404.daemon_connected);
        assert!(res404.ok);
        assert_eq!(res404.data.unwrap(), json!({ "schedules": [] }));

        // Offline list fallback
        let list_off = list_schedules_with_client(&offline_client).unwrap();
        assert!(!list_off.daemon_connected);
        assert!(!list_off.ok);
        assert!(list_off.error_message.is_some());

        // POST /v1/schedules forwards hybrid_protocol payload verbatim
        let payload = json!({
            "name": "Limited Drop",
            "enclave": "shop",
            "url": "https://example.com/item",
            "execution_profile": "hybrid_protocol",
            "calibrate_server_clock": true,
            "trigger": {
                "kind": "at",
                "run_at": "2026-12-03T12:00:00Z",
                "prewarm_secs": 15,
            },
            "protocol_probe": {
                "url": "https://example.com/api/stock",
                "method": "GET",
                "match_json_path": "in_stock",
                "match_contains": "true",
                "respect_etag": true,
            },
            "protocol_action": {
                "url": "https://example.com/api/order",
                "method": "POST",
                "body": "{\"sku\":\"A1\"}",
                "extract_checkout_url_json_path": "data.checkout_url",
                "extract_order_id_json_path": "data.order_id",
            },
            "pre_payment_actions": [{ "kind": "click_text", "name_contains": "立即购买" }],
            "handoff_mode": "wait_for_human_payment",
            "notify_desktop": true,
        });
        let (client2, handle2) = serve_tcp_once(
            "201 Created",
            r#"{"ok":true,"data":{"id":"sched_2","name":"Limited Drop","state":"scheduled","execution_profile":"hybrid_protocol","persisted":true},"error":null}"#,
        );
        let created = create_schedule_with_client(&client2, payload.clone()).unwrap();
        let (req_line, req_body) = handle2.join().unwrap();
        assert_eq!(req_line, "POST /v1/schedules HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(created.daemon_connected);
        assert!(created.ok);
        assert_eq!(created.data.unwrap()["id"], "sched_2");

        // Offline create fallback
        let create_off = create_schedule_with_client(&offline_client, payload).unwrap();
        assert!(!create_off.daemon_connected);
        assert!(!create_off.ok);
    }

    #[test]
    fn get_trigger_complete_and_cancel_schedule_validate_path_and_forward() {
        let offline_client = closed_loopback_client();
        for bad in BAD_SEGMENTS.into_iter().chain(["s1 s2", "s1\ns2"]) {
            assert!(
                get_schedule_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected get_schedule to reject `{bad}`"
            );
            assert!(
                trigger_schedule_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected trigger_schedule to reject `{bad}`"
            );
            assert!(
                complete_schedule_with_client(&offline_client, bad.to_owned(), None, None).is_err(),
                "expected complete_schedule to reject `{bad}`"
            );
            assert!(
                cancel_schedule_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected cancel_schedule to reject `{bad}`"
            );
        }

        // GET /v1/schedules/{id}
        let (client_get, h_get) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"id":"sched_7","state":"waiting_human_payment","hand_id":"h3","order_id":"ORD-8821","checkout_url":"https://shop.example/pay/8821"},"error":null}"#,
        );
        let got = get_schedule_with_client(&client_get, "sched_7".to_owned()).unwrap();
        let (req_line, _) = h_get.join().unwrap();
        assert_eq!(req_line, "GET /v1/schedules/sched_7 HTTP/1.1");
        assert!(got.daemon_connected);
        assert!(got.ok);
        assert_eq!(got.data.unwrap()["order_id"], "ORD-8821");

        // POST /v1/schedules/{id}/trigger
        let (client_trig, h_trig) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"id":"sched_7","state":"executing","trigger_dispatch_latency_ms":9},"error":null}"#,
        );
        let trig = trigger_schedule_with_client(&client_trig, "sched_7".to_owned()).unwrap();
        let (req_line, req_body) = h_trig.join().unwrap();
        assert_eq!(req_line, "POST /v1/schedules/sched_7/trigger HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), json!({}));
        assert!(trig.ok);
        assert_eq!(trig.data.unwrap()["trigger_dispatch_latency_ms"], 9);

        // POST /v1/schedules/{id}/complete with trimmed note and optional resume flag
        let (client_comp, h_comp) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"id":"sched_7","state":"completed","last_note":"Paid via Apple Pay"},"error":null}"#,
        );
        let comp = complete_schedule_with_client(
            &client_comp,
            "sched_7".to_owned(),
            Some("  Paid via Apple Pay  ".to_owned()),
            Some(false),
        )
        .unwrap();
        let (req_line, req_body) = h_comp.join().unwrap();
        assert_eq!(req_line, "POST /v1/schedules/sched_7/complete HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({ "note": "Paid via Apple Pay", "resume_after_verification": false })
        );
        assert!(comp.ok);
        assert_eq!(comp.data.unwrap()["state"], "completed");

        // DELETE /v1/schedules/{id}
        let (client_del, h_del) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"id":"sched_7","state":"cancelled","cancelled":true},"error":null}"#,
        );
        let del = cancel_schedule_with_client(&client_del, "sched_7".to_owned()).unwrap();
        let (req_line, _) = h_del.join().unwrap();
        assert_eq!(req_line, "DELETE /v1/schedules/sched_7 HTTP/1.1");
        assert!(del.ok);
        assert_eq!(del.data.unwrap()["cancelled"], true);

        // Offline fallback for cancel
        let cancel_off =
            cancel_schedule_with_client(&offline_client, "sched_7".to_owned()).unwrap();
        assert!(!cancel_off.daemon_connected);
        assert!(!cancel_off.ok);
    }

    #[test]
    fn ota_and_hot_reload_commands_validate_serialize_and_handle_offline() {
        let offline_client = closed_loopback_client();

        // Channel validation on ota_update_check
        for bad_channel in ["canary", "dev", "stable2", "prod"] {
            assert!(
                ota_update_check_with_client(&offline_client, Some(bad_channel.to_owned()), None)
                    .is_err(),
                "expected invalid channel `{bad_channel}` to be rejected"
            );
        }

        // Payload validation on ota_update_stage
        for bad_stage in [json!([]), json!("1.1.0"), json!(7), json!(true)] {
            let err = ota_update_stage_with_client(&offline_client, Some(bad_stage)).unwrap_err();
            assert_eq!(err, "ota stage payload must be a JSON object");
        }

        // GET /v1/system/update/status
        let (c_status, h_status) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"current_version":"1.0.1","channel":"stable","state":"staged","available_version":"1.1.0","staged_version":"1.1.0","staged_sha256":"abc123","signature_verified":true,"busy_sessions":2,"busy_reason":"2 active hands","deferred_apply":true,"rollback_available":true,"hot_reloads_count":3},"error":null}"#,
        );
        let status = ota_update_status_with_client(&c_status).unwrap();
        let (req_line, _) = h_status.join().unwrap();
        assert_eq!(req_line, "GET /v1/system/update/status HTTP/1.1");
        assert!(status.daemon_connected);
        assert!(status.ok);
        let status_data = status.data.unwrap();
        assert_eq!(status_data["signature_verified"], true);
        assert_eq!(status_data["hot_reloads_count"], 3);

        // POST /v1/system/update/check
        let (c_check, h_check) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"current_version":"1.0.1","channel":"beta","update_available":true,"available_version":"1.1.0-beta.1"},"error":null}"#,
        );
        let checked = ota_update_check_with_client(
            &c_check,
            Some("  BETA ".to_owned()),
            Some("  https://releases.sahasra.dev/manifest.json  ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = h_check.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/update/check HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "channel": "beta",
                "manifest_url": "https://releases.sahasra.dev/manifest.json",
            })
        );
        assert!(checked.ok);
        assert_eq!(checked.data.unwrap()["available_version"], "1.1.0-beta.1");

        // POST /v1/system/update/stage
        let stage_payload = json!({
            "version": "1.1.0",
            "artifact_url": "https://releases.sahasra.dev/sahasrad-1.1.0",
            "sha256": "deadbeef",
            "signature_b64": "c2lnbmF0dXJl",
        });
        let (c_stage, h_stage) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"staged":true,"staged_version":"1.1.0","signature_verified":true},"error":null}"#,
        );
        let staged = ota_update_stage_with_client(&c_stage, Some(stage_payload.clone())).unwrap();
        let (req_line, req_body) = h_stage.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/update/stage HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            stage_payload
        );
        assert!(staged.ok);
        assert_eq!(staged.data.unwrap()["signature_verified"], true);

        // POST /v1/system/update/apply defaults (defer_while_busy: true, force: false, dry_run: false)
        let (c_apply, h_apply) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"applied":false,"deferred":true,"busy_sessions":1,"restarting":false},"error":null}"#,
        );
        let applied = ota_update_apply_with_client(&c_apply, None, None, None).unwrap();
        let (req_line, req_body) = h_apply.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/update/apply HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "defer_while_busy": true,
                "force": false,
                "dry_run": false,
            })
        );
        assert!(applied.ok);
        assert_eq!(applied.data.unwrap()["deferred"], true);

        // POST /v1/system/update/rollback
        let (c_rb, h_rb) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"rolled_back":true,"restored_version":"1.0.1","restarting":true},"error":null}"#,
        );
        let rolled = ota_update_rollback_with_client(&c_rb).unwrap();
        let (req_line, req_body) = h_rb.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/update/rollback HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), json!({}));
        assert!(rolled.ok);
        assert_eq!(rolled.data.unwrap()["rolled_back"], true);

        // POST /v1/system/reload
        let (c_rel, h_rel) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"reloaded":true,"zero_downtime":true,"hot_reloads_count":4,"preserved_hands":6},"error":null}"#,
        );
        let reloaded = system_reload_config_with_client(
            &c_rel,
            Some("  ~/.sahasra/config.toml  ".to_owned()),
            Some("  ~/.sahasra/enclaves  ".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = h_rel.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/reload HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            json!({
                "config_path": "~/.sahasra/config.toml",
                "enclaves_dir": "~/.sahasra/enclaves",
            })
        );
        assert!(reloaded.ok);
        assert_eq!(reloaded.data.unwrap()["preserved_hands"], 6);

        // Offline fallback check
        let status_off = ota_update_status_with_client(&offline_client).unwrap();
        assert!(!status_off.daemon_connected);
        assert!(!status_off.ok);
        let reload_off = system_reload_config_with_client(&offline_client, None, None).unwrap();
        assert!(!reload_off.daemon_connected);
        assert!(!reload_off.ok);
    }

    #[test]
    fn list_get_save_and_delete_scripts_validate_path_and_handle_offline() {
        let offline_client = closed_loopback_client();

        // Path validation on get_script, delete_script, and save_script
        for bad in BAD_SEGMENTS.into_iter().chain(["s1 s2", "s1\ns2"]) {
            assert!(
                get_script_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected get_script to reject `{bad}`"
            );
            assert!(
                delete_script_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected delete_script to reject `{bad}`"
            );
            assert!(
                save_script_with_client(
                    &offline_client,
                    json!({ "name": bad, "kind": "python", "content": "print(1)" })
                )
                .is_err(),
                "expected save_script to reject `{bad}`"
            );
        }

        for bad_payload in [
            json!([]),
            json!("script"),
            json!(42),
            json!(true),
            Value::Null,
            json!({ "kind": "python" }),
        ] {
            assert!(
                save_script_with_client(&offline_client, bad_payload).is_err(),
                "expected save_script to reject malformed payload"
            );
        }

        // GET /v1/scripts bare array wraps into { "scripts": [...] }
        let (c_list1, h_list1) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":[{"name":"builtin-order-pipeline","kind":"protocol_pipeline","source":"builtin","hot_reloaded":false,"tags":["zero-browser","commerce"]}],"error":null}"#,
        );
        let list_res = list_scripts_with_client(&c_list1).unwrap();
        let (req_line, _) = h_list1.join().unwrap();
        assert_eq!(req_line, "GET /v1/scripts HTTP/1.1");
        assert!(list_res.daemon_connected);
        assert!(list_res.ok);
        let scripts = list_res.data.unwrap()["scripts"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0]["name"], "builtin-order-pipeline");

        // GET /v1/scripts 404 fallback returns online empty scripts list
        let (c_list404, h_list404) = serve_tcp_once(
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_FOUND","message":"scripts disabled","retryable":false}}"#,
        );
        let list404 = list_scripts_with_client(&c_list404).unwrap();
        let _ = h_list404.join().unwrap();
        assert!(list404.daemon_connected);
        assert!(list404.ok);
        assert_eq!(list404.data.unwrap(), json!({ "scripts": [] }));

        // GET /v1/scripts/{name}
        let (c_get, h_get) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"name":"builtin-order-pipeline","kind":"protocol_pipeline","source":"builtin","pipeline":{"steps":[{"name":"probe","method":"GET","url":"https://shop.example/api/stock"}]}},"error":null}"#,
        );
        let got = get_script_with_client(&c_get, "builtin-order-pipeline".to_owned()).unwrap();
        let (req_line, _) = h_get.join().unwrap();
        assert_eq!(req_line, "GET /v1/scripts/builtin-order-pipeline HTTP/1.1");
        assert!(got.ok);
        assert_eq!(got.data.unwrap()["kind"], "protocol_pipeline");

        // POST /v1/scripts
        let save_payload = json!({
            "name": "my-restock-probe",
            "kind": "protocol_pipeline",
            "description": "Zero-browser stock probe",
            "pipeline": { "steps": [{ "name": "check", "method": "GET", "url": "https://api.example.com/stock" }] },
            "tags": ["zero-browser", "custom"],
        });
        let (c_save, h_save) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"name":"my-restock-probe","kind":"protocol_pipeline","source":"user","path":"~/.sahasra/scripts/my-restock-probe.json","tags":["zero-browser","custom"]},"error":null}"#,
        );
        let saved = save_script_with_client(&c_save, save_payload.clone()).unwrap();
        let (req_line, req_body) = h_save.join().unwrap();
        assert_eq!(req_line, "POST /v1/scripts HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            save_payload
        );
        assert!(saved.ok);
        assert_eq!(saved.data.unwrap()["source"], "user");

        // DELETE /v1/scripts/{name}
        let (c_del, h_del) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"name":"my-restock-probe","deleted":true},"error":null}"#,
        );
        let deleted = delete_script_with_client(&c_del, "my-restock-probe".to_owned()).unwrap();
        let (req_line, _) = h_del.join().unwrap();
        assert_eq!(req_line, "DELETE /v1/scripts/my-restock-probe HTTP/1.1");
        assert!(deleted.ok);
        assert_eq!(deleted.data.unwrap()["deleted"], true);

        // Offline fallbacks
        let list_off = list_scripts_with_client(&offline_client).unwrap();
        assert!(!list_off.daemon_connected);
        assert!(!list_off.ok);
        let get_off =
            get_script_with_client(&offline_client, "builtin-order-pipeline".to_owned()).unwrap();
        assert!(!get_off.daemon_connected);
        let del_off =
            delete_script_with_client(&offline_client, "my-restock-probe".to_owned()).unwrap();
        assert!(!del_off.daemon_connected);
    }

    #[test]
    fn run_script_hand_validates_forwards_and_handles_offline_and_errors() {
        let offline_client = closed_loopback_client();
        for bad in [
            json!([]),
            json!("run"),
            json!(12),
            json!(false),
            Value::Null,
            json!({ "script_name": "../etc/passwd" }),
            json!({ "script_name": "a/b" }),
            json!({ "script_name": 123 }),
        ] {
            assert!(
                run_script_hand_with_client(&offline_client, bad).is_err(),
                "expected run_script_hand to reject invalid payload"
            );
        }

        // Named script run with Vault cookie bridge & handoff toggle
        let payload = json!({
            "script_name": "builtin-order-pipeline",
            "enclave": "shop",
            "source_hand_id": "h3",
            "vars": { "sku": "KEYCAP-99" },
            "materialize_browser_on_handoff": true,
            "notify_desktop": true,
        });
        let (c_run, h_run) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"srun_1","script_name":"builtin-order-pipeline","kind":"protocol_pipeline","enclave":"shop","ok":true,"browser_launched":true,"hand_id":"h3","takeover_token":"tk_pay_1","handoff_action":"handoff_payment","checkout_url":"https://shop.example/pay/1","order_id":"ORD-1","extracted_vars":{"order_id":"ORD-1"},"steps":[{"name":"reserve","method":"POST","url":"https://shop.example/api/order","status_code":200,"latency_ms":9,"extracted_keys":["order_id","checkout_url"],"error":null}],"stdout":"","stderr":"","exit_code":0,"total_latency_ms":14,"error":null},"error":null}"#,
        );
        let ran = run_script_hand_with_client(&c_run, payload.clone()).unwrap();
        let (req_line, req_body) = h_run.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/script/run HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), payload);
        assert!(ran.daemon_connected);
        assert!(ran.ok);
        let data = ran.data.unwrap();
        assert_eq!(data["handoff_action"], "handoff_payment");
        assert_eq!(data["total_latency_ms"], 14);

        // Inline run without script_name succeeds
        let inline_payload = json!({
            "kind": "protocol_pipeline",
            "enclave": "research",
            "pipeline": { "steps": [{ "name": "ping", "method": "GET", "url": "https://api.example/ping" }] },
            "materialize_browser_on_handoff": false,
        });
        let (c_inline, h_inline) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"run_id":"srun_2","script_name":null,"kind":"protocol_pipeline","enclave":"research","ok":true,"browser_launched":false,"handoff_action":"done","total_latency_ms":6},"error":null}"#,
        );
        let inline_res = run_script_hand_with_client(&c_inline, inline_payload.clone()).unwrap();
        let (req_line, req_body) = h_inline.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/script/run HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            inline_payload
        );
        assert!(inline_res.ok);
        assert_eq!(inline_res.data.unwrap()["browser_launched"], false);

        // Offline fallback
        let run_off = run_script_hand_with_client(&offline_client, payload).unwrap();
        assert!(!run_off.daemon_connected);
        assert!(!run_off.ok);

        // HTTP 403 error propagation
        let (c_err, h_err) = serve_tcp_once(
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"POLICY_DENIED","message":"host blocked by enclave egress policy","retryable":false}}"#,
        );
        let err =
            run_script_hand_with_client(&c_err, json!({ "script_name": "builtin-order-pipeline" }))
                .unwrap_err();
        let _ = h_err.join().unwrap();
        assert!(err.contains("host blocked by enclave egress policy"));
    }

    #[test]
    fn ota_policy_commands_validate_normalize_and_handle_offline() {
        let offline_client = closed_loopback_client();

        for bad in [
            json!([]),
            json!("policy"),
            json!(99),
            json!(true),
            Value::Null,
            json!({ "channel": "canary" }),
            json!({ "channel": 42 }),
        ] {
            assert!(
                ota_set_policy_with_client(&offline_client, bad).is_err(),
                "expected ota_set_policy to reject invalid payload"
            );
        }

        // GET /v1/system/update/policy
        let (c_get, h_get) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"enabled":true,"check_interval_secs":3600,"auto_stage":true,"auto_apply_when_idle":true,"channel":"stable","manifest_url":null,"require_ed25519_signature":true},"error":null}"#,
        );
        let got = ota_get_policy_with_client(&c_get).unwrap();
        let (req_line, _) = h_get.join().unwrap();
        assert_eq!(req_line, "GET /v1/system/update/policy HTTP/1.1");
        assert!(got.daemon_connected);
        assert!(got.ok);
        assert_eq!(got.data.unwrap()["require_ed25519_signature"], true);

        // POST /v1/system/update/policy normalizes channel casing
        let (c_set, h_set) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"enabled":true,"check_interval_secs":1800,"auto_stage":true,"auto_apply_when_idle":false,"channel":"beta","manifest_url":"https://releases.sahasra.dev/manifest.json","require_ed25519_signature":true},"error":null}"#,
        );
        let set_res = ota_set_policy_with_client(
            &c_set,
            json!({
                "enabled": true,
                "check_interval_secs": 1800,
                "auto_stage": true,
                "auto_apply_when_idle": false,
                "channel": "  BETA ",
                "manifest_url": "https://releases.sahasra.dev/manifest.json",
                "require_ed25519_signature": true,
            }),
        )
        .unwrap();
        let (req_line, req_body) = h_set.join().unwrap();
        assert_eq!(req_line, "POST /v1/system/update/policy HTTP/1.1");
        let sent: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(sent["channel"], "beta");
        assert_eq!(sent["check_interval_secs"], 1800);
        assert!(set_res.ok);
        assert_eq!(set_res.data.unwrap()["auto_apply_when_idle"], false);

        // Offline fallback
        let get_off = ota_get_policy_with_client(&offline_client).unwrap();
        assert!(!get_off.daemon_connected);
        assert!(!get_off.ok);
        let set_off =
            ota_set_policy_with_client(&offline_client, json!({ "enabled": false })).unwrap();
        assert!(!set_off.daemon_connected);
        assert!(!set_off.ok);
    }

    #[test]
    fn script_recording_commands_validate_paths_payloads_and_endpoints() {
        let offline_client = closed_loopback_client();

        // Reject invalid hand_id path segments on all 3 recording commands
        for bad in BAD_SEGMENTS
            .into_iter()
            .chain(["h1 h2", "h1\nh2", "h1\th2"])
        {
            assert!(
                start_script_recording_with_client(&offline_client, bad.to_owned(), None).is_err(),
                "expected start_script_recording to reject `{bad}`"
            );
            assert!(
                get_script_recording_status_with_client(&offline_client, bad.to_owned()).is_err(),
                "expected get_script_recording_status to reject `{bad}`"
            );
            assert!(
                stop_script_recording_with_client(&offline_client, bad.to_owned(), None).is_err(),
                "expected stop_script_recording to reject `{bad}`"
            );
        }

        // Reject malformed non-object payloads
        for bad_payload in [json!([]), json!("start"), json!(123), json!(true)] {
            assert!(
                start_script_recording_with_client(
                    &offline_client,
                    "h1".to_owned(),
                    Some(bad_payload.clone()),
                )
                .is_err(),
                "expected start_script_recording to reject non-object payload"
            );
            assert!(
                stop_script_recording_with_client(
                    &offline_client,
                    "h1".to_owned(),
                    Some(bad_payload),
                )
                .is_err(),
                "expected stop_script_recording to reject non-object payload"
            );
        }

        // Reject dangerous or non-string script_name in stop payload
        for bad_stop in [
            json!({ "script_name": "../escape" }),
            json!({ "script_name": "a/b" }),
            json!({ "script_name": "bad name" }),
            json!({ "script_name": 42 }),
        ] {
            assert!(
                stop_script_recording_with_client(&offline_client, "h1".to_owned(), Some(bad_stop))
                    .is_err(),
                "expected stop_script_recording to reject invalid script_name"
            );
        }

        // Reject non-loopback endpoint fail-closed
        let non_loopback_err = start_script_recording(
            Some("http://example.com:8080".to_owned()),
            "h1".to_owned(),
            None,
        )
        .unwrap_err();
        assert!(
            non_loopback_err.contains("non-loopback") || non_loopback_err.contains("forbidden"),
            "unexpected error: {non_loopback_err}"
        );

        // POST /v1/hands/h3/record/start via explicit loopback endpoint
        let start_payload = json!({
            "include_hosts": ["api.shop.example.com"],
            "ignore_static_assets": true,
            "max_entries": 150,
        });
        let (c_start, h_start) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","recording":true,"started_at":"2026-12-03T11:00:00Z","captured_count":0,"ignored_static_count":0,"include_hosts":["api.shop.example.com"],"ignore_static_assets":true,"max_entries":150,"captured_requests":[]},"error":null}"#,
        );
        let started = start_script_recording(
            Some(c_start.socket_path_display()),
            "h3".to_owned(),
            Some(start_payload.clone()),
        )
        .unwrap();
        let (req_line, req_body) = h_start.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h3/record/start HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            start_payload
        );
        assert!(started.daemon_connected);
        assert!(started.ok);
        assert_eq!(started.data.unwrap()["recording"], true);

        // Null / None payload defaults to {}
        let (c_start_empty, h_start_empty) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","recording":true,"captured_count":0,"ignored_static_count":0,"include_hosts":[],"ignore_static_assets":true,"max_entries":200,"captured_requests":[]},"error":null}"#,
        );
        let started_empty =
            start_script_recording_with_client(&c_start_empty, "h3".to_owned(), None).unwrap();
        let (req_line, req_body) = h_start_empty.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h3/record/start HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&req_body).unwrap(), json!({}));
        assert!(started_empty.ok);

        // GET /v1/hands/h3/record/status
        let (c_status, h_status) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","recording":true,"started_at":"2026-12-03T11:00:00Z","captured_count":2,"ignored_static_count":14,"include_hosts":["api.shop.example.com"],"ignore_static_assets":true,"max_entries":150,"captured_requests":[{"seq":1,"method":"GET","url":"https://api.shop.example.com/v1/session","status":200,"content_type":"application/json","resource_type":"fetch","duration_ms":18,"captured_at":"2026-12-03T11:00:02Z"},{"seq":2,"method":"POST","url":"https://api.shop.example.com/v1/cart","status":201,"content_type":"application/json","resource_type":"xhr","duration_ms":34,"captured_at":"2026-12-03T11:00:05Z"}]},"error":null}"#,
        );
        let status =
            get_script_recording_status(Some(c_status.socket_path_display()), "h3".to_owned())
                .unwrap();
        let (req_line, _) = h_status.join().unwrap();
        assert_eq!(req_line, "GET /v1/hands/h3/record/status HTTP/1.1");
        assert!(status.daemon_connected);
        assert!(status.ok);
        let status_data = status.data.unwrap();
        assert_eq!(status_data["captured_count"], 2);
        assert_eq!(status_data["ignored_static_count"], 14);
        assert_eq!(
            status_data["captured_requests"].as_array().unwrap().len(),
            2
        );

        // POST /v1/hands/h3/record/stop
        let stop_payload = json!({
            "script_name": "recorded-shop-flow",
            "description": "Synthesized from h3",
            "save_script": true,
            "save_cookies_to_vault": true,
            "vault_session_key": "vault://enclaves/shop/sessions/h3",
            "min_status": 200,
            "max_status": 299,
        });
        let (c_stop, h_stop) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h3","enclave":"shop","captured_count":2,"synthesized_steps":2,"extracted_variables":["csrf_token","cart_id"],"cookies_captured":3,"cookies_saved_to_vault":true,"vault_session_key":"vault://enclaves/shop/sessions/h3","saved_script_name":"recorded-shop-flow","pipeline":{"steps":[{"name":"step_1","method":"GET","url":"https://api.shop.example.com/v1/session"}]},"pipeline_toml":"[[steps]]\nname = \"step_1\"\nmethod = \"GET\"\nurl = \"https://api.shop.example.com/v1/session\"\n","warnings":[]},"error":null}"#,
        );
        let stopped = stop_script_recording(
            Some(c_stop.socket_path_display()),
            "h3".to_owned(),
            Some(stop_payload.clone()),
        )
        .unwrap();
        let (req_line, req_body) = h_stop.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands/h3/record/stop HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&req_body).unwrap(),
            stop_payload
        );
        assert!(stopped.daemon_connected);
        assert!(stopped.ok);
        let stop_data = stopped.data.unwrap();
        assert_eq!(stop_data["synthesized_steps"], 2);
        assert_eq!(stop_data["cookies_saved_to_vault"], true);
        assert_eq!(stop_data["saved_script_name"], "recorded-shop-flow");
        assert!(
            stop_data["pipeline_toml"]
                .as_str()
                .unwrap()
                .contains("[[steps]]")
        );

        // Offline fallback on all 3 commands
        let start_off =
            start_script_recording_with_client(&offline_client, "h3".to_owned(), None).unwrap();
        assert!(!start_off.daemon_connected);
        assert!(!start_off.ok);
        let status_off =
            get_script_recording_status_with_client(&offline_client, "h3".to_owned()).unwrap();
        assert!(!status_off.daemon_connected);
        assert!(!status_off.ok);
        let stop_off =
            stop_script_recording_with_client(&offline_client, "h3".to_owned(), None).unwrap();
        assert!(!stop_off.daemon_connected);
        assert!(!stop_off.ok);

        // Non-offline HTTP error propagates as Err
        let (c_err, h_err) = serve_tcp_once(
            "409 Conflict",
            r#"{"ok":false,"data":null,"error":{"code":"NOT_RECORDING","message":"hand h3 is not actively recording","retryable":false}}"#,
        );
        let err = stop_script_recording_with_client(&c_err, "h3".to_owned(), None).unwrap_err();
        let _ = h_err.join().unwrap();
        assert!(err.contains("hand h3 is not actively recording"));
    }

    struct CapturedTcpRequest {
        req_line: String,
        headers: std::collections::BTreeMap<String, String>,
        body: String,
    }

    fn serve_tcp_once_with_headers(
        status: &str,
        body: &str,
    ) -> (UdsClient, thread::JoinHandle<CapturedTcpRequest>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            let mut headers = std::collections::BTreeMap::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_owned();
                    if key == "content-length" {
                        content_len = val.parse().unwrap_or(0);
                    }
                    headers.insert(key, val);
                }
            }
            let mut req_body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut req_body).unwrap();
            }
            drop(reader);
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            CapturedTcpRequest {
                req_line: req_line.trim().to_owned(),
                headers,
                body: String::from_utf8(req_body).unwrap(),
            }
        });
        (UdsClient::new(format!("http://{addr}")), handle)
    }

    #[test]
    fn daemon_health_preserves_driver_and_omits_when_absent() {
        let (client_chromium, handle) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"status":"ok","version":"1.3.4","pid":700,"uptime_secs":12,"edition":"community","active_hands":1,"total_rss_mb":128,"max_ram_mb":4096,"socket_path":"/tmp/sahasrad.sock","driver":"chromium"},"error":null}"#,
        );
        let dto = daemon_health_with_client(&client_chromium).unwrap();
        let _ = handle.join().unwrap();
        assert_eq!(dto.driver.as_deref(), Some("chromium"));
        let serialized = serde_json::to_value(&dto).unwrap();
        assert_eq!(serialized["driver"], "chromium");

        let (client_missing_driver, handle2) = serve_tcp_once(
            "200 OK",
            r#"{"ok":true,"data":{"status":"ok","version":"1.3.4","pid":701,"uptime_secs":5,"edition":"community","active_hands":0,"total_rss_mb":0,"max_ram_mb":4096,"socket_path":"/tmp/sahasrad.sock","driver":"   "},"error":null}"#,
        );
        let dto_none = daemon_health_with_client(&client_missing_driver).unwrap();
        let _ = handle2.join().unwrap();
        assert!(dto_none.driver.is_none());
        let serialized_none = serde_json::to_value(&dto_none).unwrap();
        assert!(serialized_none.get("driver").is_none());

        let offline =
            DaemonHealthDto::offline("/tmp/missing.sock".to_owned(), "offline".to_owned());
        assert!(offline.driver.is_none());
        assert!(
            serde_json::to_value(&offline)
                .unwrap()
                .get("driver")
                .is_none()
        );
    }

    #[test]
    fn wave_m_devtools_and_export_commands_validate_encode_forward_auth_and_handle_errors() {
        let closed_port = {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.local_addr().unwrap().port()
        };
        let offline_endpoint = format!("http://127.0.0.1:{closed_port}");
        let offline_client = UdsClient::new(&offline_endpoint);

        // Path traversal & invalid hand_id rejected on all 4 commands
        for bad_id in ["", "   ", "../h1", "h1/extra", "h1?x=1", "h 1"] {
            assert!(
                get_hand_console_logs_with_client(&offline_client, bad_id.to_owned(), None)
                    .is_err()
            );
            assert!(
                get_hand_network_logs_with_client(&offline_client, bad_id.to_owned(), None)
                    .is_err()
            );
            assert!(
                capture_hand_screenshot_with_client(&offline_client, bad_id.to_owned(), None)
                    .is_err()
            );
            assert!(
                capture_hand_pdf_with_client(&offline_client, bad_id.to_owned(), None).is_err()
            );
        }

        // Non-object query / payload rejected
        assert!(
            get_hand_console_logs_with_client(
                &offline_client,
                "h1".to_owned(),
                Some(json!(["bad"]))
            )
            .is_err()
        );
        assert!(
            get_hand_console_logs_with_client(
                &offline_client,
                "h1".to_owned(),
                Some(json!({ "limit": -5 }))
            )
            .is_err()
        );
        assert!(
            get_hand_network_logs_with_client(
                &offline_client,
                "h1".to_owned(),
                Some(json!({ "status_min": 99999 }))
            )
            .is_err()
        );
        assert!(
            capture_hand_screenshot_with_client(
                &offline_client,
                "h1".to_owned(),
                Some(json!("invalid"))
            )
            .is_err()
        );
        assert!(
            capture_hand_pdf_with_client(&offline_client, "h1".to_owned(), Some(json!(42)))
                .is_err()
        );

        // 1. get_hand_console_logs with URL-encoded query params + Bearer token forwarding
        let (c_con, h_con) = serve_tcp_once_with_headers(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","entries":[{"level":"error","text":"boom","timestamp_ms":1700001000000}],"total_captured":1},"error":null}"#,
        );
        let con_res = get_hand_console_logs(
            Some(c_con.socket_path_display()),
            "h7".to_owned(),
            Some(json!({ "level": "err or/warn", "limit": 25, "clear": true })),
            Some("shs_wave_m_tok".to_owned()),
        )
        .unwrap();
        let captured = h_con.join().unwrap();
        assert_eq!(
            captured.req_line,
            "GET /v1/hands/h7/console?level=err%20or%2Fwarn&limit=25&clear=true HTTP/1.1"
        );
        assert_eq!(
            captured.headers.get("authorization").map(String::as_str),
            Some("Bearer shs_wave_m_tok")
        );
        assert!(captured.body.is_empty());
        assert!(con_res.daemon_connected);
        assert!(con_res.ok);
        assert_eq!(con_res.data.unwrap()["total_captured"], 1);

        // 2. get_hand_network_logs with URL-encoded url_contains + all query flags + Bearer token
        let (c_net, h_net) = serve_tcp_once_with_headers(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","entries":[{"request_id":"r1","method":"POST","url":"https://api.example.com/v1/pay?a=1&b=2","status":502,"failed":true,"timestamp_ms":1700001000100}],"total_captured":4},"error":null}"#,
        );
        let net_res = get_hand_network_logs(
            Some(c_net.socket_path_display()),
            "h7".to_owned(),
            Some(json!({
                "status_min": 400,
                "url_contains": "/v1/pay?a=1&b=2",
                "failed_only": true,
                "limit": 50,
                "clear": true
            })),
            Some("Bearer shs_wave_m_net".to_owned()),
        )
        .unwrap();
        let captured = h_net.join().unwrap();
        assert_eq!(
            captured.req_line,
            "GET /v1/hands/h7/network?status_min=400&url_contains=%2Fv1%2Fpay%3Fa%3D1%26b%3D2&failed_only=true&limit=50&clear=true HTTP/1.1"
        );
        assert_eq!(
            captured.headers.get("authorization").map(String::as_str),
            Some("Bearer shs_wave_m_net")
        );
        assert!(captured.body.is_empty());
        assert!(net_res.daemon_connected);
        assert!(net_res.ok);
        assert_eq!(net_res.data.unwrap()["total_captured"], 4);

        // 3. capture_hand_screenshot POST payload + Bearer token
        let shot_payload = json!({
            "full_page": true,
            "format": "png",
            "quality": 90,
            "selector": "#checkout"
        });
        let (c_shot, h_shot) = serve_tcp_once_with_headers(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","format":"png","mime_type":"image/png","width":1280,"height":720,"byte_len":10,"data_b64":"c2NyZWVuc2hvdA=="},"error":null}"#,
        );
        let shot_res = tauri::async_runtime::block_on(capture_hand_screenshot(
            Some(c_shot.socket_path_display()),
            "h7".to_owned(),
            Some(shot_payload.clone()),
            Some("shs_wave_m_shot".to_owned()),
        ))
        .unwrap();
        let captured = h_shot.join().unwrap();
        assert_eq!(captured.req_line, "POST /v1/hands/h7/screenshot HTTP/1.1");
        assert_eq!(
            captured.headers.get("authorization").map(String::as_str),
            Some("Bearer shs_wave_m_shot")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&captured.body).unwrap(),
            shot_payload
        );
        assert!(shot_res.daemon_connected);
        assert!(shot_res.ok);
        assert_eq!(shot_res.data.unwrap()["width"], 1280);

        // 4. capture_hand_pdf POST payload (and None -> {}) + Bearer token
        let pdf_payload = json!({
            "landscape": true,
            "print_background": true,
            "scale": 0.9,
            "page_ranges": "1-2",
            "prefer_css_page_size": false
        });
        let (c_pdf, h_pdf) = serve_tcp_once_with_headers(
            "200 OK",
            r#"{"ok":true,"data":{"hand_id":"h7","mime_type":"application/pdf","byte_len":16,"data_b64":"JVBERi0xLjQKJSVFT0YK"},"error":null}"#,
        );
        let pdf_res = capture_hand_pdf(
            Some(c_pdf.socket_path_display()),
            "h7".to_owned(),
            Some(pdf_payload.clone()),
            Some("shs_wave_m_pdf".to_owned()),
        )
        .unwrap();
        let captured = h_pdf.join().unwrap();
        assert_eq!(captured.req_line, "POST /v1/hands/h7/pdf HTTP/1.1");
        assert_eq!(
            captured.headers.get("authorization").map(String::as_str),
            Some("Bearer shs_wave_m_pdf")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&captured.body).unwrap(),
            pdf_payload
        );
        assert!(pdf_res.daemon_connected);
        assert!(pdf_res.ok);
        assert_eq!(pdf_res.data.unwrap()["mime_type"], "application/pdf");

        // HTTP 404 / 403 / 500 errors propagate as Err on all 4 commands
        let (c_404, h_404) = serve_tcp_once(
            "404 Not Found",
            r#"{"ok":false,"data":null,"error":{"code":"HAND_NOT_FOUND","message":"hand h-missing not found","retryable":false}}"#,
        );
        let err_404 =
            get_hand_console_logs_with_client(&c_404, "h-missing".to_owned(), None).unwrap_err();
        let _ = h_404.join().unwrap();
        assert!(err_404.contains("HTTP 404"));
        assert!(err_404.contains("hand h-missing not found"));

        let (c_403, h_403) = serve_tcp_once(
            "403 Forbidden",
            r#"{"ok":false,"data":null,"error":{"code":"POLICY_DENIED","message":"RBAC denied","retryable":false}}"#,
        );
        let err_403 =
            capture_hand_screenshot_with_client(&c_403, "h7".to_owned(), None).unwrap_err();
        let _ = h_403.join().unwrap();
        assert!(err_403.contains("HTTP 403"));
        assert!(err_403.contains("RBAC denied"));

        let (c_500, h_500) = serve_tcp_once(
            "500 Internal Server Error",
            r#"{"ok":false,"data":null,"error":{"code":"INTERNAL","message":"print engine failed","retryable":false}}"#,
        );
        let err_500 = capture_hand_pdf_with_client(&c_500, "h7".to_owned(), None).unwrap_err();
        let _ = h_500.join().unwrap();
        assert!(err_500.contains("HTTP 500"));
        assert!(err_500.contains("print engine failed"));

        // Offline daemon returns daemon_connected: false, ok: false
        for off in [
            get_hand_console_logs_with_client(&offline_client, "h7".to_owned(), None).unwrap(),
            get_hand_network_logs_with_client(&offline_client, "h7".to_owned(), None).unwrap(),
            capture_hand_screenshot_with_client(&offline_client, "h7".to_owned(), None).unwrap(),
            capture_hand_pdf_with_client(&offline_client, "h7".to_owned(), None).unwrap(),
        ] {
            assert!(!off.daemon_connected);
            assert!(!off.ok);
            assert!(off.data.is_none());
            assert!(off.error_message.is_some());
        }
    }
}
