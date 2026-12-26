//! Boundaries around dispatch and the first requested diff.
use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use sahasra_core::{ErrorCode, ExecutionOutcome, ExecutionProgress};
use serde_json::json;
use tokio::time::timeout;

use super::{Daemon, Fixture, LIMIT, TestResult, chrome, data, private_home, request};

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn invalid_id_and_precondition_failure_do_not_dispatch() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let (base, button, _) = daemon.open_page(&page).await?;
        let path = format!("{base}/execute");
        let click = json!({"kind":"click","handle":button});
        // None of these invalid trailing options may execute the leading click.
        for invalid in [
            json!({"actions":[click],"if_rev":null}),
            json!({"actions":[click],"if_url":null}),
            json!({"actions":[click],"operation_id":null}),
            json!({"actions":[click],"dispatch_before_unix_ms":null}),
            json!({"actions":[click,{"kind":"click","handle":"  "}]}),
            json!({"actions":[click,{"kind":"key","key":"Ctrl+Ctrl+S"}]}),
            json!({"actions":[click,{"kind":"click","handle":button,"modifiers":["Shift"]}]}),
            json!({"actions":[click],"if_rev":"sensitive-marker"}),
        ] {
            let (status, error) = request(&daemon.socket, &path, Some(&invalid)).await?;
            if status != StatusCode::BAD_REQUEST || error.to_string().contains("sensitive-marker") {
                return Err(format!("invalid batch preflight: {status} {error}").into());
            }
        }
        let mut req = json!({
            "operation_id":"invalid/id",
            "actions":[{"kind":"click","handle":button}]
        });
        let (invalid, error) = request(&daemon.socket, &path, Some(&req)).await?;
        if invalid != StatusCode::BAD_REQUEST || error["error"]["code"] != "INVALID_CONFIG" {
            return Err(format!(
                "invalid ID was not rejected locally by the daemon: {invalid} {error}"
            )
            .into());
        }
        req["operation_id"] = json!(page.key);
        req["if_url"] = json!(format!("{}stale-url", page.url));
        let (status, rejected) = request(&daemon.socket, &path, Some(&req)).await?;
        if status != StatusCode::PRECONDITION_FAILED
            || rejected["error"]["code"] != "PRECONDITION_FAILED"
        {
            return Err(format!("unexpected precondition response {status} {rejected}").into());
        }
        let reported: ExecutionProgress =
            serde_json::from_value(rejected["error"]["execution"].clone())?;
        let saved = daemon.progress(&base, &page).await?;
        // The same ID cannot be used to replace the rejected request with a
        // corrected one. The corrected precondition would allow a real click.
        req["if_url"] = json!(page.url);
        daemon.reject_duplicate(&base, &req).await?;
        let after = daemon.progress(&base, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((reported, saved, after))
    }
    .await;
    daemon.stop().await?;
    let (reported, saved, after) = probe?;
    assert_eq!(reported, saved);
    assert_eq!(saved, after);
    assert_eq!(saved.outcome, ExecutionOutcome::NotStarted);
    assert_eq!(saved.completed_steps, 0);
    assert_eq!(saved.enclave.as_deref(), Some("default"));
    assert_eq!(saved.failed_step, None);
    assert_eq!(saved.error_code, Some(ErrorCode::PreconditionFailed));
    assert_eq!(page.writes.load(Ordering::SeqCst), 0);
    eprintln!(
        "before-dispatch invalid_id=400 stale_guard=412 outcome=NotStarted steps=0 writes=0 duplicate_status=409"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn disconnect_during_first_diff_preserves_the_completed_click() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let mut page = Fixture::start().await?;
    page.url.push_str("?pause-diff");
    page.release.cancel();
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let (base, button, _) = daemon.open_page(&page).await?;
        let req = json!({
            "operation_id":page.key, "actions":[{"kind":"click","handle":button}],
            "return_diff":true, "return_snapshot":true
        });
        let client = daemon.dispatch(&base, &req).await?;
        // There is no extra wait action. The single click has been recorded
        // and the metadata read completing the first diff is blocked.
        timeout(LIMIT, page.reading_diff.cancelled()).await?;
        timeout(LIMIT, page.written.cancelled()).await?;
        let pending = daemon.progress(&base, &page).await?;
        drop(client);
        let disconnected = daemon.progress(&base, &page).await?;
        daemon.reject_duplicate(&base, &req).await?;
        page.release_diff.cancel();
        timeout(LIMIT, page.displayed.cancelled()).await?;
        // The fresh read waits behind any surviving Hand operation.
        let _ = data(
            &daemon.socket,
            &format!("{base}/snapshot"),
            Some(&json!({})),
        )
        .await?;
        let saved = daemon.progress(&base, &page).await?;
        Ok::<_, Box<dyn std::error::Error>>((pending, disconnected, saved))
    }
    .await;
    page.release_diff.cancel();
    daemon.stop().await?;
    let (pending, disconnected, saved) = probe?;
    assert_eq!(pending.outcome, ExecutionOutcome::Unknown);
    assert_eq!(pending.completed_steps, 1);
    assert_eq!(pending, disconnected);
    assert_eq!(saved.completed_steps, 1);
    assert!(matches!(
        saved.outcome,
        ExecutionOutcome::Unknown | ExecutionOutcome::Dispatched
    ));
    assert_eq!(saved.evidence, None);
    assert_eq!(page.writes.load(Ordering::SeqCst), 1);
    eprintln!(
        "first-diff outcome={:?} steps=1 writes=1 duplicate_status=409",
        saved.outcome
    );
    Ok(())
}
