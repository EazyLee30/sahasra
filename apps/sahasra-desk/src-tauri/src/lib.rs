//! Sahasra Desk Tauri v2 desktop control-plane bridge.
//!
//! Connects directly to `sahasrad` over the local Unix Domain Socket
//! (`~/.sahasra/sahasrad.sock`, mode `0600`) via HTTP/1.1 so the React Control
//! Deck operates against the live daemon without exposing unauthenticated TCP
//! control-plane ports.

#![forbid(unsafe_code)]

pub mod uds_client;

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::uds_client::{DEFAULT_UDS_TIMEOUT, UdsClient, UdsClientError};

const SOFT_WATERMARK_RATIO: f64 = 0.70;
const HARD_WATERMARK_RATIO: f64 = 0.85;
const DEFAULT_MAX_HANDS: u32 = 12;
const DEFAULT_RAM_LIMIT_MB: u64 = 4096;

/// Normalized global RAM budget telemetry DTO consumed by `daemon-client.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RamBudgetDto {
    pub used_mb: u64,
    pub limit_mb: u64,
    pub ratio: f64,
    pub watermark: &'static str,
    pub soft_watermark_ratio: f64,
    pub hard_watermark_ratio: f64,
    pub last_eviction_hand_id: Option<String>,
}

/// Normalized daemon health DTO returned by the `daemon_health` Tauri IPC command.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DaemonHealthDto {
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
}

/// Normalized zero-restart human takeover acknowledgment DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TakeoverAckDto {
    pub hand_id: String,
    pub state: String,
    pub pause_reason: String,
    pub takeover_token: String,
    pub agent_queue_frozen: bool,
    pub zero_restart: bool,
}

/// Normalized human handoff / resume acknowledgment DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeAckDto {
    pub hand_id: String,
    pub previous_state: String,
    pub state: String,
    pub url: String,
    pub snapshot_rev: u64,
    pub human_note: Option<String>,
}

async fn run_blocking_bridge<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&UdsClient) -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || {
        let client = UdsClient::from_env();
        task(&client)
    })
    .await
    .map_err(|err| format!("UDS bridge worker task failed: {err}"))?
}

/// Validates and percent-encodes a single `hand_id` path segment.
fn encode_hand_id_segment(hand_id: &str) -> Result<String, String> {
    let trimmed = hand_id.trim();
    if trimmed.is_empty() {
        return Err("hand_id must not be empty".to_owned());
    }
    if trimmed == "." || trimmed == ".." {
        return Err(format!("invalid hand_id `{trimmed}`"));
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x1F || b == 0x7F || matches!(b, b'/' | b'\\' | b'?' | b'#' | b' '))
    {
        return Err(format!(
            "invalid hand_id `{trimmed}`: contains forbidden path or control characters"
        ));
    }

    let mut encoded = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }
    Ok(encoded)
}

fn normalize_edition(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("pro") => "pro",
        Some("team") => "team",
        Some("cloud_hybrid" | "cloud-hybrid" | "cloud hybrid") => "cloud_hybrid",
        _ => "community",
    }
}

fn edition_display_name(edition: &str) -> &'static str {
    match edition {
        "pro" => "Pro",
        "team" => "Team",
        "cloud_hybrid" => "Cloud Hybrid",
        _ => "Community",
    }
}

fn normalize_hand_state(raw: Option<&str>, fallback: &str) -> String {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("created") => "Created".to_owned(),
        Some("starting") => "Starting".to_owned(),
        Some("running") => "Running".to_owned(),
        Some("paused") => "Paused".to_owned(),
        Some("hibernated") => "Hibernated".to_owned(),
        Some("failed") => "Failed".to_owned(),
        Some("closed") => "Closed".to_owned(),
        _ => fallback.to_owned(),
    }
}

fn normalize_pause_reason(raw: Option<&str>, fallback: &str) -> String {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("takeover") => "Takeover".to_owned(),
        Some("approval") => "Approval".to_owned(),
        Some("manual") => "Manual".to_owned(),
        _ => fallback.to_owned(),
    }
}

fn json_u64(obj: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_u64))
}

