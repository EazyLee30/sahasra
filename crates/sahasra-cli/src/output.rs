//! Consistent human-readable rendering and `--json` `ApiEnvelope` output formatting.

use std::fmt::Write as _;
use std::path::Path;

use sahasra_core::network_detail::{NetworkBody, NetworkBodyUnavailable, NetworkDetailResponse};

use sahasra_core::{
    ActResponse, ApiEnvelope, BrowserEngine, CloudNodeSpec, ConsoleLogResponse,
    FleetPlacementDecision, FleetSnapshot, HandSummary, HealthResponse, LicenseStatusResponse,
    NetworkLogResponse, OverflowMode, OverflowTarget, PdfExportResponse, RoutingMode,
    ScreenshotResponse, SnapshotResponse, SwarmRunStatus,
};
use serde::Serialize;

use crate::client::{
    ApiResponseResult, AuditExportResponse, CancelScheduleResponseDto, ConfigReloadResponse,
    DagRunSummary, DeleteScriptResponse, DesktopActionResult, EnclaveInfo, EnclaveIsolationReport,
    EngineMatrixReport, HibernateHandResponse, LicenseVerifyResponse, MigrateHandResponse,
    MintTokenResponse, OtaApplyResponse, OtaAutoPolicy, OtaCheckResponse, OtaRollbackResponse,
    OtaStageResponse, OtaStatusResponse, RbacStatusResponse, RemoveFleetNodeResponse,
    ResumeHandResponse, RevokeTokenResponse, ScheduleTaskSummaryDto, ScriptRecord,
    ScriptRecordingStatus, ScriptRunResult, ScriptSummary, StopScriptRecordingResponse,
    SyncBroadcastResponse, SyncGroupSummary, TakeoverHandResponse,
};
use crate::enclave_clone::CloneProfileReport;
use crate::enclave_exec::{EnvExportOutput, ExecResult};
use crate::error::{CliError, CliErrorBody};
use crate::license::IssuedDevLicense;

/// Runtime output presentation settings derived from global CLI flags and environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputConfig {
    pub json: bool,
    pub quiet: bool,
    pub color: bool,
}

impl OutputConfig {
    /// Builds [`OutputConfig`] from CLI flags while honoring `NO_COLOR`.
    pub fn new(json: bool, quiet: bool, no_color_flag: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR").is_some_and(|val| !val.is_empty());
        Self {
            json,
            quiet,
            color: !json && !no_color_flag && !env_no_color,
        }
    }
}

/// JSON error envelope mirroring `ApiEnvelope<()>` with string wire error codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct JsonErrorEnvelope {
    ok: bool,
    data: Option<serde_json::Value>,
    error: CliErrorBody,
}

/// Formats a successful response either as a JSON [`ApiEnvelope`] or custom human text.
pub fn format_success<T, F>(config: OutputConfig, data: &T, human_formatter: F) -> String
where
    T: Serialize,
    F: FnOnce(&T) -> String,
{
    if config.json {
        let envelope = ApiEnvelope::ok(data);
        serde_json::to_string_pretty(&envelope)
            .unwrap_or_else(|err| format!("{{\"ok\":false,\"data\":null,\"error\":{{\"code\":\"INTERNAL\",\"message\":\"serialization error: {err}\",\"retryable\":false}}}}"))
    } else if config.quiet {
        String::new()
    } else {
        human_formatter(data)
    }
}

/// Formats a [`CliError`] as either a JSON error envelope or human-readable diagnostic text.
pub fn format_error(config: OutputConfig, err: &CliError) -> String {
    let body = err.to_error_body();
    if config.json {
        let envelope = JsonErrorEnvelope {
            ok: false,
            data: None,
            error: body,
        };
        serde_json::to_string_pretty(&envelope).unwrap_or_else(|ser_err| {
            format!(
                "{{\"ok\":false,\"data\":null,\"error\":{{\"code\":\"INTERNAL\",\"message\":\"error serialization failed: {ser_err}\",\"retryable\":false}}}}"
            )
        })
    } else {
        let mut out = if config.color {
            format!("\x1b[31;1merror[{}]\x1b[0m: {}", body.code, body.message)
        } else {
            format!("error[{}]: {}", body.code, body.message)
        };
        if let Some(hint) = body.hint {
            let _ = write!(out, "\n  hint: {hint}");
        }
        out
    }
}

/// Formats [`HealthResponse`] for `sahasra start` and `sahasra status`.
pub fn format_health(health: &HealthResponse) -> String {
    let pct = if health.max_ram_mb == 0 {
        0
    } else {
        health.total_rss_mb.saturating_mul(100) / health.max_ram_mb
    };
    let mut out = format!(
        "sahasrad {} (v{}, pid {})\n  edition    : {}",
        health.status, health.version, health.pid, health.edition,
    );
    if let Some(driver) = health.driver.as_deref() {
        if driver == "simulated" {
            out.push_str("\n  driver     : simulated (NO REAL BROWSER — testing only)");
        } else {
            let _ = write!(out, "\n  driver     : {driver}");
        }
    }
    let _ = write!(
        out,
        "\n  uptime     : {}\n  socket     : {}\n  hands      : {} active\n  ram_budget : {} / {} MiB ({pct}%)",
        format_uptime(health.uptime_secs),
        health.socket_path,
        health.active_hands,
        health.total_rss_mb,
        health.max_ram_mb,
    );
    out
}

/// Formats a list of [`EnclaveInfo`] records for `sahasra enclave list`.
pub fn format_enclaves(enclaves: &[EnclaveInfo]) -> String {
    if enclaves.is_empty() {
        return "No enclaves configured.".to_owned();
    }
    let mut out = String::from("NAME             POLICY       ISOLATION    HANDS  DESCRIPTION\n");
    for enclave in enclaves {
        let hands_str = enclave
            .active_hands
            .map_or_else(|| "-".to_owned(), |count| count.to_string());
        let _ = writeln!(
            out,
            "{:<16} {:<12} {:<12} {:<6} {}",
            enclave.name, enclave.mode, enclave.isolation_level, hands_str, enclave.description
        );
    }
    out.trim_end().to_owned()
}

/// Formats a [`CloneProfileReport`] for `sahasra enclave clone`.
pub fn format_enclave_clone(report: &CloneProfileReport) -> String {
    format!(
        "cloned enclave profile {} -> {}\n  strategy     : {}\n  files_copied : {}\n  destination  : {}",
        report.source,
        report.destination,
        report.strategy,
        report.files_copied,
        report.destination_dir.display(),
    )
}

/// Formats a single [`HandSummary`] for `hand create`, `hand inspect`, `takeover`, `resume`, etc.
pub fn format_hand_detail(action_label: &str, hand: &HandSummary) -> String {
    format!(
        "{action_label} hand {} (name: {})\n  enclave     : {}\n  engine      : {} ({})\n  interaction : {}\n  state       : {}\n  rss         : {} MiB\n  snapshot    : rev {}\n  url         : {}",
        hand.hand_id,
        hand.name,
        hand.enclave,
        hand.engine_mode,
        hand.engine,
        hand.interaction_mode,
        hand.state,
        hand.rss_mb,
        hand.snapshot_rev,
        hand.url.as_deref().unwrap_or("about:blank"),
    )
}

/// Formats a tabular list of [`HandSummary`] rows for `sahasra hand list`.
pub fn format_hands_table(hands: &[HandSummary]) -> String {
    if hands.is_empty() {
        return "No hands found.".to_owned();
    }
    let mut out = String::from(
        "ID     NAME             ENCLAVE      ENGINE                     STATE        RSS      URL\n",
    );
    for hand in hands {
        let engine_col = format!(
            "{}/{} ({})",
            hand.engine_mode, hand.interaction_mode, hand.engine
        );
        let url_col = hand.url.as_deref().unwrap_or("about:blank");
        let _ = writeln!(
            out,
            "{:<6} {:<16} {:<12} {:<26} {:<12} {:>4} MiB  {}",
            hand.hand_id, hand.name, hand.enclave, engine_col, hand.state, hand.rss_mb, url_col
        );
    }
    out.trim_end().to_owned()
}

/// Formats a [`TakeoverHandResponse`] for `sahasra takeover`.
pub fn format_takeover_response(resp: &TakeoverHandResponse) -> String {
    if let Some(hand) = &resp.hand {
        return format_hand_detail("takeover acquired on", hand);
    }
    let mut out = format!(
        "takeover acquired on hand {}\n  state       : {}\n  interaction : {}\n  frozen      : {}\n  zero_restart: {}",
        resp.hand_id, resp.state, resp.interaction_mode, resp.agent_queue_frozen, resp.zero_restart,
    );
    if !resp.takeover_token.is_empty() {
        let _ = write!(out, "\n  token       : {}", resp.takeover_token);
    }
    if let Some(reason) = resp.reason.as_deref().filter(|r| !r.is_empty()) {
        let _ = write!(out, "\n  reason      : {reason}");
    }
    let _ = write!(
        out,
        "\n  url         : {}",
        resp.url.as_deref().unwrap_or("about:blank")
    );
    out
}

/// Formats a [`ResumeHandResponse`] for `sahasra resume`.
pub fn format_resume_response(resp: &ResumeHandResponse) -> String {
    if let Some(hand) = &resp.hand {
        return format_hand_detail("resumed", hand);
    }
    let transition = match resp.previous_state {
        Some(prev) => format!("{prev} -> {}", resp.state),
        None => resp.state.to_string(),
    };
    let mut out = format!(
        "resumed hand {}\n  state       : {transition}\n  interaction : {}\n  snapshot    : rev {}\n  checkpoint  : restored={} (cookies={}, localStorage={})",
        resp.hand_id,
        resp.interaction_mode,
        resp.snapshot_rev,
        resp.restored_from_checkpoint,
        resp.cookies_restored,
        resp.local_storage_restored,
    );
    if let Some(engine) = resp.engine {
        let _ = write!(out, "\n  engine      : {engine}");
    }
    if let Some(note) = resp.human_note.as_deref().filter(|n| !n.is_empty()) {
        let _ = write!(out, "\n  note        : {note}");
    }
    let _ = write!(
        out,
        "\n  url         : {}",
        resp.url.as_deref().unwrap_or("about:blank")
    );
    out
}

/// Formats a [`HibernateHandResponse`] for `sahasra hand hibernate`.
pub fn format_hibernate_response(resp: &HibernateHandResponse) -> String {
    if let Some(hand) = &resp.hand {
        return format_hand_detail("hibernated", hand);
    }
    let transition = match resp.previous_state {
        Some(prev) => format!("{prev} -> {}", resp.state),
        None => resp.state.to_string(),
    };
    format!(
        "hibernated hand {}\n  state       : {transition}\n  checkpoint  : saved={} (cookies={}, localStorage={})\n  children    : {}\n  rss         : {} MiB\n  url         : {}",
        resp.hand_id,
        resp.checkpoint_saved,
        resp.cookies_saved,
        resp.local_storage_keys,
        resp.child_processes,
        resp.rss_mb,
        resp.url.as_deref().unwrap_or("about:blank"),
    )
}

/// Formats a [`SnapshotResponse`] for `sahasra snapshot`.
pub fn format_snapshot(snapshot: &SnapshotResponse) -> String {
    let mut out = format!(
        "[hand={} rev={} snapshot={} changed={} url=\"{}\" title=\"{}\"]",
        snapshot.hand_id,
        snapshot.rev,
        match snapshot.mode {
            sahasra_core::SnapshotMode::Full => "full",
            sahasra_core::SnapshotMode::Diff => "diff",
        },
        snapshot.changed,
        snapshot.url,
        snapshot.title,
    );
    if !snapshot.text.is_empty() {
        out.push('\n');
        out.push_str(&snapshot.text);
    } else if !snapshot.nodes.is_empty() {
        for node in &snapshot.nodes {
            let _ = write!(out, "\n{} {} \"{}\"", node.handle, node.role, node.name);
            if let Some(value) = &node.value {
                let _ = write!(out, " value=\"{value}\"");
            }
        }
    }
    if !snapshot.removed_handles.is_empty() {
        let _ = write!(out, "\nremoved: {}", snapshot.removed_handles.join(", "));
    }
    out
}

/// Formats an [`ActResponse`] for `sahasra open` and `sahasra act`.
pub fn format_act_response(resp: &ActResponse) -> String {
    let mut out = format!(
        "applied {} action(s) on hand {}\n  url          : {}\n  snapshot_rev : {}",
        resp.applied, resp.hand_id, resp.url, resp.snapshot_rev
    );
    match resp.eval_results.as_slice() {
        [] => {}
        [single] => {
            let rendered = serde_json::to_string(single).unwrap_or_else(|_| single.to_string());
            let _ = write!(out, "\n  eval_result  : {rendered}");
        }
        many => {
            out.push_str("\n  eval_results :");
            for (idx, val) in many.iter().enumerate() {
                let rendered = serde_json::to_string(val).unwrap_or_else(|_| val.to_string());
                let _ = write!(out, "\n    [{idx}] {rendered}");
            }
        }
    }
    out
}

