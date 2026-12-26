//! A replacement browser or engine may render the same page with entirely new targets.
use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use sahasra_core::{ErrorCode, ExecutionOutcome, ExecutionProgress, SnapshotResponse};
use serde_json::json;

use super::{Daemon, Fixture, TestResult, chrome, data, private_home, request};

async fn observe(daemon: &Daemon, base: &str) -> TestResult<SnapshotResponse> {
    let body = data(
        &daemon.socket,
        &format!("{base}/snapshot"),
        Some(&json!({})),
    )
    .await?;
    Ok(serde_json::from_value(body)?)
}

fn button(snapshot: &SnapshotResponse) -> TestResult<&str> {
    snapshot
        .nodes
        .iter()
        .find(|node| node.role == "button" && node.name == "Save once")
        .map(|node| node.handle.as_str())
        .ok_or_else(|| "missing save button after restore".into())
}

fn check_sequence(old: &SnapshotResponse, fresh: &SnapshotResponse) -> TestResult {
    if fresh.url != old.url
        || fresh.rev <= old.rev
        || fresh.nodes.is_empty()
        || fresh
            .nodes
            .iter()
            .any(|node| old.nodes.iter().any(|prev| prev.handle == node.handle))
    {
        return Err(
            format!("expected fresh bindings at the same URL: {old:?} -> {fresh:?}").into(),
        );
    }
    Ok(())
}

async fn verify_guard(
    daemon: &Daemon,
    base: &str,
    page: &Fixture,
    old: &SnapshotResponse,
    fresh: &SnapshotResponse,
) -> TestResult {
    check_sequence(old, fresh)?;
    let path = format!("{base}/execute");
    // Retrying with the new target and the old revision must also fail. Otherwise
    // a stale handle error could mask a revision guard that accepts the old page.
    for target in [button(old)?, button(fresh)?] {
        let body = json!({
            "if_rev": old.rev, "if_url": old.url,
            "actions": [{"kind":"click", "handle":target}]
        });
        let (status, response) = request(&daemon.socket, &path, Some(&body)).await?;
        let progress: ExecutionProgress =
            serde_json::from_value(response["error"]["execution"].clone())?;
        if status != StatusCode::PRECONDITION_FAILED
            || progress.outcome != ExecutionOutcome::NotStarted
            || progress.error_code != Some(ErrorCode::PreconditionFailed)
            || progress.completed_steps != 0
        {
            return Err(
                format!("stale guard did not reject before dispatch: {status} {response}").into(),
            );
        }
    }
    if page.writes.load(Ordering::SeqCst) != 0 {
        return Err("stale observation dispatched a write".into());
    }
    page.release.cancel();
    let body = json!({
        "if_rev": fresh.rev, "if_url": fresh.url,
        "actions": [{"kind":"click", "handle":button(fresh)?}],
        "expect_text": format!("saved-{}", page.marker)
    });
    let response = data(&daemon.socket, &path, Some(&body)).await?;
    if response["execution"]["outcome"] != "confirmed" || page.writes.load(Ordering::SeqCst) != 1 {
        return Err(
            format!("expected exactly one confirmed write on the fresh page: {response}").into(),
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn restart_and_wake_do_not_reissue_the_previous_observation() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let checkpoint = async {
        let (base, _, _) = daemon.open_page(&page).await?;
        let old = observe(&daemon, &base).await?;
        data(
            &daemon.socket,
            &format!("{base}/hibernate"),
            Some(&json!({})),
        )
        .await?;
        Ok::<_, Box<dyn std::error::Error>>((base, old))
    }
    .await;
    daemon.stop().await?;
    let (base, old) = checkpoint?;
    let restarted = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let resume = format!("{base}/resume");
        // Skip the automatic snapshot on the first wake, then hibernate
        // again immediately. The counters must survive a no-observation cycle.
        data(&restarted.socket, &resume, Some(&json!({"snapshot":false}))).await?;
        data(
            &restarted.socket,
            &format!("{base}/hibernate"),
            Some(&json!({})),
        )
        .await?;
        let woke = data(&restarted.socket, &resume, Some(&json!({"snapshot":true}))).await?;
        let fresh = observe(&restarted, &base).await?;
        if woke["snapshot_rev"]
            .as_u64()
            .is_none_or(|rev| rev <= old.rev)
        {
            return Err(format!("resume reused the old revision: {woke}").into());
        }
        verify_guard(&restarted, &base, &page, &old, &fresh).await
    }
    .await;
    restarted.stop().await?;
    probe
}

#[tokio::test]
#[ignore = "requires dedicated real Chromium and daemon binaries"]
async fn full_eco_full_round_trip_retires_both_engines_observations() -> TestResult {
    let Some(chrome) = chrome()? else {
        return Ok(());
    };
    let home = private_home()?;
    let page = Fixture::start().await?;
    let daemon = Daemon::start(home.path(), &chrome).await?;
    let probe = async {
        let (base, _, _) = daemon.open_page(&page).await?;
        let old = observe(&daemon, &base).await?;
        let migrate = format!("{base}/migrate");
        data(
            &daemon.socket,
            &migrate,
            Some(&json!({"target_mode":"eco","target_engine":"native_http_eco"})),
        )
        .await?;
        let eco = observe(&daemon, &base).await?;
        check_sequence(&old, &eco)?;
        data(
            &daemon.socket,
            &migrate,
            Some(&json!({"target_mode":"full","target_engine":"chromium"})),
        )
        .await?;
        let fresh = observe(&daemon, &base).await?;
        check_sequence(&eco, &fresh)?;
        verify_guard(&daemon, &base, &page, &old, &fresh).await
    }
    .await;
    daemon.stop().await?;
    probe
}
