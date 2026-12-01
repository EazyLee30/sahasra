//! Consistent human-readable rendering and `--json` `ApiEnvelope` output formatting.

use std::fmt::Write as _;

use sahasra_core::{
    ActResponse, ApiEnvelope, HandSummary, HealthResponse, LicenseStatusResponse, SnapshotResponse,
    SwarmRunStatus,
};
use serde::Serialize;

use crate::client::{
    DagRunSummary, EnclaveInfo, MigrateHandResponse, SyncBroadcastResponse, SyncGroupSummary,
};
use crate::enclave_exec::{EnvExportOutput, ExecResult};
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

    use sahasra_core::{Edition, EngineMode, EntitlementGate};

    use super::*;
    use crate::client::DagNodeSummary;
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

        let err = CliError::eco_engine_not_enabled();
        let err_json = format_error(json_cfg, &err);
        let val: serde_json::Value = serde_json::from_str(&err_json).unwrap();
        assert_eq!(val["ok"], false);
        assert_eq!(val["error"]["code"], "ENGINE_NOT_ENABLED_IN_MVP");
    }

    #[test]
    fn formats_migrate_and_dag_outputs() {
        let migrate = MigrateHandResponse {
            hand_id: "h1".to_owned(),
            from_mode: Some(EngineMode::Full),
            to_mode: EngineMode::Eco,
            target_engine: Some("obscura".to_owned()),
            migrated_cookies: 7,
            migrated_storage_keys: 3,
            warnings: vec!["canvas state cleared".to_owned()],
            hand: None,
        };
        let rendered_mig = format_migrate_response(&migrate);
        assert!(rendered_mig.contains("migrated hand h1 (full -> eco)"));
        assert!(rendered_mig.contains("engine       : obscura"));
        assert!(rendered_mig.contains("cookies      : 7"));
        assert!(rendered_mig.contains("storage_keys : 3"));
        assert!(rendered_mig.contains("canvas state cleared"));

        let dag = DagRunSummary {
            run_id: "dag-01".to_owned(),
            workflow_name: "deploy".to_owned(),
            state: serde_json::json!({"state": "paused_for_approval", "pending_gates": ["gate-1"]}),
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
        };
        let dry_out = format_exec_result(&dry);
        assert!(dry_out.contains("[dry-run] enclave=dev command=curl -I https://example.com"));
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
}