/// Formats a [`ConsoleLogResponse`] for `sahasra hand console` / `sahasra console`.
pub fn format_console_logs(resp: &ConsoleLogResponse) -> String {
    let mut out = format!(
        "console logs for hand {} ({}/{} entries)",
        resp.hand_id,
        resp.entries.len(),
        resp.total_captured
    );
    if resp.entries.is_empty() {
        out.push_str("\nNo console entries captured.");
        return out;
    }
    for entry in &resp.entries {
        let level = entry.level.to_ascii_uppercase();
        let _ = write!(out, "\n  [{level}] {}", entry.text);
        match (entry.url.as_deref().filter(|u| !u.is_empty()), entry.line) {
            (Some(url), Some(line)) => {
                let _ = write!(out, " ({url}:{line})");
            }
            (Some(url), None) => {
                let _ = write!(out, " ({url})");
            }
            (None, _) => {}
        }
    }
    out
}

/// Formats a [`NetworkLogResponse`] for `sahasra hand network` / `sahasra network`.
pub fn format_network_logs(resp: &NetworkLogResponse) -> String {
    let mut out = format!(
        "network logs for hand {} ({}/{} entries)",
        resp.hand_id,
        resp.entries.len(),
        resp.total_captured
    );
    if resp.entries.is_empty() {
        out.push_str("\nNo network entries captured.");
        return out;
    }
    out.push_str("\nSTATUS  METHOD  TYPE         DURATION  URL");
    for entry in &resp.entries {
        let status = match entry.status {
            Some(code) => code.to_string(),
            None if entry.failed => "ERR".to_owned(),
            None => "-".to_owned(),
        };
        let resource_type = entry
            .resource_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("-");
        let duration = entry
            .duration_ms
            .map_or_else(|| "-".to_owned(), |ms| format!("{ms}ms"));
        let _ = write!(
            out,
            "\n{:<7} {:<7} {:<12} {:<9} {}",
            status, entry.method, resource_type, duration, entry.url
        );
        if entry.failed {
            match entry.error_text.as_deref().filter(|s| !s.is_empty()) {
                Some(err_text) => {
                    let _ = write!(out, " [FAILED: {err_text}]");
                }
                None => out.push_str(" [FAILED]"),
            }
        }
    }
    out
}

pub fn format_network_detail(resp: &NetworkDetailResponse) -> String {
    let entry = &resp.entry;
    let status = entry
        .status
        .map_or_else(|| "-".to_owned(), |code| code.to_string());
    let mut out = format!(
        "Network request {} on {}\n{} {} {}",
        entry.request_id, resp.hand_id, status, entry.method, entry.url
    );
    if let Some(mime_type) = &entry.mime_type {
        let _ = write!(out, "\nMIME type {mime_type}");
    }
    if let Some(duration_ms) = entry.duration_ms {
        let _ = write!(out, "\nDuration {duration_ms}ms");
    }
    for (label, headers) in [
        ("Request headers", &resp.request_headers),
        ("Response headers", &resp.response_headers),
    ] {
        if !headers.is_empty() {
            let _ = write!(out, "\n{label}");
            for (name, value) in headers {
                let _ = write!(out, "\n  {name}: {value}");
            }
        }
    }
    match &resp.body {
        NetworkBody::NotRequested => out.push_str("\nResponse body not requested"),
        NetworkBody::Unavailable { reason } => {
            let description = match reason {
                NetworkBodyUnavailable::CaptureIncomplete => "request is still in progress",
                NetworkBodyUnavailable::RequestFailed => "request failed",
                NetworkBodyUnavailable::UnsupportedResponse => {
                    "response is missing or is not supported text"
                }
                NetworkBodyUnavailable::TooLarge => "response exceeded the capture limit",
                NetworkBodyUnavailable::NotRetained => "browser did not retain the response",
            };
            let _ = write!(out, "\nResponse body unavailable ({description})");
        }
        NetworkBody::Text { text, truncated } => {
            out.push_str(if *truncated {
                "\nResponse body (truncated)\n"
            } else {
                "\nResponse body\n"
            });
            for ch in text.chars() {
                if ch.is_control() && !matches!(ch, '\n' | '\t') {
                    out.extend(ch.escape_default());
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out
}

/// Formats a [`ScreenshotResponse`] for `sahasra hand screenshot` / `sahasra screenshot`.
pub fn format_screenshot_response(resp: &ScreenshotResponse, out_path: Option<&Path>) -> String {
    if let Some(path) = out_path {
        return format!(
            "Saved screenshot to {} ({}x{}, {} bytes)",
            path.display(),
            resp.width,
            resp.height,
            resp.byte_len
        );
    }
    format!(
        "screenshot for hand {}\n  format    : {} ({})\n  size      : {}x{}\n  bytes     : {}\n  data_b64  : {} chars (pass --out <PATH> to write image file)",
        resp.hand_id,
        resp.format,
        resp.mime_type,
        resp.width,
        resp.height,
        resp.byte_len,
        resp.data_b64.len()
    )
}

/// Formats a [`PdfExportResponse`] for `sahasra hand pdf` / `sahasra pdf`.
pub fn format_pdf_response(resp: &PdfExportResponse, out_path: Option<&Path>) -> String {
    if let Some(path) = out_path {
        return format!("Saved PDF to {} ({} bytes)", path.display(), resp.byte_len);
    }
    format!(
        "pdf for hand {}\n  mime_type : {}\n  bytes     : {}\n  data_b64  : {} chars (pass --out <PATH> to write PDF file)",
        resp.hand_id,
        resp.mime_type,
        resp.byte_len,
        resp.data_b64.len()
    )
}

/// Formats a [`SwarmRunStatus`] for `sahasra swarm`.
pub fn format_swarm_status(status: &SwarmRunStatus) -> String {
    let mut out = format!(
        "swarm {}  total={}  completed={}  running={}  failed={}",
        status.swarm_id, status.total, status.completed, status.running, status.failed
    );
    for (idx, item) in status.results.iter().enumerate() {
        let hand_label = item
            .hand_id
            .as_ref()
            .map_or_else(|| "-".to_owned(), ToString::to_string);
        let _ = write!(
            out,
            "\n  [{}/{}] {} ({})  {:?}  {}ms",
            idx + 1,
            status.total.max(status.results.len()),
            item.task_id,
            hand_label,
            item.state,
            item.elapsed_ms
        );
        if let Some(url) = &item.url {
            let _ = write!(out, "  {url}");
        }
        if let Some(err) = &item.error {
            let _ = write!(out, "  error={err}");
        }
    }
    out
}

/// Formats a [`LicenseStatusResponse`] for `sahasra license status` and `license verify`.
pub fn format_license_status(status: &LicenseStatusResponse) -> String {
    let mut out = format!(
        "Sahasra License Status (offline verified)\n  edition           : {}\n  valid             : {}\n  seats             : {}",
        status.edition, status.valid, status.seats
    );
    if let Some(id) = &status.license_id {
        let _ = write!(out, "\n  license_id        : {id}");
    }
    if let Some(holder) = &status.holder {
        let _ = write!(out, "\n  holder            : {holder}");
    }
    if let Some(expires_at) = status.expires_at {
        let _ = write!(out, "\n  expires_at        : {expires_at}");
    }
    if let Some(cap) = status.major_version_cap {
        let _ = write!(out, "\n  major_version_cap : v{cap}.x");
    }
    if let Some(path) = &status.license_path {
        let _ = write!(out, "\n  source            : {path}");
    }
    let _ = write!(
        out,
        "\n  enabled_features  : {} enabled",
        status.enabled_features.len()
    );
    for feature in &status.enabled_features {
        let _ = write!(
            out,
            "\n    - {} ({})",
            feature.as_str(),
            feature.description()
        );
    }
    out
}

/// Formats a [`MigrateHandResponse`] for `sahasra hand migrate`.
pub fn format_migrate_response(resp: &MigrateHandResponse) -> String {
    let transition = match resp.from_mode {
        Some(from) => format!("{from} -> {}", resp.to_mode),
        None => format!("-> {}", resp.to_mode),
    };
    let mut out = format!(
        "migrated hand {} ({transition})\n  to_mode      : {}",
        resp.hand_id, resp.to_mode
    );
    if let Some(engine) = &resp.target_engine {
        let _ = write!(out, "\n  engine       : {engine}");
    }
    if let Some(from_engine) = resp.from_engine {
        let _ = write!(out, "\n  from_engine  : {from_engine}");
    }
    let _ = write!(
        out,
        "\n  cookies      : {}\n  storage_keys : {}",
        resp.migrated_cookies, resp.migrated_storage_keys
    );
    if let Some(hand) = &resp.hand {
        let _ = write!(
            out,
            "\n  state        : {}\n  rss          : {} MiB",
            hand.state, hand.rss_mb
        );
    }
    if !resp.warnings.is_empty() {
        out.push_str("\n  warnings     :");
        for warning in &resp.warnings {
            let _ = write!(out, "\n    - {warning}");
        }
    }
    out
}

fn effective_pending_gates(run: &DagRunSummary) -> Vec<&str> {
    if !run.pending_gates.is_empty() {
        return run.pending_gates.iter().map(String::as_str).collect();
    }
    let Some(arr) = run
        .state
        .get("pending_gates")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter().filter_map(serde_json::Value::as_str).collect()
}

/// Formats a single [`DagRunSummary`] for `sahasra dag run`, `status`, and `approve`.
pub fn format_dag_run(run: &DagRunSummary) -> String {
    let total = run.total_nodes.max(run.nodes.len());
    let workflow = if run.workflow_name.trim().is_empty() {
        "-"
    } else {
        run.workflow_name.as_str()
    };
    let state_label = run.state_label();
    let mut out = format!(
        "dag run {} (workflow: {workflow})\n  state    : {state_label}\n  progress : {}/{total} nodes",
        run.run_id, run.completed_nodes
    );

    let pending = effective_pending_gates(run);
    if !pending.is_empty() {
        let _ = write!(out, "\n  gates    : {}", pending.join(", "));
    }
    if !run.nodes.is_empty() {
        out.push_str("\n  nodes    :");
        for node in &run.nodes {
            let status = if node.status.is_empty() {
                "unknown"
            } else {
                node.status.as_str()
            };
            match &node.kind {
                Some(kind) if !kind.is_empty() => {
                    let _ = write!(out, "\n    - {} [{kind}] {status}", node.id);
                }
                _ => {
                    let _ = write!(out, "\n    - {} {status}", node.id);
                }
            }
            if let Some(err) = &node.error {
                let _ = write!(out, "  error={err}");
            }
        }
    }
    out
}

/// Formats a tabular list of [`DagRunSummary`] rows for `sahasra dag list`.
pub fn format_dag_runs_table(runs: &[DagRunSummary]) -> String {
    if runs.is_empty() {
        return "No DAG runs found.".to_owned();
    }
    let mut out =
        String::from("RUN_ID           WORKFLOW         STATE                NODES    GATES\n");
    for run in runs {
        let total = run.total_nodes.max(run.nodes.len());
        let workflow = if run.workflow_name.trim().is_empty() {
            "-"
        } else {
            run.workflow_name.as_str()
        };
        let progress = format!("{}/{total}", run.completed_nodes);
        let pending = effective_pending_gates(run);
        let gates = if pending.is_empty() {
            "-".to_owned()
        } else {
            pending.join(",")
        };
        let _ = writeln!(
            out,
            "{:<16} {:<16} {:<20} {:<8} {}",
            run.run_id,
            workflow,
            run.state_label(),
            progress,
            gates
        );
    }
    out.trim_end().to_owned()
}

/// Formats a single [`SyncGroupSummary`] for `sahasra sync create`.
pub fn format_sync_group(group: &SyncGroupSummary) -> String {
    let followers = if group.followers.is_empty() {
        "-".to_owned()
    } else {
        group.followers.join(", ")
    };
    let status = if group.active { "active" } else { "inactive" };
    format!(
        "sync group {} ({status})\n  leader    : {}\n  followers : {}\n  jitter_ms : {}",
        group.group_id, group.leader, followers, group.jitter_ms
    )
}

/// Formats a tabular list of [`SyncGroupSummary`] rows for `sahasra sync list`.
pub fn format_sync_groups_table(groups: &[SyncGroupSummary]) -> String {
    if groups.is_empty() {
        return "No sync groups found.".to_owned();
    }
    let mut out = String::from("GROUP_ID         LEADER   STATUS    JITTER   FOLLOWERS\n");
    for group in groups {
        let status = if group.active { "active" } else { "inactive" };
        let jitter = format!("{}ms", group.jitter_ms);
        let followers = if group.followers.is_empty() {
            "-".to_owned()
        } else {
            group.followers.join(",")
        };
        let _ = writeln!(
            out,
            "{:<16} {:<8} {:<9} {:<8} {}",
            group.group_id, group.leader, status, jitter, followers
        );
    }
    out.trim_end().to_owned()
}

/// Formats a [`SyncBroadcastResponse`] for `sahasra sync broadcast`.
pub fn format_sync_broadcast(resp: &SyncBroadcastResponse) -> String {
    format!(
        "broadcast seq {} to sync group {}\n  delivered : {}/{}\n  skipped   : {}\n  failed    : {}",
        resp.seq, resp.group_id, resp.delivered, resp.total_followers, resp.skipped, resp.failed
    )
}

/// Formats an [`ExecResult`] for `sahasra exec`.
///
/// For `dry_run == true`, renders a structured preview of the target enclave, command, arguments,
/// and injected environment variables. For real executions, renders captured stdout along with
/// stderr and timeout notices when present.
pub fn format_exec_result(result: &ExecResult) -> String {
    if result.dry_run {
        let full_cmd = if result.args.is_empty() {
            result.command.clone()
        } else {
            format!("{} {}", result.command, result.args.join(" "))
        };
        let mut out = format!("[dry-run] enclave={} command={full_cmd}", result.enclave);
        if let Some(wrapper) = &result.isolation_wrapper {
            let _ = write!(out, "\nwrapper: {wrapper}");
        }
        if !result.effective_command.is_empty() {
            let _ = write!(
                out,
                "\neffective_command: {}",
                result.effective_command.join(" ")
            );
        }
        if !result.env.is_empty() {
            out.push_str("\nenv:");
            for (key, value) in &result.env {
                let _ = write!(out, "\n  {key}={value}");
            }
        }
        return out;
    }

    let mut out = result.stdout.trim_end_matches('\n').to_owned();
    let stderr_trimmed = result.stderr.trim_end_matches('\n');
    if !stderr_trimmed.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(out, "[stderr]\n{stderr_trimmed}");
    }
    if result.timed_out {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(
            out,
            "timed out: command `{}` in enclave `{}` after {}ms (exit_code={})",
            result.command, result.enclave, result.elapsed_ms, result.exit_code
        );
    }
    out
}

/// Formats an [`EnvExportOutput`] for `sahasra env`.
///
/// Returns the raw shell script so `eval "$(sahasra env ...)"` works directly in shells.
pub fn format_env_export(export: &EnvExportOutput) -> String {
    export.script.clone()
}

const fn routing_mode_str(mode: RoutingMode) -> &'static str {
    match mode {
        RoutingMode::Direct => "direct",
        RoutingMode::Proxy => "proxy",
    }
}

const fn overflow_mode_str(mode: OverflowMode) -> &'static str {
    match mode {
        OverflowMode::LocalOnly => "local_only",
        OverflowMode::CloudOnPressure => "cloud_on_pressure",
        OverflowMode::CloudOnly => "cloud_only",
    }
}

const fn overflow_target_str(target: OverflowTarget) -> &'static str {
    match target {
        OverflowTarget::Local => "local",
        OverflowTarget::Cloud => "cloud",
    }
}

