//! Sahasra Desk Tauri v2 desktop bridge.
//!
//! Phase 1 scaffolds the IPC command surface so `apps/sahasra-desk` can evolve
//! smoothly into the Phase 3 Unix Domain Socket (`~/.sahasra/sahasrad.sock`)
//! bridge without exposing unauthenticated TCP control plane ports.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct RamBudgetDto {
    pub used_mb: u64,
    pub limit_mb: u64,
    pub ratio: f64,
    pub watermark: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct DaemonHealthDto {
    pub status: &'static str,
    pub daemon_version: &'static str,
    pub pid: u32,
    pub uptime_sec: u64,
    pub socket_path: String,
    pub available_engines: Vec<&'static str>,
    pub active_hands: u32,
    pub max_hands: u32,
    pub ram_budget: RamBudgetDto,
    pub edition: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct TakeoverAckDto {
    pub hand_id: String,
    pub state: &'static str,
    pub pause_reason: &'static str,
    pub takeover_token: String,
    pub agent_queue_frozen: bool,
    pub zero_restart: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResumeAckDto {
    pub hand_id: String,
    pub previous_state: &'static str,
    pub state: &'static str,
    pub url: String,
    pub snapshot_rev: u64,
    pub human_note: Option<String>,
}

fn default_socket_path() -> String {
    std::env::var("SAHASRA_SOCKET").unwrap_or_else(|_| "~/.sahasra/sahasrad.sock".to_string())
}

#[tauri::command]
fn daemon_health() -> Result<DaemonHealthDto, String> {
    // Phase 3 wires this command directly to `GET /v1/health` over UDS (0600).
    Ok(DaemonHealthDto {
        status: "ok",
        daemon_version: env!("CARGO_PKG_VERSION"),
        pid: std::process::id(),
        uptime_sec: 0,
        socket_path: default_socket_path(),
        available_engines: vec!["full"],
        active_hands: 0,
        max_hands: 12,
        ram_budget: RamBudgetDto {
            used_mb: 0,
            limit_mb: 4096,
            ratio: 0.0,
            watermark: "normal",
        },
        edition: "community",
    })
}

#[tauri::command]
fn list_hands() -> Result<Vec<serde_json::Value>, String> {
    // Phase 3 forwards `GET /v1/hands` over UDS.
    Ok(Vec::new())
}

#[tauri::command]
fn takeover_hand(hand_id: String, _reason: Option<String>) -> Result<TakeoverAckDto, String> {
    // Phase 3 forwards `POST /v1/hands/{id}/takeover` over UDS.
    Ok(TakeoverAckDto {
        takeover_token: format!("tk_tauri_{hand_id}"),
        hand_id,
        state: "Paused",
        pause_reason: "Takeover",
        agent_queue_frozen: true,
        zero_restart: true,
    })
}

#[tauri::command]
fn resume_hand(
    hand_id: String,
    human_note: Option<String>,
    _snapshot: Option<bool>,
) -> Result<ResumeAckDto, String> {
    // Phase 3 forwards `POST /v1/hands/{id}/resume` over UDS.
    Ok(ResumeAckDto {
        hand_id,
        previous_state: "Paused",
        state: "Running",
        url: "about:blank".to_string(),
        snapshot_rev: 1,
        human_note,
    })
}

#[tauri::command]
fn license_status() -> Result<serde_json::Value, String> {
    // Phase 3 queries `GET /v1/license` from `sahasrad` (offline Ed25519 verified).
    Ok(serde_json::json!({
        "edition": "community",
        "display_name": "Community",
        "license_id": null,
        "holder": "Local Open-Core Workstation",
        "issuer": "Sahasra Open-Core (Apache-2.0)",
        "signature_valid": true,
        "offline_verified": true,
        "expires_at": null,
        "seats": 1,
        "capabilities": [],
        "verification_note": "Running Apache-2.0 Community Edition via Tauri v2 desktop bridge."
    }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        daemon_health,
        list_hands,
        takeover_hand,
        resume_hand,
        license_status,
    ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("sahasra-desk failed to launch Tauri runtime: {err}");
    }
}