fn json_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn compute_ram_budget(data: &Map<String, Value>) -> RamBudgetDto {
    let nested = data.get("ram_budget").and_then(Value::as_object);

    let used_mb = nested
        .and_then(|b| json_u64(b, &["used_mb", "total_rss_mb"]))
        .or_else(|| json_u64(data, &["total_rss_mb", "used_mb"]))
        .unwrap_or(0);

    let raw_limit_mb = nested
        .and_then(|b| json_u64(b, &["limit_mb", "max_ram_mb"]))
        .or_else(|| json_u64(data, &["max_ram_mb", "ram_budget_mb", "limit_mb"]))
        .unwrap_or(DEFAULT_RAM_LIMIT_MB);
    let limit_mb = raw_limit_mb.max(1);

    #[allow(clippy::cast_precision_loss)]
    let ratio = (used_mb as f64 / limit_mb as f64).clamp(0.0, 1.0);
    let watermark = if ratio >= HARD_WATERMARK_RATIO {
        "hard"
    } else if ratio >= SOFT_WATERMARK_RATIO {
        "soft"
    } else {
        "normal"
    };

    let last_eviction_hand_id = nested
        .and_then(|b| json_str(b, &["last_eviction_hand_id"]))
        .or_else(|| json_str(data, &["last_eviction_hand_id"]))
        .map(ToOwned::to_owned);

    RamBudgetDto {
        used_mb,
        limit_mb,
        ratio,
        watermark,
        soft_watermark_ratio: SOFT_WATERMARK_RATIO,
        hard_watermark_ratio: HARD_WATERMARK_RATIO,
        last_eviction_hand_id,
    }
}

/// Maps `GET /v1/health` JSON payload (`sahasra-core::HealthResponse` or extended
/// form) into [`DaemonHealthDto`].
pub fn map_daemon_health(data: &Value, fallback_socket: &str) -> Result<DaemonHealthDto, String> {
    let obj = data
        .as_object()
        .ok_or_else(|| "unexpected /v1/health response payload: expected JSON object".to_owned())?;

    let status = match json_str(obj, &["status"])
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("degraded") => "degraded".to_owned(),
        _ => "ok".to_owned(),
    };

    let daemon_version = json_str(obj, &["daemon_version", "version"])
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_owned();

    let pid = json_u64(obj, &["pid"])
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);

    let uptime_sec = json_u64(obj, &["uptime_sec", "uptime_secs"]).unwrap_or(0);

    let socket_path = json_str(obj, &["socket_path", "socket"])
        .unwrap_or(fallback_socket)
        .to_owned();

    let available_engines = obj
        .get("available_engines")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|engines| !engines.is_empty())
        .unwrap_or_else(|| vec!["full".to_owned()]);

    let active_hands = json_u64(obj, &["active_hands"])
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);

    let max_hands = json_u64(obj, &["max_hands"])
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(DEFAULT_MAX_HANDS);

    let edition = normalize_edition(json_str(obj, &["edition"])).to_owned();
    let ram_budget = compute_ram_budget(obj);

    Ok(DaemonHealthDto {
        status,
        daemon_version,
        pid,
        uptime_sec,
        socket_path,
        available_engines,
        active_hands,
        max_hands,
        ram_budget,
        edition,
    })
}

fn extract_json_list(data: Value, wrapper_key: &str, endpoint: &str) -> Result<Vec<Value>, String> {
    match data {
        Value::Array(items) => Ok(items),
        Value::Null => Ok(Vec::new()),
        Value::Object(mut map) => match map.remove(wrapper_key) {
            Some(Value::Array(items)) => Ok(items),
            Some(Value::Null) => Ok(Vec::new()),
            _ => Err(format!(
                "unexpected {endpoint} response payload: expected JSON array or `{wrapper_key}` array"
            )),
        },
        _ => Err(format!(
            "unexpected {endpoint} response payload: expected JSON array"
        )),
    }
}

fn community_offline_license(verification_note: &str) -> Value {
    json!({
        "edition": "community",
        "display_name": "Community",
        "license_id": Value::Null,
        "holder": "Local Open-Core Workstation",
        "issuer": "Sahasra Open-Core (Apache-2.0)",
        "signature_valid": true,
        "offline_verified": true,
        "expires_at": Value::Null,
        "seats": 1,
        "capabilities": [],
        "verification_note": verification_note,
    })
}