/// Formats an [`EngineMatrixReport`] for `sahasra engines`.
pub fn format_engine_matrix(report: &EngineMatrixReport) -> String {
    let mut out = format!(
        "Sahasra Engine Matrix ({}/{})\n  default_full : {}\n  default_eco  : {}",
        report.host_os, report.host_arch, report.default_full_engine, report.default_eco_engine,
    );
    if report.entries.is_empty() {
        out.push_str("\nNo engines reported.");
        return out;
    }
    out.push_str("\n\nENGINE           MODE   AVAILABLE  ORIGIN    TAKEOVER  COLD_START  LICENSE");
    for entry in &report.entries {
        let avail = if entry.available { "yes" } else { "no" };
        let origin = if entry.byob_agpl_external {
            "byob"
        } else if entry.built_in {
            "built-in"
        } else {
            "external"
        };
        let takeover = if entry.supports_zero_restart_takeover {
            "yes"
        } else {
            "no"
        };
        let _ = write!(
            out,
            "\n{:<16} {:<6} {:<10} {:<9} {:<9} {:<11} {}",
            entry.engine_id,
            entry.engine_mode,
            avail,
            origin,
            takeover,
            entry.cold_start_class,
            entry.license,
        );
        if let Some(path) = &entry.binary_path {
            let source = entry.discovery_source.as_deref().unwrap_or("discovered");
            let _ = write!(out, "\n  path ({source}): {}", path.display());
        }
        if !entry.notes.trim().is_empty() {
            let _ = write!(out, "\n  note: {}", entry.notes.trim());
        }
    }
    out
}

/// Formats an [`EnclaveIsolationReport`] for `sahasra enclave isolation`.
pub fn format_enclave_isolation(report: &EnclaveIsolationReport) -> String {
    let cap = &report.host_capabilities;
    let plan = &report.l3_plan;
    let mut out = format!(
        "enclave {} isolation ({})\n  host             : {}/{} (backend={})\n  kernel_ready     : {}\n  privileged_help  : {}\n  routing          : {}\n  strict_isolation : {}\n  loopback_proxy   : {}",
        report.enclave,
        report.isolation_level,
        cap.os,
        cap.arch,
        plan.backend,
        cap.kernel_enforcement_ready,
        cap.requires_privileged_helper,
        routing_mode_str(plan.routing_mode),
        plan.strict_isolation,
        plan.loopback_proxy_addr,
    );
    if let Some(userns) = cap.unprivileged_userns_available {
        let _ = write!(out, "\n  userns_available : {userns}");
    }
    if cap.nft_binary_available || cap.unshare_binary_available {
        let _ = write!(
            out,
            "\n  linux_tools      : nft={} unshare={}",
            cap.nft_binary_available, cap.unshare_binary_available
        );
    }
    if let Some(runtime) = &cap.container_runtime_available {
        let _ = write!(out, "\n  container_rt     : {runtime}");
    }
    if !plan.linux_nftables_table.is_empty() {
        let _ = write!(out, "\n  nftables_table   : {}", plan.linux_nftables_table);
    }
    if let Some(wfp) = &plan.windows_wfp_advisory {
        let _ = write!(out, "\n  windows_wfp      : {wfp}");
    }
    if !cap.advisory_notes.is_empty() {
        out.push_str("\n  advisory         :");
        for note in &cap.advisory_notes {
            let _ = write!(out, "\n    - {note}");
        }
    }
    if !report.preflight.items.is_empty() {
        let _ = write!(
            out,
            "\n  preflight ({}/{} routing={}):",
            report.preflight.os,
            report.preflight.arch,
            routing_mode_str(report.preflight.routing_mode),
        );
        for item in &report.preflight.items {
            let _ = write!(
                out,
                "\n    - [{}] {}: {}",
                item.status, item.id, item.message
            );
            if let Some(remediation) = &item.remediation {
                let _ = write!(out, " (remediation: {remediation})");
            }
        }
    }
    out
}

/// Formats an [`AuditExportResponse`] for `sahasra audit export`.
pub fn format_audit_export(resp: &AuditExportResponse) -> String {
    let head = resp.head_hash.as_deref().unwrap_or("-");
    let mut out = format!(
        "audit export (format={}, count={}, chain_valid={}, head_hash={head})",
        resp.format, resp.count, resp.chain_valid,
    );
    let body = resp.content.trim_end_matches('\n');
    if !body.is_empty() {
        out.push('\n');
        out.push_str(body);
    }
    out
}

/// Formats an [`ApiResponseResult`] for `sahasra api`.
pub fn format_api_response(resp: &ApiResponseResult) -> String {
    let mut out = format!(
        "{} {} -> HTTP {} ({}ms)\n  hand      : {}\n  enclave   : {}",
        resp.method, resp.url, resp.status_code, resp.latency_ms, resp.hand_id, resp.enclave,
    );
    if resp.truncated {
        out.push_str("\n  truncated : true");
    }
    if !resp.headers.is_empty() {
        out.push_str("\n  headers   :");
        for (key, value) in &resp.headers {
            let _ = write!(out, "\n    {key}: {value}");
        }
    }
    if let Some(pretty) = resp
        .body_json
        .as_ref()
        .and_then(|val| serde_json::to_string_pretty(val).ok())
    {
        let _ = write!(out, "\n\n{pretty}");
    } else if !resp.body_text.is_empty() {
        let _ = write!(out, "\n\n{}", resp.body_text.trim_end_matches('\n'));
    }
    out
}

/// Formats a [`DesktopActionResult`] for `sahasra desktop`.
pub fn format_desktop_action(resp: &DesktopActionResult) -> String {
    let status = if resp.ok { "ok" } else { "failed" };
    let mut out = format!(
        "desktop {} [{}] (hand={}, {}ms)",
        resp.action_kind, status, resp.hand_id, resp.latency_ms,
    );
    if !resp.summary.trim().is_empty() {
        let _ = write!(out, "\n  summary : {}", resp.summary.trim());
    }
    if !resp.windows.is_empty() {
        out.push_str("\n  windows :");
        for win in &resp.windows {
            let focused = if win.focused { " [focused]" } else { "" };
            let _ = write!(
                out,
                "\n    - {} ({}) \"{}\" ({},{} {}x{}){focused}",
                win.window_id,
                win.app_name,
                win.title,
                win.bounds.x,
                win.bounds.y,
                win.bounds.width,
                win.bounds.height,
            );
        }
    }
    if !resp.data.is_null()
        && let Ok(pretty) = serde_json::to_string_pretty(&resp.data)
    {
        let _ = write!(out, "\n  data    :\n{pretty}");
    }
    out
}

/// Formats a [`LicenseVerifyResponse`] for `sahasra license verify`.
pub fn format_license_verify(resp: &LicenseVerifyResponse) -> String {
    let mut out = format!(
        "Sahasra License Verification\n  valid            : {}",
        resp.valid,
    );
    if let Some(edition) = resp.edition {
        let _ = write!(out, "\n  edition          : {edition}");
    }
    if let Some(id) = &resp.license_id {
        let _ = write!(out, "\n  license_id       : {id}");
    }
    if let Some(holder) = &resp.holder {
        let _ = write!(out, "\n  holder           : {holder}");
    }
    if let Some(seats) = resp.seats {
        let _ = write!(out, "\n  seats            : {seats}");
    }
    if let Some(expires_at) = &resp.expires_at {
        let _ = write!(out, "\n  expires_at       : {expires_at}");
    }
    if let Some(err) = &resp.error {
        let _ = write!(out, "\n  error            : {err}");
    }
    if !resp.enabled_features.is_empty() {
        let _ = write!(
            out,
            "\n  enabled_features : {} enabled",
            resp.enabled_features.len()
        );
        for feature in &resp.enabled_features {
            let _ = write!(
                out,
                "\n    - {} ({})",
                feature.as_str(),
                feature.description()
            );
        }
    }
    out
}

/// Formats an [`IssuedDevLicense`] for `sahasra license issue-dev`.
pub fn format_issued_dev_license(issued: &IssuedDevLicense) -> String {
    let mut out = format!(
        "Issued offline dev license\n  edition            : {}\n  license_id         : {}\n  key_id             : {}\n  holder             : {}\n  seats              : {}\n  issued_at          : {}\n  expires_at         : {}\n  verifying_key_b64  : {}\n  license_key        : {}",
        issued.edition,
        issued.license_id,
        issued.key_id,
        issued.holder,
        issued.seats,
        issued.issued_at.to_rfc3339(),
        issued.expires_at.to_rfc3339(),
        issued.verifying_key_b64,
        issued.license_key,
    );
    if let Some(path) = &issued.output_path {
        let _ = write!(out, "\n  output_path        : {path}");
    }
    if let Some(pub_path) = &issued.verifying_key_path {
        let _ = write!(out, "\n  verifying_key_path : {pub_path}");
    }
    out
}

/// Formats an [`RbacStatusResponse`] for `sahasra rbac status`.
pub fn format_rbac_status(status: &RbacStatusResponse) -> String {
    let roles = if status.current_roles.is_empty() {
        "-".to_owned()
    } else {
        status.current_roles.join(", ")
    };
    format!(
        "Sahasra RBAC Status\n  enabled           : {}\n  mode              : {}\n  token_count       : {}\n  current_principal : {}\n  current_roles     : {roles}",
        status.enabled, status.mode, status.token_count, status.current_principal,
    )
}

/// Formats a [`MintTokenResponse`] for `sahasra rbac mint`.
pub fn format_minted_token(minted: &MintTokenResponse) -> String {
    let mut out = format!(
        "Minted RBAC API token {}\n  principal  : {}\n  role       : {}\n  created_at : {}",
        minted.token_id, minted.principal, minted.role, minted.created_at,
    );
    if let Some(expires_at) = &minted.expires_at {
        let _ = write!(out, "\n  expires_at : {expires_at}");
    }
    let _ = write!(out, "\n  token      : {}", minted.token);
    out
}

