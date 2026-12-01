//! Sahasra Desk Tauri v2 desktop bridge.
//!
//! Connects the `apps/sahasra-desk` Control Deck directly to the local
//! `sahasrad` Unix Domain Socket (`~/.sahasra/sahasrad.sock`) via a pure-`std`
//! HTTP/1.1 UDS client without exposing unauthenticated TCP control plane ports.

pub mod uds_client;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::uds_client::{UdsClient, UdsError};

const DEFAULT_MAX_HANDS: u32 = 12;
const DEFAULT_RAM_LIMIT_MB: u64 = 4096;
const MAX_AUDIT_LIMIT: usize = 1000;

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

/// Generic structured response for mutating UDS bridge commands (`create_hand`, `delete_hand`, `launch_swarm_run`).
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

fn validate_hand_id(hand_id: &str) -> Result<&str, String> {
    let trimmed = hand_id.trim();
    if trimmed.is_empty() {
        return Err("hand_id must not be empty".to_owned());
    }
    if trimmed != hand_id {
        return Err("hand_id must not contain leading or trailing whitespace".to_owned());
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
        return Err(format!("invalid hand_id `{hand_id}`"));
    }
    Ok(trimmed)
}

fn is_unreachable(err: &UdsError) -> bool {
    err.is_offline() || matches!(err, UdsError::Timeout(_))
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
                _ => Vec::new(),
            };
            Ok(HandsListDto {
                daemon_connected: true,
                hands,
                error_message: None,
            })
        }
        Ok(Value::Null) => Ok(HandsListDto {
            daemon_connected: true,
            hands: Vec::new(),
            error_message: None,
        }),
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
                .unwrap_or_else(|| format!("tk_uds_{valid_id}")),
            agent_queue_frozen: raw
                .get("agent_queue_frozen")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            zero_restart: raw
                .get("zero_restart")
                .and_then(Value::as_bool)
                .unwrap_or(true),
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

fn launch_swarm_run_with_client(
    client: &UdsClient,
    payload: Value,
) -> Result<BridgeResponseDto, String> {
    if !payload.is_object() {
        return Err("swarm run payload must be a JSON object".to_owned());
    }

    match client.post_json::<Value, Value>("/v1/swarms", &payload) {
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

#[tauri::command]
fn daemon_health() -> Result<DaemonHealthDto, String> {
    daemon_health_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn list_hands() -> Result<HandsListDto, String> {
    list_hands_with_client(&UdsClient::from_env())
}

#[tauri::command]
fn create_hand(
    name: String,
    enclave: Option<String>,
    url: Option<String>,
    engine_mode: Option<String>,
    interaction_mode: Option<String>,
) -> Result<BridgeResponseDto, String> {
    create_hand_with_client(
        &UdsClient::from_env(),
        name,
        enclave,
        url,
        engine_mode,
        interaction_mode,
    )
}

#[tauri::command]
fn delete_hand(hand_id: String) -> Result<BridgeResponseDto, String> {
    delete_hand_with_client(&UdsClient::from_env(), hand_id)
}

#[tauri::command]
fn takeover_hand(hand_id: String, reason: Option<String>) -> Result<TakeoverAckDto, String> {
    takeover_hand_with_client(&UdsClient::from_env(), hand_id, reason)
}

#[tauri::command]
fn resume_hand(
    hand_id: String,
    human_note: Option<String>,
    snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    resume_hand_with_client(&UdsClient::from_env(), hand_id, human_note, snapshot)
}

#[tauri::command]
fn launch_swarm_run(payload: Value) -> Result<BridgeResponseDto, String> {
    launch_swarm_run_with_client(&UdsClient::from_env(), payload)
}

#[tauri::command]
fn list_audit_events(limit: Option<usize>) -> Result<AuditEventsDto, String> {
    list_audit_events_with_client(&UdsClient::from_env(), limit)
}

#[tauri::command]
fn license_status() -> Result<Value, String> {
    license_status_with_client(&UdsClient::from_env())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        daemon_health,
        list_hands,
        create_hand,
        delete_hand,
        takeover_hand,
        resume_hand,
        launch_swarm_run,
        list_audit_events,
        license_status,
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
            Some("full".to_owned()),
            Some("observe".to_owned()),
        )
        .unwrap();
        let (req_line, req_body) = handle.join().unwrap();
        assert_eq!(req_line, "POST /v1/hands HTTP/1.1");
        let parsed_body: Value = serde_json::from_str(&req_body).unwrap();
        assert_eq!(parsed_body["name"], "worker-1");
        assert_eq!(parsed_body["enclave"], "research");
        assert_eq!(parsed_body["url"], "https://example.com");
        assert_eq!(parsed_body["engine_mode"], "full");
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
}
