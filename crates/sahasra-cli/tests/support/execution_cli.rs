use std::collections::HashMap;
use std::process::Stdio;

use clap::Parser as _;
use sahasra_cli::cli::Cli;
use sahasra_cli::error::EXIT_USAGE_OR_CONFIG;
use sahasra_cli::output::OutputConfig;
use sahasra_core::{
    ActKind, ActResponse, ExecuteRequest, ExecuteResponse, ExecutionEvidence, ExecutionOutcome,
    ExecutionProgress, HandSummary, SahasraError, SnapshotMode, SnapshotRequest,
};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;

use super::{MockUdsServer, err_json, mock_snapshot, ok_json, run_cli_with_sock};

pub(super) fn mock_execute(
    hand: &mut HandSummary,
    journal: &mut HashMap<(String, String), ExecutionProgress>,
    body: &str,
) -> (u16, String) {
    let req: ExecuteRequest = serde_json::from_str(body).unwrap();
    if let Err(err) = req.validate() {
        return err_json(&err);
    }
    let key = req
        .operation_id
        .as_ref()
        .map(|id| (hand.hand_id.to_string(), id.clone()));
    if key.as_ref().is_some_and(|key| journal.contains_key(key)) {
        return err_json(&SahasraError::OperationConflict);
    }
    if req.if_rev.is_some_and(|rev| rev != hand.snapshot_rev)
        || req
            .if_url
            .as_ref()
            .is_some_and(|url| hand.url.as_ref() != Some(url))
    {
        return err_json(&SahasraError::PreconditionFailed("page changed".into()));
    }
    for action in &req.actions {
        if let ActKind::Navigate { url } = action {
            hand.url = Some(url.clone());
        }
    }
    hand.snapshot_rev += 1;
    let evidence = match req.actions.last() {
        _ if req.expect_text.is_some() => Some(ExecutionEvidence::ReceiptText),
        Some(ActKind::WaitForValue { .. }) => Some(ExecutionEvidence::Value),
        Some(ActKind::WaitForText { .. }) => Some(ExecutionEvidence::Text),
        Some(ActKind::WaitForUrl { .. }) => Some(ExecutionEvidence::Url),
        Some(ActKind::WaitForSelector { .. }) => Some(ExecutionEvidence::Selector),
        _ => None,
    };
    let execution = ExecutionProgress {
        operation_id: req.operation_id,
        completed_steps: req.actions.len(),
        outcome: if evidence.is_some() {
            ExecutionOutcome::Confirmed
        } else {
            ExecutionOutcome::Dispatched
        },
        evidence,
        snapshot_rev: Some(hand.snapshot_rev),
        ..Default::default()
    };
    if let Some(key) = key {
        journal.insert(key, execution.clone());
    }
    let snapshot = req.return_diff.then(|| {
        mock_snapshot(
            hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: req.expected_rev,
                include_text: req.include_text,
                include_iframes: req.include_iframes,
                ..SnapshotRequest::default()
            },
        )
    });
    ok_json(
        200,
        &ExecuteResponse {
            act: ActResponse {
                hand_id: hand.hand_id.clone(),
                applied: req.actions.len(),
                url: hand.url.clone().unwrap_or_default(),
                snapshot_rev: hand.snapshot_rev,
                eval_results: Vec::new(),
            },
            execution,
            diff: snapshot.as_ref().map(|snap| snap.text.clone()),
            snapshot: snapshot.filter(|_| req.return_snapshot),
        },
    )
}

#[tokio::test]
async fn extended_act_sends_old_and_new_variants_without_silent_downgrades() {
    let server = MockUdsServer::start("actext");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "local", "default");
    let sock = server.socket_path().display().to_string();
    let cfg = OutputConfig::new(true, false, true);
    for (args, expected) in [
        (
            vec!["click", "@h1:e1"],
            json!({"kind":"click","handle":"@h1:e1"}),
        ),
        (
            vec!["click", "@h1:e1", "--button", "right"],
            json!({"kind":"pointer_click","handle":"@h1:e1","button":"right","modifiers":[]}),
        ),
        (
            vec!["click", "@h1:e1", "--modifiers", "shift,ctrl"],
            json!({"kind":"pointer_click","handle":"@h1:e1","button":"left","modifiers":["Shift","Ctrl"]}),
        ),
        (
            vec!["fill", "@h1:e1", "001"],
            json!({"kind":"fill","handle":"@h1:e1","text":"001"}),
        ),
        (
            vec!["fill", "@h1:e1", "001", "--digits"],
            json!({"kind":"fill_digits","handle":"@h1:e1","text":"001"}),
        ),
        (
            vec!["wait-value", "@h1:e1", "001", "--stable-ms", "150"],
            json!({"kind":"wait_for_value","handle":"@h1:e1","text":"001","stable_ms":150,"timeout_ms":5000}),
        ),
    ] {
        let mut command = vec!["act", "h1"];
        command.extend(args);
        run_cli_with_sock(&sock, &command, cfg).await;
        let state = server.state.lock().await;
        let sent = state.requests.last().unwrap();
        assert_eq!(sent.target, "/v1/hands/h1/act");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"actions":[expected]})
        );
    }
}