/// Formats a [`RevokeTokenResponse`] for `sahasra rbac revoke`.
pub fn format_revoked_token(resp: &RevokeTokenResponse) -> String {
    if resp.revoked {
        format!("Revoked RBAC API token {}", resp.token_id)
    } else {
        format!(
            "RBAC API token {} was not active or not found",
            resp.token_id
        )
    }
}

/// Formats a [`FleetSnapshot`] for `sahasra fleet list`.
pub fn format_fleet_snapshot(snap: &FleetSnapshot) -> String {
    let mut out = format!(
        "Sahasra Cloud Fleet (mode={}, nodes={}/{} healthy, hands={}, ram={}/{} MiB)",
        overflow_mode_str(snap.overflow_mode),
        snap.healthy_nodes,
        snap.total_nodes,
        snap.total_active_hands,
        snap.used_ram_mb,
        snap.total_ram_mb,
    );
    if snap.nodes.is_empty() {
        out.push_str("\nNo fleet nodes registered.");
        return out;
    }
    out.push_str(
        "\n\nNODE_ID          REGION        HEALTH    HANDS     RAM (MiB)        ENDPOINT",
    );
    for node in &snap.nodes {
        let hands_col = format!("{}/{}", node.active_hands, node.max_hands);
        let ram_col = format!("{}/{}", node.used_ram_mb, node.total_ram_mb);
        let _ = write!(
            out,
            "\n{:<16} {:<13} {:<9} {:<9} {:<16} {}",
            node.node_id, node.region, node.health, hands_col, ram_col, node.endpoint_url,
        );
    }
    out
}

/// Formats a single [`CloudNodeSpec`] for `sahasra fleet add`.
pub fn format_cloud_node(action_label: &str, node: &CloudNodeSpec) -> String {
    let engines = if node.supported_engines.is_empty() {
        "-".to_owned()
    } else {
        node.supported_engines
            .iter()
            .copied()
            .map(BrowserEngine::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = format!(
        "{action_label} fleet node {}\n  region    : {}\n  endpoint  : {}\n  health    : {}\n  hands     : {}/{}\n  ram       : {}/{} MiB\n  engines   : {engines}\n  heartbeat : {}",
        node.node_id,
        node.region,
        node.endpoint_url,
        node.health,
        node.active_hands,
        node.max_hands,
        node.used_ram_mb,
        node.total_ram_mb,
        node.last_heartbeat_at.to_rfc3339(),
    );
    if !node.labels.is_empty() {
        let labels = node
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = write!(out, "\n  labels    : {labels}");
    }
    out
}

/// Formats a [`RemoveFleetNodeResponse`] for `sahasra fleet remove`.
pub fn format_fleet_remove(resp: &RemoveFleetNodeResponse) -> String {
    if resp.removed {
        format!("removed fleet node {}", resp.node_id)
    } else {
        format!("fleet node {} was not registered", resp.node_id)
    }
}

/// Formats a [`FleetPlacementDecision`] for `sahasra fleet plan`.
pub fn format_fleet_placement(decision: &FleetPlacementDecision) -> String {
    let mut out = format!(
        "Fleet placement decision\n  target   : {}",
        overflow_target_str(decision.target),
    );
    if let Some(node_id) = &decision.selected_node_id {
        let _ = write!(out, "\n  node_id  : {node_id}");
    }
    if let Some(endpoint) = &decision.selected_endpoint {
        let _ = write!(out, "\n  endpoint : {endpoint}");
    }
    let _ = write!(out, "\n  reason   : {}", decision.reason);
    out
}

/// Formats a scheduled watch-and-order task summary for human inspection.
pub fn format_schedule_task(task: &ScheduleTaskSummaryDto) -> String {
    let mut out = format!(
        "Schedule {} ({})\n  state     : {}\n  enclave   : {}\n  url       : {}\n  attempts  : {}",
        task.schedule_id, task.name, task.state, task.enclave, task.url, task.attempts
    );
    if let Some(profile) = &task.execution_profile {
        let _ = write!(out, "\n  profile   : {profile}");
    }
    if let Some(secs) = task.countdown_secs {
        let _ = write!(out, "\n  countdown : {secs}s");
    }
    if let Some(offset_ms) = task.clock_offset_ms {
        let _ = write!(out, "\n  clock_off : {offset_ms}ms");
    }
    if let Some(rtt_ms) = task.probe_rtt_ms {
        let _ = write!(out, "\n  probe_rtt : {rtt_ms}ms");
    }
    if let Some(dispatch_ms) = task.trigger_dispatch_latency_ms {
        let _ = write!(out, "\n  dispatch  : {dispatch_ms}ms");
    }
    if let Some(hand_id) = &task.hand_id {
        let _ = write!(out, "\n  hand_id   : {hand_id}");
    }
    if let Some(token) = &task.takeover_token {
        let _ = write!(out, "\n  takeover  : {token}");
    }
    if let Some(order_id) = &task.order_id {
        let _ = write!(out, "\n  order_id  : {order_id}");
    }
    if let Some(checkout_url) = &task.checkout_url {
        let _ = write!(out, "\n  checkout  : {checkout_url}");
    }
    if let Some(persisted) = task.persisted {
        let _ = write!(out, "\n  persisted : {persisted}");
    }
    if let Some(msg) = &task.last_message {
        let _ = write!(out, "\n  message   : {msg}");
    }
    if let Some(err) = &task.error {
        let _ = write!(out, "\n  error     : {err}");
    }
    out
}

/// Formats a list of scheduled watch-and-order tasks as a compact table.
pub fn format_schedule_list(tasks: &[ScheduleTaskSummaryDto]) -> String {
    if tasks.is_empty() {
        return "No active schedules.".to_owned();
    }
    let mut out = format!("Schedules ({}):", tasks.len());
    for task in tasks {
        let hand = task.hand_id.as_deref().unwrap_or("-");
        let _ = write!(
            out,
            "\n  {}  [{}]  {}  hand={}  attempts={}",
            task.schedule_id, task.state, task.name, hand, task.attempts
        );
        if let Some(profile) = &task.execution_profile {
            let _ = write!(out, "  profile={profile}");
        }
        if let Some(order_id) = &task.order_id {
            let _ = write!(out, "  order_id={order_id}");
        }
        let _ = write!(out, "  {}", task.url);
    }
    out
}

/// Formats a `DELETE /v1/schedules/{id}` cancellation response.
pub fn format_schedule_cancel(resp: &CancelScheduleResponseDto) -> String {
    if resp.cancelled {
        format!("cancelled schedule {}", resp.schedule_id)
    } else {
        format!("schedule {} was not active", resp.schedule_id)
    }
}

/// Formats an [`OtaStatusResponse`] for `sahasra update status`.
pub fn format_ota_status(status: &OtaStatusResponse) -> String {
    let mut out = format!(
        "Sahasra OTA Update Status\n  current_version    : {}\n  channel            : {}\n  state              : {}\n  signature_verified : {}\n  busy_sessions      : {}\n  deferred_apply     : {}\n  rollback_available : {}\n  hot_reloads_count  : {}",
        status.current_version,
        status.channel,
        status.state,
        status.signature_verified,
        status.busy_sessions,
        status.deferred_apply,
        status.rollback_available,
        status.hot_reloads_count,
    );
    if let Some(ver) = &status.available_version {
        let _ = write!(out, "\n  available_version  : {ver}");
    }
    if let Some(ver) = &status.staged_version {
        let _ = write!(out, "\n  staged_version     : {ver}");
    }
    if let Some(path) = &status.staged_path {
        let _ = write!(out, "\n  staged_path        : {path}");
    }
    if let Some(sha) = &status.staged_sha256 {
        let _ = write!(out, "\n  staged_sha256      : {sha}");
    }
    if let Some(reason) = &status.busy_reason {
        let _ = write!(out, "\n  busy_reason        : {reason}");
    }
    if let Some(prev) = &status.previous_binary_path {
        let _ = write!(out, "\n  previous_binary    : {prev}");
    }
    if let Some(checked) = &status.last_checked_at {
        let _ = write!(out, "\n  last_checked_at    : {checked}");
    }
    if let Some(err) = &status.last_error {
        let _ = write!(out, "\n  last_error         : {err}");
    }
    if let Some(recovery) = &status.last_recovery {
        let _ = write!(
            out,
            "\n  last_recovery      : recovered={} ({} -> {}, hands_restored={}, hands_failed={}, schedules_restored={}, at={})",
            recovery.recovered,
            recovery.from_version,
            recovery.to_version,
            recovery.hands_restored,
            recovery.hands_failed,
            recovery.schedules_restored,
            recovery.recovered_at,
        );
    }
    out
}

/// Formats an [`OtaAutoPolicy`] for `sahasra update policy`.
pub fn format_ota_policy(policy: &OtaAutoPolicy) -> String {
    let mut out = format!(
        "Sahasra Auto-OTA Policy\n  enabled                   : {}\n  check_interval_secs       : {}\n  auto_stage                : {}\n  auto_apply_when_idle      : {}\n  channel                   : {}\n  require_ed25519_signature : {}",
        policy.enabled,
        policy.check_interval_secs,
        policy.auto_stage,
        policy.auto_apply_when_idle,
        policy.channel,
        policy.require_ed25519_signature,
    );
    if let Some(url) = &policy.manifest_url {
        let _ = write!(out, "\n  manifest_url              : {url}");
    }
    out
}

/// Formats an [`OtaCheckResponse`] for `sahasra update check`.
pub fn format_ota_check(resp: &OtaCheckResponse) -> String {
    let mut out = format!(
        "Sahasra OTA Update Check ({})\n  current_version  : {}\n  channel          : {}\n  update_available : {}",
        resp.status, resp.current_version, resp.channel, resp.update_available,
    );
    if let Some(latest) = &resp.latest_version {
        let _ = write!(out, "\n  latest_version   : {latest}");
    }
    if let Some(published) = &resp.published_at {
        let _ = write!(out, "\n  published_at     : {published}");
    }
    if let Some(url) = &resp.artifact_url {
        let _ = write!(out, "\n  artifact_url     : {url}");
    }
    if let Some(sha) = &resp.sha256 {
        let _ = write!(out, "\n  sha256           : {sha}");
    }
    if let Some(sig) = &resp.signature_b64 {
        let _ = write!(out, "\n  signature_b64    : {sig}");
    }
    if let Some(notes) = &resp.release_notes
        && !notes.trim().is_empty()
    {
        let _ = write!(out, "\n  release_notes    : {}", notes.trim());
    }
    out
}

/// Formats an [`OtaStageResponse`] for `sahasra update stage`.
pub fn format_ota_stage(resp: &OtaStageResponse) -> String {
    format!(
        "Staged Sahasra OTA update {} ({})\n  staged_path        : {}\n  sha256             : {}\n  bytes_written      : {}\n  signature_verified : {}",
        resp.staged_version,
        resp.status,
        resp.staged_path,
        resp.sha256,
        resp.bytes_written,
        resp.signature_verified,
    )
}

/// Formats an [`OtaApplyResponse`] for `sahasra update apply`.
pub fn format_ota_apply(resp: &OtaApplyResponse) -> String {
    let mut out = format!(
        "Sahasra OTA Update Apply ({})\n  applied        : {}\n  deferred       : {}\n  dry_run        : {}\n  active_version : {}\n  busy_sessions  : {}",
        resp.status,
        resp.applied,
        resp.deferred,
        resp.dry_run,
        resp.active_version,
        resp.busy_sessions,
    );
    if let Some(target) = &resp.target_version {
        let _ = write!(out, "\n  target_version : {target}");
    }
    if let Some(reason) = &resp.busy_reason {
        let _ = write!(out, "\n  busy_reason    : {reason}");
    }
    if let Some(checkpoint) = &resp.checkpoint_path {
        let _ = write!(out, "\n  checkpoint     : {checkpoint}");
    }
    if let Some(backup) = &resp.backup_path {
        let _ = write!(out, "\n  backup_path    : {backup}");
    }
    out
}

/// Formats an [`OtaRollbackResponse`] for `sahasra update rollback`.
pub fn format_ota_rollback(resp: &OtaRollbackResponse) -> String {
    let mut out = format!(
        "Sahasra OTA Rollback ({})\n  rolled_back      : {}",
        resp.status, resp.rolled_back,
    );
    if let Some(ver) = &resp.restored_version {
        let _ = write!(out, "\n  restored_version : {ver}");
    }
    if let Some(backup) = &resp.backup_path {
        let _ = write!(out, "\n  backup_path      : {backup}");
    }
    out
}

/// Formats a [`ConfigReloadResponse`] for `sahasra reload`.
pub fn format_config_reload(resp: &ConfigReloadResponse) -> String {
    format!(
        "Sahasra Hot-Reload (reloaded={})\n  max_ram_mb             : {} MiB\n  max_concurrent_hands   : {}\n  enclaves_loaded        : {}\n  scripts_loaded         : {}\n  active_hands_preserved : {}\n  reload_count           : {}\n  reloaded_at            : {}",
        resp.reloaded,
        resp.max_ram_mb,
        resp.max_concurrent_hands,
        resp.enclaves_loaded,
        resp.scripts_loaded,
        resp.active_hands_preserved,
        resp.reload_count,
        resp.reloaded_at,
    )
}

/// Formats a tabular list of [`ScriptSummary`] entries for `sahasra script list`.
pub fn format_scripts_table(scripts: &[ScriptSummary]) -> String {
    if scripts.is_empty() {
        return "No scripts registered.".to_owned();
    }
    let mut out = String::from(
        "NAME                 KIND               SOURCE    HOT   TAGS              DESCRIPTION\n",
    );
    for script in scripts {
        let hot = if script.hot_reloaded { "yes" } else { "no" };
        let tags = if script.tags.is_empty() {
            "-".to_owned()
        } else {
            script.tags.join(",")
        };
        let _ = writeln!(
            out,
            "{:<20} {:<18} {:<9} {:<5} {:<17} {}",
            script.name, script.kind, script.source, hot, tags, script.description
        );
    }
    out.trim_end().to_owned()
}

/// Formats a single [`ScriptRecord`] for `sahasra script get` and `sahasra script save`.
pub fn format_script_record(record: &ScriptRecord) -> String {
    let mut out = format!(
        "Script {} ({})\n  source      : {}\n  updated_at  : {}",
        record.name, record.kind, record.source, record.updated_at,
    );
    if !record.description.trim().is_empty() {
        let _ = write!(out, "\n  description : {}", record.description.trim());
    }
    if let Some(path) = &record.path {
        let _ = write!(out, "\n  path        : {path}");
    }
    if !record.tags.is_empty() {
        let _ = write!(out, "\n  tags        : {}", record.tags.join(", "));
    }
    if let Some(pipeline) = &record.pipeline
        && let Ok(pretty) = serde_json::to_string_pretty(pipeline)
    {
        let _ = write!(out, "\n  pipeline    :\n{pretty}");
    }
    if let Some(content) = &record.content {
        let trimmed = content.trim_end_matches('\n');
        if !trimmed.is_empty() {
            let _ = write!(out, "\n  content     :\n{trimmed}");
        }
    }
    out
}

/// Formats a [`DeleteScriptResponse`] for `sahasra script delete`.
pub fn format_script_delete(resp: &DeleteScriptResponse) -> String {
    if resp.deleted {
        format!("deleted script {}", resp.name)
    } else {
        format!("script {} was not found", resp.name)
    }
}

/// Formats a [`ScriptRunResult`] for `sahasra script run`.
pub fn format_script_run(result: &ScriptRunResult) -> String {
    let status = if result.ok { "ok" } else { "failed" };
    let script_label = result
        .script_name
        .as_deref()
        .map_or_else(String::new, |name| format!(" script={name}"));
    let handoff = if result.handoff_action.trim().is_empty() {
        "none"
    } else {
        result.handoff_action.as_str()
    };
    let mut out = format!(
        "Script run {} [{status}] (kind={}, enclave={},{} total={}ms)\n  browser_launched : {}\n  handoff_action   : {handoff}",
        result.run_id,
        result.kind,
        result.enclave,
        script_label,
        result.total_latency_ms,
        result.browser_launched,
    );
    if let Some(hand_id) = &result.hand_id {
        let _ = write!(out, "\n  hand_id          : {hand_id}");
    }
    if let Some(token) = &result.takeover_token {
        let _ = write!(out, "\n  takeover_token   : {token}");
    }
    if let Some(order_id) = &result.order_id {
        let _ = write!(out, "\n  order_id         : {order_id}");
    }
    if let Some(checkout_url) = &result.checkout_url {
        let _ = write!(out, "\n  checkout_url     : {checkout_url}");
    }
    if let Some(code) = result.exit_code {
        let _ = write!(out, "\n  exit_code        : {code}");
    }
    if !result.extracted_vars.is_empty() {
        let pairs = result
            .extracted_vars
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = write!(out, "\n  extracted_vars   : {pairs}");
    }
    if !result.steps.is_empty() {
        out.push_str("\n  steps            :");
        for (idx, step) in result.steps.iter().enumerate() {
            let status_part = step
                .status_code
                .map_or_else(String::new, |code| format!(" -> HTTP {code}"));
            let _ = write!(
                out,
                "\n    [{}] {} {} {}{} ({}ms)",
                idx + 1,
                step.name,
                step.method,
                step.url,
                status_part,
                step.latency_ms,
            );
            if !step.extracted_keys.is_empty() {
                let _ = write!(out, " extracted=[{}]", step.extracted_keys.join(", "));
            }
            if let Some(err) = &step.error {
                let _ = write!(out, " error={err}");
            }
        }
    }
    if let Some(stdout) = &result.stdout {
        let trimmed = stdout.trim_end_matches('\n');
        if !trimmed.is_empty() {
            let _ = write!(out, "\n  stdout           :\n{trimmed}");
        }
    }
    if let Some(stderr) = &result.stderr {
        let trimmed = stderr.trim_end_matches('\n');
        if !trimmed.is_empty() {
            let _ = write!(out, "\n  stderr           :\n{trimmed}");
        }
    }
    if let Some(err) = &result.error {
        let _ = write!(out, "\n  error            : {err}");
    }
    out
}

/// Formats a [`ScriptRecordingStatus`] for `sahasra script record start` and `status`.
pub fn format_script_recording_status(status: &ScriptRecordingStatus) -> String {
    let state = if status.recording {
        "recording"
    } else {
        "idle"
    };
    let hosts = if status.include_hosts.is_empty() {
        "(all hosts)".to_owned()
    } else {
        status.include_hosts.join(", ")
    };
    let mut out = format!(
        "Script recorder for hand {} [{state}]\n  recording            : {}",
        status.hand_id, status.recording,
    );
    if let Some(started_at) = status
        .started_at
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let _ = write!(out, "\n  started_at           : {started_at}");
    }
    let _ = write!(
        out,
        "\n  captured_count       : {}\n  ignored_static_count : {}\n  ignore_static_assets : {}\n  max_entries          : {}\n  include_hosts        : {hosts}",
        status.captured_count,
        status.ignored_static_count,
        status.ignore_static_assets,
        status.max_entries,
    );
    if status.captured_requests.is_empty() {
        out.push_str("\n  captured_requests    : (none)");
        return out;
    }

    out.push_str("\n\nSEQ   METHOD  STATUS  TYPE        DURATION  CONTENT_TYPE             URL");
    for item in &status.captured_requests {
        let status_str = item
            .status
            .map_or_else(|| "-".to_owned(), |code| code.to_string());
        let res_type = item.resource_type.as_deref().unwrap_or("-");
        let duration_str = item
            .duration_ms
            .map_or_else(|| "-".to_owned(), |ms| format!("{ms}ms"));
        let content_type = item.content_type.as_deref().unwrap_or("-");
        let _ = write!(
            out,
            "\n{:<5} {:<7} {:<7} {:<11} {:<9} {:<24} {}",
            item.seq, item.method, status_str, res_type, duration_str, content_type, item.url,
        );
    }
    out
}

/// Formats a [`StopScriptRecordingResponse`] for `sahasra script record stop`.
///
/// When `written_path` is provided (from `--out <PATH>`), reports the written TOML file path;
/// otherwise renders a concise preview of `pipeline_toml`.
pub fn format_script_recording_stop(
    resp: &StopScriptRecordingResponse,
    written_path: Option<&Path>,
) -> String {
    const PREVIEW_MAX_LINES: usize = 24;

    let enclave = if resp.enclave.trim().is_empty() {
        "default"
    } else {
        resp.enclave.as_str()
    };
    let extracted = if resp.extracted_variables.is_empty() {
        "(none)".to_owned()
    } else {
        resp.extracted_variables.join(", ")
    };
    let mut out = format!(
        "Stopped script recording for hand {} (enclave={enclave})\n  captured_count         : {}\n  synthesized_steps      : {}\n  extracted_variables    : {extracted}\n  cookies_captured       : {}\n  cookies_saved_to_vault : {}",
        resp.hand_id,
        resp.captured_count,
        resp.synthesized_steps,
        resp.cookies_captured,
        resp.cookies_saved_to_vault,
    );
    if let Some(vault_key) = resp
        .vault_session_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let _ = write!(out, "\n  vault_session_key      : {vault_key}");
    }
    if let Some(saved_name) = resp
        .saved_script_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let _ = write!(out, "\n  saved_script_name      : {saved_name}");
    }
    if let Some(path) = written_path {
        let _ = write!(out, "\n  written_toml           : {}", path.display());
    } else {
        let trimmed_toml = resp.pipeline_toml.trim_end_matches('\n');
        if !trimmed_toml.is_empty() {
            let lines: Vec<&str> = trimmed_toml.lines().collect();
            out.push_str("\n  pipeline_toml          :\n");
            let shown = lines.len().min(PREVIEW_MAX_LINES);
            out.push_str(&lines[..shown].join("\n"));
            if lines.len() > PREVIEW_MAX_LINES {
                let remaining = lines.len() - PREVIEW_MAX_LINES;
                let _ = write!(
                    out,
                    "\n  ... ({remaining} more line(s); pass --out <PATH.toml> to save full TOML)"
                );
            }
        }
    }
    if !resp.warnings.is_empty() {
        out.push_str("\n  warnings               :");
        for warning in &resp.warnings {
            let _ = write!(out, "\n    - {warning}");
        }
    }
    out
}

