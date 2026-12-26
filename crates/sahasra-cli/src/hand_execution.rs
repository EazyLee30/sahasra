//! One daemon request per command. Never replay writes after a partial result.
use std::fmt::Write as _;

use sahasra_core::{ActKind, ExecuteRequest, ExecutionProgress};
use tokio::io::AsyncReadExt as _;

use crate::cli::HandExecuteArgs;
use crate::client::DaemonClient;
use crate::error::CliError;
use crate::output::{OutputConfig, format_act_response, format_snapshot, format_success};
use crate::{CommandOutcome, resolve_upload_paths};

pub(crate) fn prepare_action(action: &mut ActKind) -> Result<(), CliError> {
    action
        .validate_options()
        .map_err(|message| CliError::usage("INVALID_CONFIG", message, None))?;
    if let ActKind::Upload { files, .. } = action {
        *files = resolve_upload_paths(std::mem::take(files))?;
    }
    Ok(())
}

async fn parse_request(input: String) -> Result<ExecuteRequest, CliError> {
    // Match the daemon's authorization body inspection limit and detect
    // truncation before deserializing, even if the prefix is valid JSON.
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    let input = if input == "-" {
        let mut data = Vec::new();
        tokio::io::stdin()
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .await
            .map_err(|err| {
                CliError::Runtime(format!("cannot read execution request from stdin ({err})"))
            })?;
        data
    } else {
        input.into_bytes()
    };
    if input.len() > MAX_BYTES {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "execution request exceeds 4 MiB",
            None,
        ));
    }
    let mut req: ExecuteRequest = serde_json::from_slice(&input).map_err(|err| {
        // Serde's full error can echo field values. Report just the source location.
        CliError::usage(
            "INVALID_CONFIG",
            format!(
                "invalid execution JSON at line {}, column {}",
                err.line(),
                err.column()
            ),
            Some(
                "Use a JSON object with an actions array and supported guard or diff fields."
                    .into(),
            ),
        )
    })?;
    if !req.return_diff && (req.expected_rev.is_some() || req.include_text || req.include_iframes) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "expected_rev, include_text and include_iframes require return_diff=true",
            Some("Use if_rev to check a snapshot before dispatch.".into()),
        ));
    }
    for action in &mut req.actions {
        prepare_action(action)?;
    }
    Ok(req)
}

fn format_progress(progress: &ExecutionProgress) -> String {
    let mut out = format!(
        "{:?}  completed_steps={}",
        progress.outcome, progress.completed_steps
    );
    if let Some(id) = &progress.operation_id {
        let _ = write!(out, "  operation_id={}", id.escape_debug());
    }
    if let Some(step) = progress.failed_step {
        let _ = write!(out, "  failed_step={step}");
    }
    if let Some(evidence) = progress.evidence {
        let _ = write!(out, "  evidence={evidence:?}");
    }
    if let Some(rev) = progress.snapshot_rev {
        let _ = write!(out, "  snapshot_rev={rev}");
    }
    if let Some(code) = progress.error_code {
        let _ = write!(out, "  error_code={}", code.as_str());
    }
    out
}

pub(crate) async fn execute(
    args: HandExecuteArgs,
    client: &DaemonClient,
    output: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let request = parse_request(args.request).await?;
    let response = client.execute_hand(&args.hand, &request).await?;
    Ok(CommandOutcome::ok(format_success(
        output,
        &response,
        |reply| {
            let mut text = format!(
                "{}\n{}",
                format_progress(&reply.execution),
                format_act_response(&reply.act)
            );
            if let Some(snapshot) = &reply.snapshot {
                text.push('\n');
                text.push_str(&format_snapshot(snapshot));
            } else if let Some(diff) = &reply.diff {
                text.push('\n');
                text.push_str(diff);
            }
            text
        },
    )))
}

pub(crate) async fn inspect(
    hand: &str,
    operation: &str,
    client: &DaemonClient,
    output: OutputConfig,
) -> Result<CommandOutcome, CliError> {
    let progress = client.operation_progress(hand, operation).await?;
    Ok(CommandOutcome::ok(format_success(
        output,
        &progress,
        format_progress,
    )))
}
