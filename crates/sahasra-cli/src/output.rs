//! Consistent human-readable rendering and `--json` `ApiEnvelope` output formatting.

use std::fmt::Write as _;

use sahasra_core::{
    ActResponse, ApiEnvelope, HandSummary, HealthResponse, LicenseStatusResponse, SnapshotResponse,
    SwarmRunStatus,
};
use serde::Serialize;

use crate::client::EnclaveInfo;
use crate::error::{CliError, CliErrorBody};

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
    format!(
        "sahasrad {} (v{}, pid {})\n  edition    : {}\n  uptime     : {}\n  socket     : {}\n  hands      : {} active\n  ram_budget : {} / {} MiB ({pct}%)",
        health.status,
        health.version,
        health.pid,
        health.edition,
        format_uptime(health.uptime_secs),
        health.socket_path,
        health.active_hands,
        health.total_rss_mb,
        health.max_ram_mb,
    )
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
        "ID     NAME             ENCLAVE      ENGINE        STATE        RSS      URL\n",
    );
    for hand in hands {
        let engine_col = format!("{}/{}", hand.engine_mode, hand.interaction_mode);
        let url_col = hand.url.as_deref().unwrap_or("about:blank");
        let _ = writeln!(
            out,
            "{:<6} {:<16} {:<12} {:<13} {:<12} {:>4} MiB  {}",
            hand.hand_id, hand.name, hand.enclave, engine_col, hand.state, hand.rss_mb, url_col
        );
    }
    out.trim_end().to_owned()
}

/// Formats a [`SnapshotResponse`] for `sahasra snapshot`.
pub fn format_snapshot(snapshot: &SnapshotResponse) -> String {
    let mut out = format!(
        "[hand={} rev={} mode={} changed={} url=\"{}\" title=\"{}\"]",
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
    format!(
        "applied {} action(s) on hand {}\n  url          : {}\n  snapshot_rev : {}",
        resp.applied, resp.hand_id, resp.url, resp.snapshot_rev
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
    use sahasra_core::{Edition, EntitlementGate};

    use super::*;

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

        let err = CliError::eco_engine_not_enabled();
        let err_json = format_error(json_cfg, &err);
        let val: serde_json::Value = serde_json::from_str(&err_json).unwrap();
        assert_eq!(val["ok"], false);
        assert_eq!(val["error"]["code"], "ENGINE_NOT_ENABLED_IN_MVP");
    }
}