/// Formats an uptime duration in seconds as `XdYhZm`, `XhYm`, or `XmYs`.
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem_secs = secs % 60;
    if days > 0 {
        format!("{days}d{hours:02}h{mins:02}m")
    } else if hours > 0 {
        format!("{hours:02}h{mins:02}m")
    } else if mins > 0 {
        format!("{mins:02}m{rem_secs:02}s")
    } else {
        format!("{rem_secs}s")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use chrono::Utc;
    use sahasra_core::{
        CloudNodeHealth, CommercialFeature, Edition, EngineMode, EntitlementGate, IsolationLevel,
        RbacRole,
    };

    use super::*;
    use crate::client::{
        ApiHttpMethod, DagNodeSummary, DesktopRect, DesktopWindowInfo, EngineMatrixEntry,
        HotUpgradeRecoveryReport, L3CapabilityProbeDto, L3IsolationPlanDto, OtaChannelDto,
        PreflightCheckItemDto, PreflightCheckReportDto, ScriptKindDto, ScriptStepResult,
    };
    use crate::enclave_exec::ShellKind;

    #[test]
    fn formats_uptime_and_json_envelopes_consistently() {
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(125), "02m05s");
        assert_eq!(format_uptime(3_660), "01h01m");
        assert_eq!(format_uptime(90_060), "1d01h01m");

        let status = EntitlementGate::community().status(None);
        let human = format_license_status(&status);
        assert!(human.contains("Community"));
        assert!(human.contains("5 enabled"));

        let json_cfg = OutputConfig {
            json: true,
            quiet: false,
            color: false,
        };
        let encoded = format_success(json_cfg, &status, format_license_status);
        let parsed: ApiEnvelope<LicenseStatusResponse> = serde_json::from_str(&encoded).unwrap();
        assert!(parsed.ok);
        assert_eq!(parsed.data.unwrap().edition, Edition::Community);

        let err = CliError::usage("INVALID_CONFIG", "bad argument", Some("fix it".to_owned()));
        let err_json = format_error(json_cfg, &err);
        let val: serde_json::Value = serde_json::from_str(&err_json).unwrap();
        assert_eq!(val["ok"], false);
        assert_eq!(val["error"]["code"], "INVALID_CONFIG");
    }

    #[test]
    fn formats_health_driver_and_act_eval_results() {
        let base_health = HealthResponse {
            status: "ok".to_owned(),
            version: "1.3.0".to_owned(),
            pid: 4242,
            uptime_secs: 65,
            edition: Edition::Community,
            active_hands: 1,
            total_rss_mb: 256,
            max_ram_mb: 2048,
            socket_path: "/tmp/sahasrad.sock".to_owned(),
            driver: None,
        };
        let without_driver = format_health(&base_health);
        assert!(!without_driver.contains("driver     :"));

        let mut chromium_health = base_health.clone();
        chromium_health.driver = Some("chromium".to_owned());
        let rendered_chromium = format_health(&chromium_health);
        assert!(rendered_chromium.contains("\n  driver     : chromium\n"));
        assert!(!rendered_chromium.contains("NO REAL BROWSER"));

        let mut simulated_health = base_health;
        simulated_health.driver = Some("simulated".to_owned());
        let rendered_simulated = format_health(&simulated_health);
        assert!(
            rendered_simulated
                .contains("\n  driver     : simulated (NO REAL BROWSER — testing only)\n")
        );

        let no_eval = ActResponse {
            hand_id: sahasra_core::HandId::new("h1"),
            applied: 1,
            url: "https://example.com".to_owned(),
            snapshot_rev: 2,
            eval_results: Vec::new(),
        };
        let rendered_no_eval = format_act_response(&no_eval);
        assert!(!rendered_no_eval.contains("eval_result"));

        let single_eval = ActResponse {
            hand_id: sahasra_core::HandId::new("h1"),
            applied: 1,
            url: "https://example.com".to_owned(),
            snapshot_rev: 3,
            eval_results: vec![serde_json::json!({"title": "Example Domain", "links": 1})],
        };
        let rendered_single = format_act_response(&single_eval);
        assert!(
            rendered_single
                .contains("\n  eval_result  : {\"links\":1,\"title\":\"Example Domain\"}")
                || rendered_single
                    .contains("\n  eval_result  : {\"title\":\"Example Domain\",\"links\":1}")
        );

        let multi_eval = ActResponse {
            hand_id: sahasra_core::HandId::new("h1"),
            applied: 2,
            url: "https://example.com".to_owned(),
            snapshot_rev: 4,
            eval_results: vec![serde_json::json!("Example Domain"), serde_json::json!(42)],
        };
        let rendered_multi = format_act_response(&multi_eval);
        assert!(
            rendered_multi.contains("\n  eval_results :\n    [0] \"Example Domain\"\n    [1] 42")
        );
    }

    #[test]
    fn formats_migrate_and_dag_outputs() {
        let migrate = MigrateHandResponse {
            hand_id: "h1".to_owned(),
            from_mode: Some(EngineMode::Full),
            to_mode: EngineMode::Eco,
            from_engine: Some(BrowserEngine::Chromium),
            to_engine: Some(BrowserEngine::Obscura),
            target_engine: Some("obscura".to_owned()),
            url_preserved: None,
            migrated_cookies: 7,
            migrated_storage_keys: 3,
            warnings: vec!["canvas state cleared".to_owned()],
            hand: None,
        };
        let rendered_mig = format_migrate_response(&migrate);
        assert!(rendered_mig.contains("migrated hand h1 (full -> eco)"));
        assert!(rendered_mig.contains("engine       : obscura"));
        assert!(rendered_mig.contains("from_engine  : chromium"));
        assert!(rendered_mig.contains("cookies      : 7"));
        assert!(rendered_mig.contains("storage_keys : 3"));
        assert!(rendered_mig.contains("canvas state cleared"));

        let dag = DagRunSummary {
            run_id: "dag-01".to_owned(),
            workflow_name: "deploy".to_owned(),
            state: serde_json::json!({"state": "paused_for_approval", "pending_gates": ["gate-1"]}),
            enclaves: Vec::new(),
            pending_gates: vec!["gate-1".to_owned()],
            completed_nodes: 1,
            total_nodes: 3,
            nodes: vec![
                DagNodeSummary {
                    id: "fetch".to_owned(),
                    status: "succeeded".to_owned(),
                    kind: Some("browser".to_owned()),
                    error: None,
                },
                DagNodeSummary {
                    id: "gate-1".to_owned(),
                    status: "waiting_approval".to_owned(),
                    kind: Some("approval_gate".to_owned()),
                    error: None,
                },
            ],
        };
        let rendered_dag = format_dag_run(&dag);
        assert!(rendered_dag.contains("dag run dag-01 (workflow: deploy)"));
        assert!(rendered_dag.contains("state    : paused_for_approval"));
        assert!(rendered_dag.contains("progress : 1/3 nodes"));
        assert!(rendered_dag.contains("gates    : gate-1"));
        assert!(rendered_dag.contains("fetch [browser] succeeded"));

        assert_eq!(format_dag_runs_table(&[]), "No DAG runs found.");
        let table = format_dag_runs_table(&[dag]);
        assert!(table.contains("RUN_ID"));
        assert!(table.contains("dag-01"));
        assert!(table.contains("paused_for_approval"));
        assert!(table.contains("1/3"));
    }

    #[test]
    fn formats_sync_exec_and_env_outputs() {
        let group = SyncGroupSummary {
            group_id: "grp-1".to_owned(),
            leader: "h1".to_owned(),
            followers: vec!["h2".to_owned(), "h3".to_owned()],
            jitter_ms: 85,
            active: true,
        };
        let rendered_group = format_sync_group(&group);
        assert!(rendered_group.contains("sync group grp-1 (active)"));
        assert!(rendered_group.contains("leader    : h1"));
        assert!(rendered_group.contains("h2, h3"));

        assert_eq!(format_sync_groups_table(&[]), "No sync groups found.");
        let groups_table = format_sync_groups_table(&[group]);
        assert!(groups_table.contains("GROUP_ID"));
        assert!(groups_table.contains("grp-1"));
        assert!(groups_table.contains("85ms"));

        let bc = SyncBroadcastResponse {
            group_id: "grp-1".to_owned(),
            seq: 4,
            delivered: 2,
            skipped: 0,
            failed: 0,
            total_followers: 2,
        };
        let rendered_bc = format_sync_broadcast(&bc);
        assert!(rendered_bc.contains("broadcast seq 4 to sync group grp-1"));
        assert!(rendered_bc.contains("delivered : 2/2"));

        let mut env = BTreeMap::new();
        env.insert("SAHASRA_ENCLAVE".to_owned(), "dev".to_owned());
        env.insert("HTTP_PROXY".to_owned(), "http://127.0.0.1:8888".to_owned());
        let dry = ExecResult {
            enclave: "dev".to_owned(),
            command: "curl".to_owned(),
            args: vec!["-I".to_owned(), "https://example.com".to_owned()],
            dry_run: true,
            timed_out: false,
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 0,
            env: env.clone(),
            isolation_wrapper: Some("l3_container:docker".to_owned()),
            effective_command: vec![
                "/usr/local/bin/docker".to_owned(),
                "run".to_owned(),
                "--rm".to_owned(),
                "--network=none".to_owned(),
                "alpine:3.20".to_owned(),
                "curl".to_owned(),
                "-I".to_owned(),
                "https://example.com".to_owned(),
            ],
        };
        let dry_out = format_exec_result(&dry);
        assert!(dry_out.contains("[dry-run] enclave=dev command=curl -I https://example.com"));
        assert!(dry_out.contains("wrapper: l3_container:docker"));
        assert!(
            dry_out.contains("effective_command: /usr/local/bin/docker run --rm --network=none")
        );
        assert!(dry_out.contains("SAHASRA_ENCLAVE=dev"));
        assert!(dry_out.contains("HTTP_PROXY=http://127.0.0.1:8888"));

        let timed = ExecResult {
            enclave: "dev".to_owned(),
            command: "sleep".to_owned(),
            args: vec!["10".to_owned()],
            dry_run: false,
            timed_out: true,
            exit_code: 7,
            stdout: "partial\n".to_owned(),
            stderr: "killed\n".to_owned(),
            elapsed_ms: 1005,
            env: env.clone(),
            isolation_wrapper: None,
            effective_command: Vec::new(),
        };
        let timed_out_str = format_exec_result(&timed);
        assert!(timed_out_str.contains("partial"));
        assert!(timed_out_str.contains("[stderr]\nkilled"));
        assert!(timed_out_str.contains("timed out: command `sleep`"));

        let export = EnvExportOutput {
            enclave: "dev".to_owned(),
            shell: ShellKind::Bash,
            isolation_level: "l1".to_owned(),
            proxy_addr: Some("http://127.0.0.1:8888".to_owned()),
            vars: env,
            script: "export SAHASRA_ENCLAVE='dev'".to_owned(),
        };
        assert_eq!(format_env_export(&export), "export SAHASRA_ENCLAVE='dev'");
    }

    #[test]
    fn formats_engine_matrix_and_enclave_isolation() {
        let matrix = EngineMatrixReport {
            host_os: "macos".to_owned(),
            host_arch: "aarch64".to_owned(),
            default_full_engine: "chromium".to_owned(),
            default_eco_engine: "obscura".to_owned(),
            entries: vec![
                EngineMatrixEntry {
                    engine_id: "chromium".to_owned(),
                    engine: Some(BrowserEngine::Chromium),
                    engine_mode: EngineMode::Full,
                    available: true,
                    built_in: true,
                    byob_agpl_external: false,
                    binary_path: Some(PathBuf::from("/usr/bin/chromium")),
                    discovery_source: Some("system_path".to_owned()),
                    license: "BSD-3-Clause".to_owned(),
                    supports_zero_restart_takeover: true,
                    cold_start_class: "medium".to_owned(),
                    notes: "default CDP driver".to_owned(),
                },
                EngineMatrixEntry {
                    engine_id: "lightpanda".to_owned(),
                    engine: Some(BrowserEngine::Lightpanda),
                    engine_mode: EngineMode::Eco,
                    available: false,
                    built_in: false,
                    byob_agpl_external: true,
                    binary_path: None,
                    discovery_source: None,
                    license: "AGPL-3.0-only".to_owned(),
                    supports_zero_restart_takeover: false,
                    cold_start_class: "fast".to_owned(),
                    notes: String::new(),
                },
            ],
        };
        let rendered_matrix = format_engine_matrix(&matrix);
        assert!(rendered_matrix.contains("Sahasra Engine Matrix (macos/aarch64)"));
        assert!(rendered_matrix.contains("chromium"));
        assert!(rendered_matrix.contains("built-in"));
        assert!(rendered_matrix.contains("byob"));
        assert!(rendered_matrix.contains("/usr/bin/chromium"));

        let isolation = EnclaveIsolationReport {
            enclave: "prod".to_owned(),
            isolation_level: IsolationLevel::L3Linux,
            host_capabilities: L3CapabilityProbeDto {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                backend: "linux_netns_nftables".to_owned(),
                kernel_enforcement_ready: true,
                requires_privileged_helper: false,
                unprivileged_userns_available: Some(true),
                nft_binary_available: true,
                unshare_binary_available: true,
                container_runtime_available: Some("podman".to_owned()),
                advisory_notes: vec!["kernel netns ready".to_owned()],
            },
            preflight: PreflightCheckReportDto {
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                isolation_level: IsolationLevel::L3Linux,
                routing_mode: RoutingMode::Proxy,
                host_isolation: serde_json::json!({}),
                items: vec![PreflightCheckItemDto {
                    id: "dns_leak".to_owned(),
                    status: "pass".to_owned(),
                    message: "remote DNS active".to_owned(),
                    remediation: None,
                }],
            },
            l3_plan: L3IsolationPlanDto {
                enclave_name: "prod".to_owned(),
                isolation_level: IsolationLevel::L3Linux,
                routing_mode: RoutingMode::Proxy,
                strict_isolation: true,
                backend: "linux_netns_nftables".to_owned(),
                loopback_proxy_addr: "127.0.0.1:18080".to_owned(),
                linux_nftables_table: "sahasra_prod".to_owned(),
                linux_nftables_ruleset: String::new(),
                linux_unshare_args: vec!["--net".to_owned()],
                macos_advisory: serde_json::Value::Null,
                windows_wfp_advisory: None,
            },
        };
        let rendered_iso = format_enclave_isolation(&isolation);
        assert!(rendered_iso.contains("enclave prod isolation (l3_linux)"));
        assert!(rendered_iso.contains("nftables_table   : sahasra_prod"));
        assert!(rendered_iso.contains("[pass] dns_leak: remote DNS active"));
    }

    #[test]
    fn formats_audit_api_and_desktop_outputs() {
        let audit = AuditExportResponse {
            format: "jsonl".to_owned(),
            count: 2,
            chain_valid: true,
            head_hash: Some("abcdef123456".to_owned()),
            content: "{\"seq\":1}\n{\"seq\":2}\n".to_owned(),
        };
        let rendered_audit = format_audit_export(&audit);
        assert!(rendered_audit.contains("format=jsonl, count=2, chain_valid=true"));
        assert!(rendered_audit.contains("head_hash=abcdef123456"));
        assert!(rendered_audit.contains("{\"seq\":2}"));

        let mut headers = BTreeMap::new();
        headers.insert("content-type".to_owned(), "application/json".to_owned());
        let api_resp = ApiResponseResult {
            hand_id: "h-api-1".to_owned(),
            enclave: "dev".to_owned(),
            method: ApiHttpMethod::Post,
            url: "https://api.example.com/v1/items".to_owned(),
            status_code: 201,
            headers,
            body_text: "{\"id\":42}".to_owned(),
            body_json: Some(serde_json::json!({"id": 42})),
            truncated: true,
            latency_ms: 19,
        };
        let rendered_api = format_api_response(&api_resp);
        assert!(rendered_api.contains("POST https://api.example.com/v1/items -> HTTP 201 (19ms)"));
        assert!(rendered_api.contains("truncated : true"));
        assert!(rendered_api.contains("content-type: application/json"));
        assert!(rendered_api.contains("\"id\": 42"));

        let desktop = DesktopActionResult {
            hand_id: "d1".to_owned(),
            action_kind: "list_windows".to_owned(),
            ok: true,
            summary: "listed 1 window".to_owned(),
            windows: vec![DesktopWindowInfo {
                window_id: "w-1".to_owned(),
                app_name: "Finder".to_owned(),
                title: "Desktop".to_owned(),
                bounds: DesktopRect {
                    x: 10,
                    y: 20,
                    width: 800,
                    height: 600,
                },
                focused: true,
            }],
            data: serde_json::json!({"count": 1}),
            latency_ms: 7,
        };
        let rendered_desktop = format_desktop_action(&desktop);
        assert!(rendered_desktop.contains("desktop list_windows [ok] (hand=d1, 7ms)"));
        assert!(rendered_desktop.contains("w-1 (Finder) \"Desktop\" (10,20 800x600) [focused]"));
        assert!(rendered_desktop.contains("\"count\": 1"));
    }

    #[test]
    fn formats_license_verify_dev_license_and_rbac_outputs() {
        let verify_ok = LicenseVerifyResponse {
            valid: true,
            edition: Some(Edition::Pro),
            license_id: Some("lic_123".to_owned()),
            holder: Some("dev@sahasra.dev".to_owned()),
            seats: Some(2),
            expires_at: Some("2027-01-01T00:00:00Z".to_owned()),
            enabled_features: vec![CommercialFeature::CoreRuntime],
            error: None,
        };
        let rendered_verify = format_license_verify(&verify_ok);
        assert!(rendered_verify.contains("valid            : true"));
        assert!(rendered_verify.contains("edition          : Pro"));
        assert!(rendered_verify.contains("core_runtime"));

        let verify_err = LicenseVerifyResponse {
            valid: false,
            edition: None,
            license_id: None,
            holder: None,
            seats: None,
            expires_at: None,
            enabled_features: Vec::new(),
            error: Some("invalid signature".to_owned()),
        };
        let rendered_verify_err = format_license_verify(&verify_err);
        assert!(rendered_verify_err.contains("valid            : false"));
        assert!(rendered_verify_err.contains("error            : invalid signature"));

        let now = Utc::now();
        let issued = IssuedDevLicense {
            key_id: "dev-abcdef012345".to_owned(),
            license_id: "lic_dev_0123456789abcdef".to_owned(),
            edition: Edition::Team,
            holder: "qa@sahasra.dev".to_owned(),
            seats: 5,
            issued_at: now,
            expires_at: now,
            license_key: "SAHASRA-LIC-V1.mock".to_owned(),
            verifying_key_b64: "AAAA".to_owned(),
            output_path: Some("/tmp/dev.key".to_owned()),
            verifying_key_path: Some("/tmp/dev.key.pub".to_owned()),
        };
        let rendered_issued = format_issued_dev_license(&issued);
        assert!(rendered_issued.contains("Issued offline dev license"));
        assert!(rendered_issued.contains("key_id             : dev-abcdef012345"));
        assert!(rendered_issued.contains("output_path        : /tmp/dev.key"));
        assert!(rendered_issued.contains("verifying_key_path : /tmp/dev.key.pub"));

        let rbac_status = RbacStatusResponse {
            enabled: true,
            mode: "enforced".to_owned(),
            token_count: 3,
            current_principal: "admin@sahasra.dev".to_owned(),
            current_roles: vec!["admin".to_owned(), "operator".to_owned()],
        };
        let rendered_rbac = format_rbac_status(&rbac_status);
        assert!(rendered_rbac.contains("enabled           : true"));
        assert!(rendered_rbac.contains("token_count       : 3"));
        assert!(rendered_rbac.contains("admin, operator"));

        let minted = MintTokenResponse {
            token_id: "tok_99".to_owned(),
            principal: "ci-bot".to_owned(),
            role: RbacRole::Operator,
            token: "shs_live_secret".to_owned(),
            created_at: "2026-12-02T00:00:00Z".to_owned(),
            expires_at: Some("2026-12-03T00:00:00Z".to_owned()),
        };
        let rendered_mint = format_minted_token(&minted);
        assert!(rendered_mint.contains("Minted RBAC API token tok_99"));
        assert!(rendered_mint.contains("role       : operator"));
        assert!(rendered_mint.contains("token      : shs_live_secret"));
    }

    #[test]
    fn formats_fleet_snapshot_node_remove_and_placement() {
        let mut labels = BTreeMap::new();
        labels.insert("tier".to_owned(), "gpu".to_owned());
        let node = CloudNodeSpec {
            node_id: "node-us-1".to_owned(),
            region: "us-east-1".to_owned(),
            endpoint_url: "https://node1.sahasra.cloud".to_owned(),
            total_ram_mb: 16384,
            used_ram_mb: 2048,
            active_hands: 3,
            max_hands: 32,
            supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
            health: CloudNodeHealth::Healthy,
            labels,
            last_heartbeat_at: Utc::now(),
        };

        let rendered_node = format_cloud_node("registered", &node);
        assert!(rendered_node.contains("registered fleet node node-us-1"));
        assert!(rendered_node.contains("engines   : chromium, obscura"));
        assert!(rendered_node.contains("labels    : tier=gpu"));

        let snap = FleetSnapshot {
            overflow_mode: OverflowMode::CloudOnPressure,
            total_nodes: 1,
            healthy_nodes: 1,
            total_ram_mb: 16384,
            used_ram_mb: 2048,
            total_active_hands: 3,
            nodes: vec![node],
        };
        let rendered_snap = format_fleet_snapshot(&snap);
        assert!(rendered_snap.contains("mode=cloud_on_pressure"));
        assert!(rendered_snap.contains("node-us-1"));
        assert!(rendered_snap.contains("3/32"));

        let empty_snap = FleetSnapshot {
            overflow_mode: OverflowMode::LocalOnly,
            total_nodes: 0,
            healthy_nodes: 0,
            total_ram_mb: 0,
            used_ram_mb: 0,
            total_active_hands: 0,
            nodes: Vec::new(),
        };
        assert!(format_fleet_snapshot(&empty_snap).contains("No fleet nodes registered."));

        let removed = RemoveFleetNodeResponse {
            removed: true,
            node_id: "node-us-1".to_owned(),
        };
        assert_eq!(
            format_fleet_remove(&removed),
            "removed fleet node node-us-1"
        );
        let not_removed = RemoveFleetNodeResponse {
            removed: false,
            node_id: "node-missing".to_owned(),
        };
        assert!(format_fleet_remove(&not_removed).contains("was not registered"));

        let decision = FleetPlacementDecision {
            target: OverflowTarget::Cloud,
            selected_node_id: Some("node-us-1".to_owned()),
            selected_endpoint: Some("https://node1.sahasra.cloud".to_owned()),
            reason: "local RAM exceeded".to_owned(),
        };
        let rendered_plan = format_fleet_placement(&decision);
        assert!(rendered_plan.contains("target   : cloud"));
        assert!(rendered_plan.contains("node_id  : node-us-1"));
        assert!(rendered_plan.contains("reason   : local RAM exceeded"));
    }

    #[test]
    fn formats_turbo_schedule_outputs() {
        let task = ScheduleTaskSummaryDto {
            schedule_id: "sch-9".to_owned(),
            name: "gpu-hybrid".to_owned(),
            enclave: "shop".to_owned(),
            url: "https://shop.example/item/9".to_owned(),
            state: "waiting_human_payment".to_owned(),
            hand_id: Some("h4".to_owned()),
            takeover_token: Some("tk-9".to_owned()),
            attempts: 4,
            countdown_secs: Some(0),
            last_title: Some("Checkout".to_owned()),
            last_message: Some("Ready for human payment".to_owned()),
            error: None,
            notify_desktop: true,
            execution_profile: Some("hybrid_protocol".to_owned()),
            clock_offset_ms: Some(-25),
            probe_rtt_ms: Some(14),
            trigger_dispatch_latency_ms: Some(6),
            trigger_dispatch_latency_us: None,
            checkout_url: Some("https://shop.example/pay/ord-77".to_owned()),
            order_id: Some("ord-77".to_owned()),
            persisted: Some(true),
        };
        let rendered_task = format_schedule_task(&task);
        assert!(rendered_task.contains("profile   : hybrid_protocol"));
        assert!(rendered_task.contains("clock_off : -25ms"));
        assert!(rendered_task.contains("probe_rtt : 14ms"));
        assert!(rendered_task.contains("dispatch  : 6ms"));
        assert!(rendered_task.contains("order_id  : ord-77"));
        assert!(rendered_task.contains("checkout  : https://shop.example/pay/ord-77"));
        assert!(rendered_task.contains("persisted : true"));

        let rendered_list = format_schedule_list(&[task]);
        assert!(rendered_list.contains("profile=hybrid_protocol"));
        assert!(rendered_list.contains("order_id=ord-77"));
    }

    #[test]
    fn formats_ota_and_reload_outputs() {
        let ota_status = OtaStatusResponse {
            current_version: "1.0.1".to_owned(),
            channel: "stable".to_owned(),
            state: "staged".to_owned(),
            available_version: Some("1.1.0".to_owned()),
            staged_version: Some("1.1.0".to_owned()),
            staged_path: Some("/tmp/sahasrad-1.1.0".to_owned()),
            staged_sha256: Some("abc123".to_owned()),
            signature_verified: true,
            busy_sessions: 1,
            busy_reason: Some("1 active checkout".to_owned()),
            deferred_apply: true,
            rollback_available: true,
            previous_binary_path: Some("/usr/local/bin/sahasrad.bak".to_owned()),
            last_checked_at: Some("2026-12-03T07:00:00Z".to_owned()),
            last_error: None,
            hot_reloads_count: 2,
            last_recovery: Some(HotUpgradeRecoveryReport {
                recovered: true,
                from_version: "1.0.1".to_owned(),
                to_version: "1.1.0".to_owned(),
                hands_restored: 3,
                hands_failed: 0,
                schedules_restored: 2,
                recovered_at: "2026-12-03T07:05:00Z".to_owned(),
            }),
        };
        let status_out = format_ota_status(&ota_status);
        assert!(status_out.contains("current_version    : 1.0.1"));
        assert!(status_out.contains("staged_version     : 1.1.0"));
        assert!(status_out.contains("deferred_apply     : true"));
        assert!(status_out.contains("hot_reloads_count  : 2"));
        assert!(status_out.contains("last_recovery      : recovered=true (1.0.1 -> 1.1.0"));
        assert!(status_out.contains("hands_restored=3"));
        assert!(status_out.contains("schedules_restored=2"));

        let check_out = format_ota_check(&OtaCheckResponse {
            current_version: "1.0.1".to_owned(),
            latest_version: Some("1.1.0".to_owned()),
            update_available: true,
            channel: "stable".to_owned(),
            release_notes: Some("Wave E turbo scheduler".to_owned()),
            artifact_url: Some("https://releases.sahasra.dev/1.1.0".to_owned()),
            sha256: Some("deadbeef".to_owned()),
            signature_b64: Some("c2ln".to_owned()),
            published_at: Some("2026-12-03T06:00:00Z".to_owned()),
            status: "update_available".to_owned(),
        });
        assert!(check_out.contains("latest_version   : 1.1.0"));
        assert!(check_out.contains("Wave E turbo scheduler"));

        let stage_out = format_ota_stage(&OtaStageResponse {
            staged_version: "1.1.0".to_owned(),
            staged_path: "/tmp/sahasrad.staged".to_owned(),
            sha256: "deadbeef".to_owned(),
            bytes_written: 4096,
            signature_verified: true,
            status: "staged".to_owned(),
        });
        assert!(stage_out.contains("Staged Sahasra OTA update 1.1.0 (staged)"));
        assert!(stage_out.contains("bytes_written      : 4096"));

        let apply_out = format_ota_apply(&OtaApplyResponse {
            applied: false,
            deferred: true,
            dry_run: false,
            active_version: "1.0.1".to_owned(),
            target_version: Some("1.1.0".to_owned()),
            busy_sessions: 2,
            busy_reason: Some("busy hands".to_owned()),
            checkpoint_path: Some("/tmp/cp.json".to_owned()),
            backup_path: Some("/tmp/sahasrad.bak".to_owned()),
            status: "deferred".to_owned(),
        });
        assert!(apply_out.contains("deferred       : true"));
        assert!(apply_out.contains("target_version : 1.1.0"));
        assert!(apply_out.contains("checkpoint     : /tmp/cp.json"));

        let rollback_out = format_ota_rollback(&OtaRollbackResponse {
            rolled_back: true,
            restored_version: Some("1.0.1".to_owned()),
            backup_path: Some("/tmp/sahasrad.bak".to_owned()),
            status: "rolled_back".to_owned(),
        });
        assert!(rollback_out.contains("rolled_back      : true"));
        assert!(rollback_out.contains("restored_version : 1.0.1"));

        let reload_out = format_config_reload(&ConfigReloadResponse {
            reloaded: true,
            max_ram_mb: 4096,
            max_concurrent_hands: 16,
            enclaves_loaded: 3,
            reload_count: 5,
            active_hands_preserved: 2,
            reloaded_at: "2026-12-03T07:45:00Z".to_owned(),
            scripts_loaded: 4,
        });
        assert!(reload_out.contains("max_ram_mb             : 4096 MiB"));
        assert!(reload_out.contains("scripts_loaded         : 4"));
        assert!(reload_out.contains("active_hands_preserved : 2"));
        assert!(reload_out.contains("reload_count           : 5"));
    }

    #[test]
    fn formats_script_engine_and_ota_policy_outputs() {
        assert_eq!(format_scripts_table(&[]), "No scripts registered.");
        let table = format_scripts_table(&[ScriptSummary {
            name: "flash-drop".to_owned(),
            kind: ScriptKindDto::ProtocolPipeline,
            description: "Fast zero-browser order".to_owned(),
            source: "user".to_owned(),
            path: Some("/tmp/flash-drop.toml".to_owned()),
            hot_reloaded: true,
            updated_at: "2026-12-03T08:00:00Z".to_owned(),
            tags: vec!["checkout".to_owned(), "turbo".to_owned()],
        }]);
        assert!(table.contains("flash-drop"));
        assert!(table.contains("protocol_pipeline"));
        assert!(table.contains("checkout,turbo"));

        let rec = format_script_record(&ScriptRecord {
            name: "flash-drop".to_owned(),
            kind: ScriptKindDto::ProtocolPipeline,
            description: "Fast zero-browser order".to_owned(),
            source: "user".to_owned(),
            path: Some("/tmp/flash-drop.toml".to_owned()),
            content: None,
            pipeline: Some(serde_json::json!({ "steps": [] })),
            tags: vec!["checkout".to_owned()],
            updated_at: "2026-12-03T08:00:00Z".to_owned(),
        });
        assert!(rec.contains("Script flash-drop (protocol_pipeline)"));
        assert!(rec.contains("\"steps\""));

        assert_eq!(
            format_script_delete(&DeleteScriptResponse {
                name: "flash-drop".to_owned(),
                deleted: true,
            }),
            "deleted script flash-drop"
        );
        assert!(
            format_script_delete(&DeleteScriptResponse {
                name: "missing".to_owned(),
                deleted: false,
            })
            .contains("was not found")
        );

        let mut extracted_vars = BTreeMap::new();
        extracted_vars.insert("order_id".to_owned(), "ord-42".to_owned());
        let run_out = format_script_run(&ScriptRunResult {
            run_id: "srun-9".to_owned(),
            script_name: Some("flash-drop".to_owned()),
            kind: ScriptKindDto::ProtocolPipeline,
            enclave: "shop".to_owned(),
            ok: true,
            browser_launched: false,
            hand_id: Some("h7".to_owned()),
            takeover_token: Some("tk-7".to_owned()),
            handoff_action: "wait_for_human_payment".to_owned(),
            checkout_url: Some("https://shop.example/pay/ord-42".to_owned()),
            order_id: Some("ord-42".to_owned()),
            extracted_vars,
            steps: vec![ScriptStepResult {
                name: "create_order".to_owned(),
                method: "POST".to_owned(),
                url: "https://api.shop.example/order".to_owned(),
                status_code: Some(201),
                latency_ms: 8,
                extracted_keys: vec!["order_id".to_owned()],
                error: None,
            }],
            stdout: None,
            stderr: None,
            exit_code: None,
            total_latency_ms: 12,
            error: None,
        });
        assert!(run_out.contains("browser_launched : false"));
        assert!(run_out.contains("handoff_action   : wait_for_human_payment"));
        assert!(run_out.contains("order_id         : ord-42"));
        assert!(run_out.contains("checkout_url     : https://shop.example/pay/ord-42"));
        assert!(
            run_out
                .contains("[1] create_order POST https://api.shop.example/order -> HTTP 201 (8ms)")
        );

        let policy_out = format_ota_policy(&OtaAutoPolicy {
            enabled: true,
            check_interval_secs: 900,
            auto_stage: true,
            auto_apply_when_idle: false,
            channel: OtaChannelDto::Beta,
            manifest_url: Some("https://releases.sahasra.dev/beta.json".to_owned()),
            require_ed25519_signature: true,
        });
        assert!(policy_out.contains("enabled                   : true"));
        assert!(policy_out.contains("check_interval_secs       : 900"));
        assert!(policy_out.contains("channel                   : beta"));
        assert!(policy_out.contains("https://releases.sahasra.dev/beta.json"));
    }

    #[test]
    fn formats_script_recorder_status_and_stop_outputs() {
        use crate::client::CapturedHttpExchangeSummary;

        let idle_status = ScriptRecordingStatus {
            hand_id: "h1".to_owned(),
            recording: false,
            started_at: None,
            captured_count: 0,
            ignored_static_count: 0,
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: 200,
            captured_requests: Vec::new(),
        };
        let idle_out = format_script_recording_status(&idle_status);
        assert!(idle_out.contains("Script recorder for hand h1 [idle]"));
        assert!(idle_out.contains("include_hosts        : (all hosts)"));
        assert!(idle_out.contains("captured_requests    : (none)"));

        let active_status = ScriptRecordingStatus {
            hand_id: "h1".to_owned(),
            recording: true,
            started_at: Some("2026-12-03T03:20:00Z".to_owned()),
            captured_count: 1,
            ignored_static_count: 5,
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
        let active_out = format_script_recording_status(&active_status);
        assert!(active_out.contains("Script recorder for hand h1 [recording]"));
        assert!(active_out.contains("started_at           : 2026-12-03T03:20:00Z"));
        assert!(active_out.contains("ignored_static_count : 5"));
        assert!(active_out.contains("SEQ   METHOD  STATUS"));
        assert!(active_out.contains("POST"));
        assert!(active_out.contains("18ms"));
        assert!(active_out.contains("https://shop.example.com/api/order"));

        let stop_resp = StopScriptRecordingResponse {
            hand_id: "h1".to_owned(),
            enclave: "shop".to_owned(),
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
            pipeline: serde_json::json!({}),
            pipeline_toml:
                "# Generated by Sahasra Zero-Browser Recorder\nname = \"my-checkout-flow\"\n"
                    .to_owned(),
            warnings: vec!["Ignored 1 analytics beacon".to_owned()],
        };

        let preview_out = format_script_recording_stop(&stop_resp, None);
        assert!(preview_out.contains("Stopped script recording for hand h1 (enclave=shop)"));
        assert!(preview_out.contains("synthesized_steps      : 3"));
        assert!(
            preview_out.contains("extracted_variables    : step1_token, order_id, checkout_url")
        );
        assert!(preview_out.contains("cookies_captured       : 2"));
        assert!(preview_out.contains("saved_script_name      : my-checkout-flow"));
        assert!(preview_out.contains("# Generated by Sahasra Zero-Browser Recorder"));
        assert!(preview_out.contains("Ignored 1 analytics beacon"));

        let out_file = Path::new("/tmp/my-checkout-flow.toml");
        let saved_out = format_script_recording_stop(&stop_resp, Some(out_file));
        assert!(saved_out.contains("written_toml           : /tmp/my-checkout-flow.toml"));
        assert!(!saved_out.contains("pipeline_toml          :"));
    }

    #[test]
    fn formats_revoked_token_human_and_json_envelope() {
        let ok_resp = RevokeTokenResponse {
            token_id: "tok-7".to_owned(),
            revoked: true,
        };
        assert_eq!(
            format_revoked_token(&ok_resp),
            "Revoked RBAC API token tok-7"
        );

        let missing_resp = RevokeTokenResponse {
            token_id: "tok-missing".to_owned(),
            revoked: false,
        };
        assert_eq!(
            format_revoked_token(&missing_resp),
            "RBAC API token tok-missing was not active or not found"
        );

        let json_rendered = format_success(
            OutputConfig::new(true, false, true),
            &ok_resp,
            format_revoked_token,
        );
        let env: ApiEnvelope<RevokeTokenResponse> = serde_json::from_str(&json_rendered).unwrap();
        assert!(env.ok);
        assert_eq!(env.data, Some(ok_resp));
    }

    #[test]
    fn formats_enclave_clone_report() {
        let report = CloneProfileReport {
            source: "alpha".to_owned(),
            destination: "beta".to_owned(),
            strategy: "apfs_clonefile".to_owned(),
            files_copied: 12,
            destination_dir: Path::new("/tmp/sahasra/enclaves/beta/profile").to_path_buf(),
        };
        let rendered = format_enclave_clone(&report);
        assert!(rendered.contains("cloned enclave profile alpha -> beta"));
        assert!(rendered.contains("strategy     : apfs_clonefile"));
        assert!(rendered.contains("files_copied : 12"));
        assert!(rendered.contains("/tmp/sahasra/enclaves/beta/profile"));
    }

    #[test]
    fn formats_console_network_and_screenshot_outputs() {
        use sahasra_core::{ConsoleEntry, HandId, NetworkEntry};

        let empty_console = ConsoleLogResponse {
            hand_id: HandId::new("h1"),
            entries: Vec::new(),
            total_captured: 0,
        };
        assert!(format_console_logs(&empty_console).contains("No console entries captured."));

        let console_out = format_console_logs(&ConsoleLogResponse {
            hand_id: HandId::new("h1"),
            entries: vec![
                ConsoleEntry {
                    level: "error".to_owned(),
                    text: "Uncaught ReferenceError".to_owned(),
                    timestamp_ms: 1_700_000_000_000,
                    url: Some("https://example.com/app.js".to_owned()),
                    line: Some(42),
                },
                ConsoleEntry {
                    level: "log".to_owned(),
                    text: "Ready".to_owned(),
                    timestamp_ms: 1_700_000_000_010,
                    url: None,
                    line: None,
                },
            ],
            total_captured: 5,
        });
        assert!(console_out.contains("console logs for hand h1 (2/5 entries)"));
        assert!(
            console_out.contains("[ERROR] Uncaught ReferenceError (https://example.com/app.js:42)")
        );
        assert!(console_out.contains("[LOG] Ready"));

        let empty_net = NetworkLogResponse {
            hand_id: HandId::new("h1"),
            entries: Vec::new(),
            total_captured: 0,
        };
        assert!(format_network_logs(&empty_net).contains("No network entries captured."));

        let net_out = format_network_logs(&NetworkLogResponse {
            hand_id: HandId::new("h1"),
            entries: vec![
                NetworkEntry {
                    request_id: "r1".to_owned(),
                    method: "GET".to_owned(),
                    url: "https://example.com/".to_owned(),
                    status: Some(200),
                    mime_type: Some("text/html".to_owned()),
                    resource_type: Some("Document".to_owned()),
                    duration_ms: Some(15),
                    failed: false,
                    error_text: None,
                    timestamp_ms: 1_700_000_000_000,
                },
                NetworkEntry {
                    request_id: "r2".to_owned(),
                    method: "POST".to_owned(),
                    url: "https://example.com/api/checkout".to_owned(),
                    status: Some(500),
                    mime_type: Some("application/json".to_owned()),
                    resource_type: Some("Fetch".to_owned()),
                    duration_ms: Some(112),
                    failed: true,
                    error_text: Some("Internal Server Error".to_owned()),
                    timestamp_ms: 1_700_000_000_100,
                },
            ],
            total_captured: 10,
        });
        assert!(net_out.contains("network logs for hand h1 (2/10 entries)"));
        assert!(net_out.contains("200"));
        assert!(net_out.contains("15ms"));
        assert!(net_out.contains("[FAILED: Internal Server Error]"));

        let shot = ScreenshotResponse {
            hand_id: HandId::new("h1"),
            format: "png".to_owned(),
            mime_type: "image/png".to_owned(),
            width: 1280,
            height: 720,
            byte_len: 1234,
            data_b64: "iVBORw0KGgo=".to_owned(),
        };
        assert_eq!(
            format_screenshot_response(&shot, Some(Path::new("/tmp/out.png"))),
            "Saved screenshot to /tmp/out.png (1280x720, 1234 bytes)"
        );
        let summary = format_screenshot_response(&shot, None);
        assert!(summary.contains("screenshot for hand h1"));
        assert!(summary.contains("png (image/png)"));
        assert!(summary.contains("1280x720"));
        assert!(summary.contains("1234"));
    }

    #[test]
    fn formats_pdf_output_with_and_without_out_path() {
        use sahasra_core::HandId;

        let pdf = PdfExportResponse {
            hand_id: HandId::new("h1"),
            mime_type: "application/pdf".to_owned(),
            byte_len: 4096,
            data_b64: "JVBERi0xLjQK".to_owned(),
        };
        assert_eq!(
            format_pdf_response(&pdf, Some(Path::new("/tmp/out.pdf"))),
            "Saved PDF to /tmp/out.pdf (4096 bytes)"
        );
        let pdf_summary = format_pdf_response(&pdf, None);
        assert!(pdf_summary.contains("pdf for hand h1"));
        assert!(pdf_summary.contains("application/pdf"));
        assert!(pdf_summary.contains("4096"));
    }
}