fn normalize_license_payload(data: &Value) -> Result<Value, String> {
    let obj = data.as_object().ok_or_else(|| {
        "unexpected /v1/license response payload: expected JSON object".to_owned()
    })?;

    let edition = normalize_edition(json_str(obj, &["edition"]));
    let display_name = json_str(obj, &["display_name"])
        .unwrap_or_else(|| edition_display_name(edition))
        .to_owned();

    let license_id = obj
        .get("license_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let holder = obj
        .get("holder")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| (edition == "community").then(|| "Local Open-Core Workstation".to_owned()));

    let issuer = json_str(obj, &["issuer"])
        .unwrap_or(if edition == "community" {
            "Sahasra Open-Core (Apache-2.0)"
        } else {
            "Sahasra Offline Ed25519 License"
        })
        .to_owned();

    let signature_valid = obj
        .get("signature_valid")
        .and_then(Value::as_bool)
        .or_else(|| obj.get("valid").and_then(Value::as_bool))
        .unwrap_or(true);

    let offline_verified = obj
        .get("offline_verified")
        .and_then(Value::as_bool)
        .unwrap_or(signature_valid);

    let expires_at = obj
        .get("expires_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let seats = json_u64(obj, &["seats"]).unwrap_or(1);

    let capabilities = obj
        .get("capabilities")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let enabled_features = obj
        .get("enabled_features")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let verification_note = json_str(obj, &["verification_note"]).map_or_else(
        || {
            if edition == "community" {
                "Verified by local sahasrad over UDS (Apache-2.0 Community Edition).".to_owned()
            } else if signature_valid {
                format!("Verified offline via Ed25519 by local sahasrad ({display_name} Edition).")
            } else {
                "Daemon reported an invalid or expired license signature.".to_owned()
            }
        },
        ToOwned::to_owned,
    );

    Ok(json!({
        "edition": edition,
        "display_name": display_name,
        "license_id": license_id,
        "holder": holder,
        "issuer": issuer,
        "signature_valid": signature_valid,
        "offline_verified": offline_verified,
        "expires_at": expires_at,
        "seats": seats,
        "capabilities": capabilities,
        "enabled_features": enabled_features,
        "verification_note": verification_note,
    }))
}

/// Calls `GET /v1/health` over UDS and maps the daemon response into [`DaemonHealthDto`].
pub fn fetch_daemon_health(client: &UdsClient) -> Result<DaemonHealthDto, String> {
    let resp = client
        .request_json("GET", "/v1/health", None, DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let fallback_socket = client.socket_path().display().to_string();
    map_daemon_health(&resp.data, &fallback_socket)
}

/// Calls `GET /v1/hands` over UDS and returns the JSON array of hand summaries.
pub fn fetch_hands(client: &UdsClient) -> Result<Vec<Value>, String> {
    let resp = client
        .request_json("GET", "/v1/hands", None, DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;
    extract_json_list(resp.data, "hands", "/v1/hands")
}

/// Calls `GET /v1/enclaves` over UDS and returns the JSON array of enclaves.
pub fn fetch_enclaves(client: &UdsClient) -> Result<Vec<Value>, String> {
    let resp = client
        .request_json("GET", "/v1/enclaves", None, DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;
    extract_json_list(resp.data, "enclaves", "/v1/enclaves")
}

/// Calls `POST /v1/hands/{hand_id}/takeover` over UDS with `{ "reason": ... }`.
pub fn request_takeover(
    client: &UdsClient,
    hand_id: &str,
    reason: Option<&str>,
) -> Result<TakeoverAckDto, String> {
    let encoded_id = encode_hand_id_segment(hand_id)?;
    let path = format!("/v1/hands/{encoded_id}/takeover");
    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let body = json!({ "reason": clean_reason });

    let resp = client
        .request_json("POST", &path, Some(&body), DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;

    let obj = resp.data.as_object();
    let resolved_hand_id = obj
        .and_then(|m| json_str(m, &["hand_id"]))
        .unwrap_or(hand_id)
        .to_owned();
    let state = normalize_hand_state(obj.and_then(|m| json_str(m, &["state"])), "Paused");
    let pause_reason =
        normalize_pause_reason(obj.and_then(|m| json_str(m, &["pause_reason"])), "Takeover");
    let takeover_token = obj
        .and_then(|m| json_str(m, &["takeover_token"]))
        .map_or_else(|| format!("tk_{resolved_hand_id}"), ToOwned::to_owned);
    let agent_queue_frozen = obj
        .and_then(|m| m.get("agent_queue_frozen"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let zero_restart = obj
        .and_then(|m| m.get("zero_restart"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    Ok(TakeoverAckDto {
        hand_id: resolved_hand_id,
        state,
        pause_reason,
        takeover_token,
        agent_queue_frozen,
        zero_restart,
    })
}

/// Calls `POST /v1/hands/{hand_id}/resume` over UDS.
pub fn request_resume(
    client: &UdsClient,
    hand_id: &str,
    human_note: Option<&str>,
    snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    let encoded_id = encode_hand_id_segment(hand_id)?;
    let path = format!("/v1/hands/{encoded_id}/resume");

    let clean_note = human_note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut payload = Map::new();
    payload.insert("snapshot".to_owned(), Value::Bool(snapshot.unwrap_or(true)));
    if let Some(note) = &clean_note {
        payload.insert("human_note".to_owned(), Value::String(note.clone()));
        payload.insert("note".to_owned(), Value::String(note.clone()));
    }
    let body = Value::Object(payload);

    let resp = client
        .request_json("POST", &path, Some(&body), DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;

    let obj = resp.data.as_object();
    let resolved_hand_id = obj
        .and_then(|m| json_str(m, &["hand_id"]))
        .unwrap_or(hand_id)
        .to_owned();
    let previous_state =
        normalize_hand_state(obj.and_then(|m| json_str(m, &["previous_state"])), "Paused");
    let state = normalize_hand_state(obj.and_then(|m| json_str(m, &["state"])), "Running");
    let url = obj
        .and_then(|m| json_str(m, &["url"]))
        .unwrap_or("about:blank")
        .to_owned();
    let snapshot_rev = obj
        .and_then(|m| json_u64(m, &["snapshot_rev", "rev"]))
        .unwrap_or(0);
    let resolved_note = obj
        .and_then(|m| json_str(m, &["human_note", "note"]))
        .map(ToOwned::to_owned)
        .or(clean_note);

    Ok(ResumeAckDto {
        hand_id: resolved_hand_id,
        previous_state,
        state,
        url,
        snapshot_rev,
        human_note: resolved_note,
    })
}

/// Calls `POST /v1/hands/{hand_id}/hibernate` over UDS.
pub fn request_hibernate(client: &UdsClient, hand_id: &str) -> Result<Value, String> {
    let encoded_id = encode_hand_id_segment(hand_id)?;
    let path = format!("/v1/hands/{encoded_id}/hibernate");
    let resp = client
        .request_json("POST", &path, None, DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;
    if resp.data.is_null() {
        Ok(json!({
            "hand_id": hand_id,
            "state": "Hibernated",
        }))
    } else {
        Ok(resp.data)
    }
}

/// Calls `DELETE /v1/hands/{hand_id}` over UDS.
pub fn request_close(client: &UdsClient, hand_id: &str) -> Result<Value, String> {
    let encoded_id = encode_hand_id_segment(hand_id)?;
    let path = format!("/v1/hands/{encoded_id}");
    let resp = client
        .request_json("DELETE", &path, None, DEFAULT_UDS_TIMEOUT)
        .map_err(|err| err.to_string())?;
    if resp.data.is_null() {
        Ok(json!({
            "hand_id": hand_id,
            "state": "Closed",
        }))
    } else {
        Ok(resp.data)
    }
}

/// Calls `GET /v1/license` over UDS, falling back to honest Community offline
/// metadata only when the endpoint returns 404/unavailable.
pub fn fetch_license_status(client: &UdsClient) -> Result<Value, String> {
    match client.request_json("GET", "/v1/license", None, DEFAULT_UDS_TIMEOUT) {
        Ok(resp) => normalize_license_payload(&resp.data),
        Err(err) if err.is_endpoint_unavailable() => {
            let note = match &err {
                UdsClientError::SocketNotFound(path) | UdsClientError::ConnectionRefused(path) => {
                    format!(
                        "sahasrad is unreachable at {}; showing Apache-2.0 Community Edition offline fallback metadata.",
                        path.display()
                    )
                }
                UdsClientError::DaemonError { code, .. } => {
                    format!(
                        "sahasrad /v1/license endpoint unavailable ({code}); showing Apache-2.0 Community Edition offline fallback metadata."
                    )
                }
                UdsClientError::Io(_) | UdsClientError::InvalidHttpResponse(_) => {
                    "sahasrad /v1/license endpoint unavailable; showing Apache-2.0 Community Edition offline fallback metadata."
                        .to_owned()
                }
            };
            Ok(community_offline_license(&note))
        }
        Err(err) => Err(err.to_string()),
    }
}

#[tauri::command]
async fn daemon_health() -> Result<DaemonHealthDto, String> {
    run_blocking_bridge(fetch_daemon_health).await
}

#[tauri::command]
async fn list_hands() -> Result<Vec<Value>, String> {
    run_blocking_bridge(fetch_hands).await
}

#[tauri::command]
async fn list_enclaves() -> Result<Vec<Value>, String> {
    run_blocking_bridge(fetch_enclaves).await
}

#[tauri::command]
async fn takeover_hand(hand_id: String, reason: Option<String>) -> Result<TakeoverAckDto, String> {
    run_blocking_bridge(move |client| request_takeover(client, &hand_id, reason.as_deref())).await
}

#[tauri::command]
async fn resume_hand(
    hand_id: String,
    human_note: Option<String>,
    snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    run_blocking_bridge(move |client| {
        request_resume(client, &hand_id, human_note.as_deref(), snapshot)
    })
    .await
}

#[tauri::command]
async fn hibernate_hand(hand_id: String) -> Result<Value, String> {
    run_blocking_bridge(move |client| request_hibernate(client, &hand_id)).await
}

#[tauri::command]
async fn close_hand(hand_id: String) -> Result<Value, String> {
    run_blocking_bridge(move |client| request_close(client, &hand_id)).await
}

#[tauri::command]
async fn license_status() -> Result<Value, String> {
    run_blocking_bridge(fetch_license_status).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        daemon_health,
        list_hands,
        list_enclaves,
        takeover_hand,
        resume_hand,
        hibernate_hand,
        close_hand,
        license_status,
    ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("sahasra-desk failed to launch Tauri runtime: {err}");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::io::{BufRead, BufReader, Read, Write};
    #[cfg(unix)]
    use std::os::unix::net::UnixListener;
    #[cfg(unix)]
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(unix)]
    use std::thread;

    #[cfg(unix)]
    static LIB_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    #[cfg(unix)]
    struct TestSocket {
        dir: PathBuf,
        path: PathBuf,
    }

    #[cfg(unix)]
    impl TestSocket {
        fn new(tag: &str) -> Self {
            let seq = LIB_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let base = if std::env::temp_dir().as_os_str().len() <= 56 {
                std::env::temp_dir()
            } else {
                PathBuf::from("/tmp")
            };
            let dir = base.join(format!("sdl-{tag}-{pid}-{seq}"));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("d.sock");
            Self { dir, path }
        }
    }

    #[cfg(unix)]
    impl Drop for TestSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    fn serve_once(
        socket: &TestSocket,
        handler: impl FnOnce(String, String) -> String + Send + 'static,
    ) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(&socket.path).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let request_line = request_line.trim_end_matches(['\r', '\n']).to_owned();

            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }

            let mut body_bytes = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body_bytes).unwrap();
            }
            let body = String::from_utf8(body_bytes).unwrap();
            drop(reader);

            let response = handler(request_line, body);
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
        })
    }

    #[cfg(unix)]
    fn http_json(status: &str, payload: &Value) -> String {
        let body = payload.to_string();
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn health_mapping_computes_ram_watermarks_from_core_dto() {
        let soft_payload = json!({
            "status": "ok",
            "version": "0.1.0",
            "pid": 1234,
            "uptime_secs": 90,
            "edition": "pro",
            "active_hands": 4,
            "total_rss_mb": 1500,
            "max_ram_mb": 2000,
            "socket_path": "/tmp/sahasrad.sock"
        });
        let dto = map_daemon_health(&soft_payload, "/fallback.sock").unwrap();
        assert_eq!(dto.daemon_version, "0.1.0");
        assert_eq!(dto.uptime_sec, 90);
        assert_eq!(dto.edition, "pro");
        assert_eq!(dto.active_hands, 4);
        assert_eq!(dto.ram_budget.used_mb, 1500);
        assert_eq!(dto.ram_budget.limit_mb, 2000);
        assert!((dto.ram_budget.ratio - 0.75).abs() < f64::EPSILON);
        assert_eq!(dto.ram_budget.watermark, "soft");

        let hard_payload = json!({
            "status": "degraded",
            "version": "0.1.0",
            "pid": 1234,
            "uptime_secs": 120,
            "edition": "team",
            "active_hands": 8,
            "total_rss_mb": 1900,
            "max_ram_mb": 2000,
            "socket_path": "/tmp/sahasrad.sock"
        });
        let hard_dto = map_daemon_health(&hard_payload, "/fallback.sock").unwrap();
        assert_eq!(hard_dto.status, "degraded");
        assert_eq!(hard_dto.ram_budget.watermark, "hard");
    }

    #[test]
    fn encode_hand_id_segment_rejects_traversal_and_control_chars() {
        assert_eq!(encode_hand_id_segment("h1").unwrap(), "h1");
        assert_eq!(
            encode_hand_id_segment("hand-03_a.b").unwrap(),
            "hand-03_a.b"
        );
        assert!(encode_hand_id_segment("").is_err());
        assert!(encode_hand_id_segment("..").is_err());
        assert!(encode_hand_id_segment("h1/takeover").is_err());
        assert!(encode_hand_id_segment("h1?x=1").is_err());
        assert!(encode_hand_id_segment("h1\r\nHost: evil").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn bridge_commands_wire_all_control_plane_endpoints() {
        // 1a. daemon_health reports descriptive error when daemon is unreachable
        let missing = TestSocket::new("unreach");
        let missing_client = UdsClient::new(&missing.path);
        let health_err = fetch_daemon_health(&missing_client).unwrap_err();
        assert!(
            health_err.contains("socket not found"),
            "unexpected error: {health_err}"
        );

        // 1b. daemon_health happy path over real UDS
        let health_sock = TestSocket::new("hlth");
        let hlth_srv = serve_once(&health_sock, |req_line, _| {
            assert_eq!(req_line, "GET /v1/health HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": {
                        "status": "ok",
                        "version": "0.1.0",
                        "pid": 48210,
                        "uptime_secs": 42,
                        "edition": "community",
                        "active_hands": 2,
                        "total_rss_mb": 400,
                        "max_ram_mb": 2000,
                        "socket_path": "/Users/dev/.sahasra/sahasrad.sock"
                    },
                    "error": null
                }),
            )
        });
        let live_health = fetch_daemon_health(&UdsClient::new(&health_sock.path)).unwrap();
        hlth_srv.join().unwrap();
        assert_eq!(live_health.status, "ok");
        assert_eq!(live_health.pid, 48210);
        assert_eq!(live_health.uptime_sec, 42);
        assert_eq!(live_health.ram_budget.watermark, "normal");
        assert!((live_health.ram_budget.ratio - 0.2).abs() < f64::EPSILON);

        // 2. list_hands + list_enclaves
        let hands_sock = TestSocket::new("hands");
        let h_srv = serve_once(&hands_sock, |req_line, _| {
            assert_eq!(req_line, "GET /v1/hands HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": [{ "hand_id": "h1", "name": "research", "state": "running" }],
                    "error": null
                }),
            )
        });
        let hands = fetch_hands(&UdsClient::new(&hands_sock.path)).unwrap();
        h_srv.join().unwrap();
        assert_eq!(hands.len(), 1);
        assert_eq!(hands[0]["hand_id"], "h1");

        let enc_sock = TestSocket::new("enc");
        let e_srv = serve_once(&enc_sock, |req_line, _| {
            assert_eq!(req_line, "GET /v1/enclaves HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": { "enclaves": [{ "name": "default", "policy": "autonomous" }] },
                    "error": null
                }),
            )
        });
        let enclaves = fetch_enclaves(&UdsClient::new(&enc_sock.path)).unwrap();
        e_srv.join().unwrap();
        assert_eq!(enclaves.len(), 1);
        assert_eq!(enclaves[0]["name"], "default");

        // 3. takeover_hand + resume_hand + hibernate_hand + close_hand
        let tk_sock = TestSocket::new("tk");
        let tk_srv = serve_once(&tk_sock, |req_line, body| {
            assert_eq!(req_line, "POST /v1/hands/h1/takeover HTTP/1.1");
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["reason"], "MFA gate");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": {
                        "hand_id": "h1",
                        "state": "paused",
                        "pause_reason": "takeover",
                        "takeover_token": "tk_real_1",
                        "agent_queue_frozen": true,
                        "zero_restart": true
                    },
                    "error": null
                }),
            )
        });
        let tk = request_takeover(&UdsClient::new(&tk_sock.path), "h1", Some("MFA gate")).unwrap();
        tk_srv.join().unwrap();
        assert_eq!(tk.state, "Paused");
        assert_eq!(tk.pause_reason, "Takeover");
        assert_eq!(tk.takeover_token, "tk_real_1");

        let rs_sock = TestSocket::new("rs");
        let rs_srv = serve_once(&rs_sock, |req_line, body| {
            assert_eq!(req_line, "POST /v1/hands/h1/resume HTTP/1.1");
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["snapshot"], true);
            assert_eq!(parsed["human_note"], "2FA complete");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": {
                        "hand_id": "h1",
                        "previous_state": "paused",
                        "state": "running",
                        "url": "https://app.example.com/home",
                        "snapshot_rev": 15,
                        "human_note": "2FA complete"
                    },
                    "error": null
                }),
            )
        });
        let rs = request_resume(
            &UdsClient::new(&rs_sock.path),
            "h1",
            Some("2FA complete"),
            Some(true),
        )
        .unwrap();
        rs_srv.join().unwrap();
        assert_eq!(rs.state, "Running");
        assert_eq!(rs.snapshot_rev, 15);
        assert_eq!(rs.human_note.as_deref(), Some("2FA complete"));

        let hb_sock = TestSocket::new("hb");
        let hb_srv = serve_once(&hb_sock, |req_line, _| {
            assert_eq!(req_line, "POST /v1/hands/h1/hibernate HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": { "hand_id": "h1", "state": "hibernated", "checkpoint_saved": true },
                    "error": null
                }),
            )
        });
        let hb = request_hibernate(&UdsClient::new(&hb_sock.path), "h1").unwrap();
        hb_srv.join().unwrap();
        assert_eq!(hb["checkpoint_saved"], true);

        let cl_sock = TestSocket::new("cl");
        let cl_srv = serve_once(&cl_sock, |req_line, _| {
            assert_eq!(req_line, "DELETE /v1/hands/h1 HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": { "hand_id": "h1", "state": "closed" },
                    "error": null
                }),
            )
        });
        let cl = request_close(&UdsClient::new(&cl_sock.path), "h1").unwrap();
        cl_srv.join().unwrap();
        assert_eq!(cl["state"], "closed");
    }

    #[cfg(unix)]
    #[test]
    fn license_status_supports_live_daemon_404_fallback_and_real_errors() {
        // 1. Live 200 OK response matching `sahasra-core::LicenseStatusResponse`
        let ok_sock = TestSocket::new("licok");
        let ok_srv = serve_once(&ok_sock, |req_line, _| {
            assert_eq!(req_line, "GET /v1/license HTTP/1.1");
            http_json(
                "200 OK",
                &json!({
                    "ok": true,
                    "data": {
                        "edition": "pro",
                        "valid": true,
                        "license_id": "lic_01PRO",
                        "holder": "dev@example.com",
                        "seats": 1,
                        "enabled_features": ["core_runtime", "desk_advanced_swarm_grid"]
                    },
                    "error": null
                }),
            )
        });
        let lic = fetch_license_status(&UdsClient::new(&ok_sock.path)).unwrap();
        ok_srv.join().unwrap();
        assert_eq!(lic["edition"], "pro");
        assert_eq!(lic["display_name"], "Pro");
        assert_eq!(lic["signature_valid"], true);
        assert_eq!(lic["license_id"], "lic_01PRO");

        // 2. 404 endpoint unavailable falls back honestly to Community offline metadata
        let nf_sock = TestSocket::new("lic404");
        let nf_srv = serve_once(&nf_sock, |_, _| {
            "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found".to_owned()
        });
        let fallback = fetch_license_status(&UdsClient::new(&nf_sock.path)).unwrap();
        nf_srv.join().unwrap();
        assert_eq!(fallback["edition"], "community");
        assert!(
            fallback["verification_note"]
                .as_str()
                .unwrap()
                .contains("unavailable"),
            "fallback note should honestly explain /v1/license unavailability: {fallback}"
        );

        // 3. 500 internal error is propagated, not silently hidden
        let err_sock = TestSocket::new("lic500");
        let err_srv = serve_once(&err_sock, |_, _| {
            http_json(
                "500 Internal Server Error",
                &json!({
                    "ok": false,
                    "data": null,
                    "error": {
                        "code": "INTERNAL",
                        "message": "license keyring read failure",
                        "retryable": false
                    }
                }),
            )
        });
        let err = fetch_license_status(&UdsClient::new(&err_sock.path)).unwrap_err();
        err_srv.join().unwrap();
        assert!(err.contains("INTERNAL"), "unexpected error: {err}");
    }
}