#[tokio::test]
async fn guarded_execute_from_stdin_then_read_only_reconciliation() {
    let server = MockUdsServer::start("guarded");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "local", "default");
    let sock = server.socket_path().display().to_string();
    let request = json!({
        "actions":[
            {"kind":"fill_digits","handle":"@h1:e1","text":"001"},
            {"kind":"wait_for_value","handle":"@h1:e1","text":"001","stable_ms":150}
        ],
        "if_rev":1, "if_url":"https://example.com", "if_tab_id":"tab-1", "operation_id":"op-1",
        "return_diff":true, "expected_rev":1, "include_text":true, "include_iframes":true
    });
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_sahasra"))
        .args([
            "--socket",
            &sock,
            "--json",
            "hand",
            "execute",
            "h1",
            "--request",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result}");
    assert_eq!(result["data"]["execution"]["outcome"], "confirmed");
    assert_eq!(result["data"]["execution"]["evidence"], "value");
    assert_eq!(result["data"]["diff"], "@h1:e1 button \"Submit\"");
    let progress = run_cli_with_sock(
        &sock,
        &["hand", "operation", "h1", "op-1"],
        OutputConfig::new(true, false, true),
    )
    .await;
    let inspected: Value = serde_json::from_str(&progress.stdout).unwrap();
    assert_eq!(inspected["data"], result["data"]["execution"]);
    let state = server.state.lock().await;
    assert_eq!(state.requests.len(), 2);
    let first = &state.requests[0];
    assert_eq!(first.method, "POST");
    assert_eq!(first.target, "/v1/hands/h1/execute");
    assert_eq!(
        serde_json::from_str::<ExecuteRequest>(&first.body).unwrap(),
        serde_json::from_value::<ExecuteRequest>(request).unwrap()
    );
    assert_eq!(state.requests[1].method, "GET");
    assert_eq!(state.requests[1].target, "/v1/hands/h1/operations/op-1");
}

#[tokio::test]
async fn inline_execute_preserves_the_snapshot_and_never_replays_a_conflict() {
    let server = MockUdsServer::start("guardconflict");
    server
        .state
        .lock()
        .await
        .insert_seed_hand("h1", "local", "default");
    let sock = server.socket_path().display().to_string();
    let request = json!({
        "actions":[{"kind":"pointer_click","handle":"@h1:e1","button":"right"}],
        "operation_id":"op-2", "if_rev":1, "return_diff":true, "return_snapshot":true
    })
    .to_string();
    let args = ["hand", "execute", "h1", "--request", request.as_str()];
    let cfg = OutputConfig::new(false, false, true);
    let response = run_cli_with_sock(&sock, &args, cfg).await;
    assert!(response.stdout.contains("operation_id=op-2"));
    assert!(response.stdout.contains("@h1:e1 button"));
    let mut command = vec!["sahasra", "--socket", sock.as_str()];
    command.extend(args);
    let duplicate = Cli::try_parse_from(command).unwrap();
    let error = sahasra_cli::execute(duplicate, cfg).await.unwrap_err();
    assert!(error.to_string().contains("OPERATION_CONFLICT"));
    let state = server.state.lock().await;
    assert_eq!(state.requests.len(), 2);
    assert!(
        state
            .requests
            .iter()
            .all(|req| req.target == "/v1/hands/h1/execute")
    );
    assert_eq!(state.hands["h1"].snapshot_rev, 2);
}

#[tokio::test]
async fn invalid_guards_and_action_options_fail_locally_without_echoing_input() {
    let server = MockUdsServer::start("badexec");
    let sock = server.socket_path().display().to_string();
    for args in [
        vec![
            "hand",
            "execute",
            "h1",
            "--request",
            r#"{"actions":[{"kind":"click","handle":"x"}],"unknown":"privateMarker"}"#,
        ],
        vec![
            "hand",
            "execute",
            "h1",
            "--request",
            r#"{"actions":[{"kind":"click","handle":"x","button":"right"}]}"#,
        ],
        vec![
            "hand",
            "execute",
            "h1",
            "--request",
            r#"{"actions":[{"kind":"click","handle":"x"}],"expected_rev":2}"#,
        ],
        vec![
            "hand",
            "execute",
            "h1",
            "--request",
            r#"{"actions":[{"kind":"click","handle":"x"},{"kind":"fill_digits","handle":"x","text":"privateMarker"}]}"#,
        ],
        vec!["hand", "operation", "h1", "../bad"],
        vec!["act", "h1", "click", "x", "--modifiers", "shift,Shift"],
        vec![
            "act",
            "h1",
            "click",
            "x",
            "--button",
            "right",
            "--modifiers",
            "ctrl",
        ],
        vec!["act", "h1", "fill", "x", "privateMarker", "--digits"],
        vec![
            "act",
            "h1",
            "wait-value",
            "x",
            "privateMarker",
            "--stable-ms",
            "100",
            "--timeout-ms",
            "100",
        ],
    ] {
        let mut command = vec!["sahasra", "--socket", sock.as_str()];
        command.extend(args);
        let cli = Cli::try_parse_from(command).unwrap();
        assert!(!format!("{cli:?}").contains("privateMarker"));
        let err = sahasra_cli::execute(cli, OutputConfig::new(true, false, true))
            .await
            .unwrap_err();
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert!(!err.to_string().contains("privateMarker"));
    }
    assert!(server.state.lock().await.requests.is_empty());
}
