//! End-to-end integration tests for `sahasra-swarm`:
//! bounded Swarm scheduling, entitlement enforcement, retries/timeouts, cooperative
//! cancellation, `petgraph` DAG fan-out/fan-in, approval gates, crash-recovery checkpoints,
//! template redaction, Multi-Cursor sync bus, and the unified `SwarmOrchestrator` facade.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sahasra_core::{
    ActKind, CommercialFeature, DaemonEvent, Edition, EnclaveConfig, EnclavePolicyMode,
    EntitlementGate, HandId, HandKind, LicenseClaims, SwarmMeta, SwarmRunRequest, SwarmTaskFile,
    SwarmTaskSpec, SwarmTaskState,
};
use sahasra_swarm::{
    DagCheckpoint, DagNodeKind, DagNodeSpec, DagNodeStatus, DagRunState, DagRunner,
    FollowerDeliveryStatus, FollowerState, HandTaskExecutor, MockHandExecutor, MockTaskBehavior,
    MultiCursorBus, REDACTED_PLACEHOLDER, SemanticAction, SemanticTarget, SwarmError,
    SwarmOrchestrator, SwarmScheduler, SwarmSchedulerConfig, SyncGroupConfig, TemplateRenderer,
    VariableContext, WorkflowDag,
};
use tokio::sync::broadcast;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4().simple()));
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_task(id: &str, url: &str) -> SwarmTaskSpec {
    SwarmTaskSpec {
        id: id.to_owned(),
        name: Some(format!("Task {id}")),
        enclave: None,
        url: url.to_owned(),
        actions: vec![ActKind::WaitMs { ms: 10 }],
        timeout_secs: None,
    }
}

fn pro_entitlement_gate() -> EntitlementGate {
    EntitlementGate::from_verified_claims(LicenseClaims {
        license_id: "lic-pro-integration".to_owned(),
        edition: Edition::Pro,
        holder: "qa@sahasra.dev".to_owned(),
        seats: 1,
        issued_at: Utc::now(),
        expires_at: None,
        allowed_features: Vec::new(),
        major_version_cap: Some(1),
    })
}

fn browser_node(id: &str, url: &str, deps: &[&str]) -> DagNodeSpec {
    DagNodeSpec {
        id: id.to_owned(),
        name: Some(format!("Browser {id}")),
        kind: DagNodeKind::Browser {
            enclave: "research".to_owned(),
            url: url.to_owned(),
            actions: Vec::new(),
        },
        depends_on: deps.iter().copied().map(ToOwned::to_owned).collect(),
        timeout_ms: None,
        retry_max: 0,
    }
}

fn cli_node(
    id: &str,
    command: &[&str],
    env: BTreeMap<String, String>,
    deps: &[&str],
) -> DagNodeSpec {
    DagNodeSpec {
        id: id.to_owned(),
        name: Some(format!("CLI {id}")),
        kind: DagNodeKind::Cli {
            enclave: "research".to_owned(),
            command: command.iter().copied().map(ToOwned::to_owned).collect(),
            env,
        },
        depends_on: deps.iter().copied().map(ToOwned::to_owned).collect(),
        timeout_ms: None,
        retry_max: 0,
    }
}

fn approval_gate_node(id: &str, prompt: &str, deps: &[&str]) -> DagNodeSpec {
    DagNodeSpec {
        id: id.to_owned(),
        name: Some(format!("Approval {id}")),
        kind: DagNodeKind::ApprovalGate {
            prompt: prompt.to_owned(),
            required_reviewers: 1,
        },
        depends_on: deps.iter().copied().map(ToOwned::to_owned).collect(),
        timeout_ms: None,
        retry_max: 0,
    }
}

fn assert_no_secrets(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "secret leaked in text");
    }
}

fn drain_events(rx: &mut broadcast::Receiver<DaemonEvent>) -> Vec<DaemonEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

fn allowed_multi_cursor_enclave(name: &str) -> EnclaveConfig {
    let mut cfg = EnclaveConfig::default_for(name);
    cfg.policy.allow_multi_cursor = true;
    cfg
}

#[tokio::test]
async fn bounded_concurrency_entitlement_gating_and_daemon_events() -> TestResult {
    let executor = Arc::new(MockHandExecutor::new().with_default_delay_ms(25));
    let config = SwarmSchedulerConfig {
        community_max_concurrent_hands: 4,
        licensed_max_concurrent_hands: 16,
        event_channel_capacity: 256,
        ..SwarmSchedulerConfig::default()
    };

    let community_scheduler = SwarmScheduler::new(
        Arc::clone(&executor) as Arc<dyn HandTaskExecutor>,
        EntitlementGate::community(),
        config.clone(),
    );
    let mut event_rx = community_scheduler.subscribe_events();

    let tasks: Vec<SwarmTaskSpec> = (1..=10)
        .map(|i| sample_task(&format!("t{i:02}"), &format!("https://example.com/{i}")))
        .collect();

    // Community tier blocks concurrency exceeding community_max_concurrent_hands.
    let denied = community_scheduler
        .run(SwarmRunRequest {
            concurrency: 6,
            enclave: "research".to_owned(),
            tasks: tasks.clone(),
        })
        .await;
    let Err(SwarmError::EntitlementLimitExceeded {
        feature,
        current_edition,
        limit,
        requested,
        hint,
    }) = denied
    else {
        return Err("expected EntitlementLimitExceeded for community tier".into());
    };
    assert_eq!(feature, CommercialFeature::DeskAdvancedSwarmGrid);
    assert_eq!(current_edition, Edition::Community);
    assert_eq!(limit, 4);
    assert_eq!(requested, 6);
    assert!(!hint.is_empty());

    // Bounded Community run respects peak_concurrency <= 3 and preserves task order.
    let status = community_scheduler
        .run(SwarmRunRequest {
            concurrency: 3,
            enclave: "research".to_owned(),
            tasks: tasks.clone(),
        })
        .await?;
    assert_eq!(status.total, 10);
    assert_eq!(status.completed, 10);
    assert_eq!(status.failed, 0);
    assert_eq!(status.running, 0);
    assert!(executor.peak_concurrency() >= 2);
    assert!(executor.peak_concurrency() <= 3);
    assert_eq!(executor.active_count(), 0);
    let ordered_ids: Vec<&str> = status.results.iter().map(|r| r.task_id.as_str()).collect();
    assert_eq!(
        ordered_ids,
        [
            "t01", "t02", "t03", "t04", "t05", "t06", "t07", "t08", "t09", "t10"
        ]
    );

    let events = drain_events(&mut event_rx);
    assert!(
        events
            .iter()
            .any(|evt| matches!(evt, DaemonEvent::HandStateChanged { .. }))
    );
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record } if record.action == "swarm.start"
        )
    }));
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record }
                if record.action == "swarm.complete" && record.outcome == "succeeded"
        )
    }));

    // Pro license unlocks higher concurrency above the Community cap.
    executor.reset_metrics();
    let pro_scheduler = SwarmScheduler::new(
        Arc::clone(&executor) as Arc<dyn HandTaskExecutor>,
        pro_entitlement_gate(),
        config,
    );
    let pro_status = pro_scheduler
        .run(SwarmRunRequest {
            concurrency: 6,
            enclave: "research".to_owned(),
            tasks,
        })
        .await?;
    assert_eq!(pro_status.completed, 10);
    assert_eq!(pro_status.failed, 0);
    assert!(executor.peak_concurrency() > 4);
    assert!(executor.peak_concurrency() <= 6);

    Ok(())
}

#[tokio::test]
async fn exponential_backoff_retries_and_isolated_task_timeout() -> TestResult {
    let executor = Arc::new(MockHandExecutor::new());
    executor.set_behavior(
        "flaky-recover",
        MockTaskBehavior::FailNTimesThenSucceed {
            fail_times: 2,
            error_message: "transient cdp disconnect".to_owned(),
            retryable: true,
            delay_ms: 5,
            output: "recovered-on-third".to_owned(),
        },
    );
    executor.set_behavior(
        "fatal-denied",
        MockTaskBehavior::AlwaysFail {
            error_message: "enclave policy blocked".to_owned(),
            retryable: false,
            delay_ms: 5,
        },
    );
    executor.set_behavior("hang-timeout", MockTaskBehavior::SleepForever);
    executor.set_behavior(
        "healthy-sibling",
        MockTaskBehavior::Succeed {
            delay_ms: 10,
            output: "healthy-ok".to_owned(),
            snapshot_rev: 7,
            artifacts: BTreeMap::new(),
        },
    );

    let scheduler = SwarmScheduler::new(
        Arc::clone(&executor) as Arc<dyn HandTaskExecutor>,
        EntitlementGate::community(),
        SwarmSchedulerConfig {
            default_timeout_ms: 60,
            retry_max: 2,
            retry_base_backoff_ms: 10,
            retry_max_backoff_ms: 40,
            ..SwarmSchedulerConfig::default()
        },
    );

    let status = scheduler
        .run(SwarmRunRequest {
            concurrency: 4,
            enclave: "qa".to_owned(),
            tasks: vec![
                sample_task("flaky-recover", "https://example.com/flaky"),
                sample_task("fatal-denied", "https://example.com/fatal"),
                sample_task("hang-timeout", "https://example.com/hang"),
                sample_task("healthy-sibling", "https://example.com/ok"),
            ],
        })
        .await?;

    assert_eq!(status.total, 4);
    assert_eq!(status.completed, 2);
    assert_eq!(status.failed, 2);
    assert_eq!(status.running, 0);
    assert_eq!(executor.active_count(), 0);

    // Retryable task succeeded on attempt 3 with recorded attempts [1, 2, 3].
    assert_eq!(executor.attempts_for("flaky-recover"), 3);
    let recorded_attempts: Vec<u32> = executor
        .recorded_inputs("flaky-recover")
        .into_iter()
        .map(|inpt| inpt.attempt)
        .collect();
    assert_eq!(recorded_attempts, [1, 2, 3]);
    assert_eq!(status.results[0].state, SwarmTaskState::Succeeded);
    assert_eq!(
        status.results[0].output.as_deref(),
        Some("recovered-on-third")
    );

    // Non-retryable failure stopped immediately after 1 attempt.
    assert_eq!(executor.attempts_for("fatal-denied"), 1);
    assert_eq!(status.results[1].state, SwarmTaskState::Failed);
    assert!(
        status.results[1]
            .error
            .as_deref()
            .is_some_and(|err| err.contains("enclave policy blocked"))
    );

    // Timeout exhausted retries without impacting sibling tasks.
    assert_eq!(executor.attempts_for("hang-timeout"), 3);
    assert_eq!(status.results[2].state, SwarmTaskState::Failed);
    assert!(
        status.results[2]
            .error
            .as_deref()
            .is_some_and(|err| err.contains("timed out"))
    );

    // Healthy sibling completed cleanly.
    assert_eq!(executor.attempts_for("healthy-sibling"), 1);
    assert_eq!(status.results[3].state, SwarmTaskState::Succeeded);
    assert_eq!(status.results[3].output.as_deref(), Some("healthy-ok"));
    assert_eq!(status.results[3].snapshot_rev, Some(7));

    // Verify retryability taxonomy directly on SwarmError.
    assert!(
        SwarmError::TaskTimeout {
            task_id: "hang-timeout".to_owned(),
            timeout_ms: 60,
        }
        .is_retryable()
    );
    assert!(!SwarmError::Cancelled("sw-1".to_owned()).is_retryable());

    Ok(())
}

#[tokio::test]
async fn cooperative_cancellation_transitions_running_and_queued_tasks() -> TestResult {
    let executor = Arc::new(MockHandExecutor::new());
    for i in 1..=6 {
        executor.set_behavior(format!("slow-{i}"), MockTaskBehavior::SleepForever);
    }

    let scheduler = SwarmScheduler::new(
        Arc::clone(&executor) as Arc<dyn HandTaskExecutor>,
        EntitlementGate::community(),
        SwarmSchedulerConfig {
            default_timeout_ms: 30_000,
            retry_max: 0,
            ..SwarmSchedulerConfig::default()
        },
    );
    let mut event_rx = scheduler.subscribe_events();

    let tasks: Vec<SwarmTaskSpec> = (1..=6)
        .map(|i| {
            sample_task(
                &format!("slow-{i}"),
                &format!("https://slow.example.com/{i}"),
            )
        })
        .collect();
    let handle = scheduler.spawn_run(SwarmRunRequest {
        concurrency: 2,
        enclave: "qa".to_owned(),
        tasks,
    })?;
    let swarm_id = handle.swarm_id().to_owned();

    // Poll boundedly until worker slots are actively running.
    let mut observed_running = false;
    for _ in 0..50 {
        let live = scheduler.status(&swarm_id)?;
        if live.running > 0 && executor.active_count() > 0 {
            assert!(live.running <= 2);
            observed_running = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(observed_running, "expected tasks to enter Running state");

    // Cancel cooperatively; repeated cancel is idempotent and returns false.
    assert!(scheduler.cancel(&swarm_id)?);
    assert!(!scheduler.cancel(&swarm_id)?);

    let final_status = tokio::time::timeout(Duration::from_secs(3), handle.wait()).await??;
    assert_eq!(final_status.total, 6);
    assert_eq!(final_status.running, 0);
    assert_eq!(final_status.completed, 0);
    assert_eq!(final_status.failed, 0);
    assert_eq!(executor.active_count(), 0);
    assert!(
        final_status
            .results
            .iter()
            .all(|res| res.state == SwarmTaskState::Cancelled)
    );

    let events = drain_events(&mut event_rx);
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record } if record.action == "swarm.cancel"
        )
    }));
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record }
                if record.action == "swarm.complete" && record.outcome == "cancelled"
        )
    }));

    Ok(())
}

fn build_price_compare_dag() -> TestResult<WorkflowDag> {
    let mut cli_env = BTreeMap::new();
    cli_env.insert(
        "SKU_PAIR".to_owned(),
        "{{upstream.scrape-alpha.sku}}::{{upstream.scrape-beta.sku}}".to_owned(),
    );
    let analyze = cli_node(
        "analyze-diff",
        &[
            "diff-tool",
            "--alpha={{upstream.scrape-alpha.output}}",
            "--beta-price={{upstream.scrape-beta.price}}",
            "--alpha-sku={{upstream.scrape-alpha.artifacts.sku}}",
        ],
        cli_env,
        &["scrape-alpha", "scrape-beta"],
    );
    let publish = DagNodeSpec {
        id: "publish-report".to_owned(),
        name: Some("Publish report".to_owned()),
        kind: DagNodeKind::Browser {
            enclave: "research".to_owned(),
            url: "https://dashboard.example.com/report?summary={{upstream.analyze-diff.output}}"
                .to_owned(),
            actions: vec![ActKind::Type {
                handle: "@h1:e4".to_owned(),
                text: "Result: {{upstream.analyze-diff.output}}".to_owned(),
                submit: true,
            }],
        },
        depends_on: vec!["analyze-diff".to_owned()],
        timeout_ms: None,
        retry_max: 0,
    };

    Ok(WorkflowDag::from_nodes(
        "price-compare",
        vec![
            browser_node("scrape-alpha", "https://alpha.example.com", &[]),
            browser_node("scrape-beta", "https://beta.example.com", &[]),
            analyze,
            publish,
        ],
    )?)
}

fn configure_price_compare_executor(executor: &MockHandExecutor) {
    let mut alpha_artifacts = BTreeMap::new();
    alpha_artifacts.insert("sku".to_owned(), serde_json::json!("SKU-A1"));
    alpha_artifacts.insert("price".to_owned(), serde_json::json!(100));
    executor.set_behavior(
        "scrape-alpha",
        MockTaskBehavior::Succeed {
            delay_ms: 20,
            output: "alpha-100".to_owned(),
            snapshot_rev: 2,
            artifacts: alpha_artifacts,
        },
    );

    let mut beta_artifacts = BTreeMap::new();
    beta_artifacts.insert("sku".to_owned(), serde_json::json!("SKU-B2"));
    beta_artifacts.insert("price".to_owned(), serde_json::json!(95));
    executor.set_behavior(
        "scrape-beta",
        MockTaskBehavior::Succeed {
            delay_ms: 20,
            output: "beta-95".to_owned(),
            snapshot_rev: 3,
            artifacts: beta_artifacts,
        },
    );
    executor.set_behavior(
        "analyze-diff",
        MockTaskBehavior::Succeed {
            delay_ms: 5,
            output: "delta-5".to_owned(),
            snapshot_rev: 1,
            artifacts: BTreeMap::new(),
        },
    );
}

#[tokio::test]
async fn mixed_browser_and_cli_dag_fan_out_fan_in_injects_upstream_data() -> TestResult {
    let executor = Arc::new(MockHandExecutor::new());
    configure_price_compare_executor(&executor);
    let dag = build_price_compare_dag()?;

    let expected_waves = vec![
        vec!["scrape-alpha".to_owned(), "scrape-beta".to_owned()],
        vec!["analyze-diff".to_owned()],
        vec!["publish-report".to_owned()],
    ];
    assert_eq!(dag.topological_waves()?, expected_waves);

    let runner = DagRunner::new(Arc::clone(&executor) as Arc<dyn HandTaskExecutor>, 4)?;
    let outcome = runner.execute(&dag).await?;
    assert_eq!(outcome.state, DagRunState::Completed);
    assert_eq!(outcome.executed_waves, expected_waves);
    assert!(outcome.skipped_nodes.is_empty());

    let cli_inputs = executor.recorded_inputs("analyze-diff");
    let Some(cli_input) = cli_inputs.first() else {
        return Err("missing recorded input for analyze-diff".into());
    };
    assert_eq!(cli_input.kind, HandKind::Cli);
    assert_eq!(
        cli_input.command.as_deref(),
        Some(
            &[
                "diff-tool".to_owned(),
                "--alpha=alpha-100".to_owned(),
                "--beta-price=95".to_owned(),
                "--alpha-sku=SKU-A1".to_owned(),
            ][..]
        )
    );
    assert_eq!(
        cli_input
            .env
            .get("SAHASRA_UPSTREAM_SCRAPE_ALPHA_OUTPUT")
            .map(String::as_str),
        Some("alpha-100")
    );
    assert_eq!(
        cli_input
            .env
            .get("SAHASRA_UPSTREAM_SCRAPE_BETA_OUTPUT")
            .map(String::as_str),
        Some("beta-95")
    );
    assert_eq!(
        cli_input.env.get("SKU_PAIR").map(String::as_str),
        Some("SKU-A1::SKU-B2")
    );
    assert!(
        cli_input
            .env
            .contains_key("SAHASRA_UPSTREAM_SCRAPE_ALPHA_ARTIFACTS_JSON")
    );
    assert!(cli_input.env.contains_key("SAHASRA_UPSTREAM_JSON"));

    let publish_inputs = executor.recorded_inputs("publish-report");
    let Some(publish_input) = publish_inputs.first() else {
        return Err("missing recorded input for publish-report".into());
    };
    assert_eq!(publish_input.kind, HandKind::Browser);
    assert_eq!(
        publish_input.url.as_deref(),
        Some("https://dashboard.example.com/report?summary=delta-5")
    );
    assert_eq!(
        publish_input.actions,
        vec![ActKind::Type {
            handle: "@h1:e4".to_owned(),
            text: "Result: delta-5".to_owned(),
            submit: true,
        }]
    );

    Ok(())
}

#[test]
fn dag_rejects_self_loop_and_multi_node_cycles() -> TestResult {
    let self_loop = WorkflowDag::from_nodes(
        "self-loop",
        vec![browser_node("n1", "https://example.com", &["n1"])],
    );
    assert!(matches!(self_loop, Err(SwarmError::DagCycleDetected(_))));

    let three_cycle = WorkflowDag::from_nodes(
        "three-cycle",
        vec![
            browser_node("a", "https://example.com/a", &["c"]),
            browser_node("b", "https://example.com/b", &["a"]),
            browser_node("c", "https://example.com/c", &["b"]),
        ],
    );
    assert!(matches!(three_cycle, Err(SwarmError::DagCycleDetected(_))));

    // Incremental edge rollback preserves a valid DAG after rejecting a cycle-forming edge.
    let mut dag = WorkflowDag::new("incremental-cycle-check");
    dag.add_node(browser_node("a", "https://example.com/a", &[]))?;
    dag.add_node(browser_node("b", "https://example.com/b", &[]))?;
    dag.add_node(browser_node("c", "https://example.com/c", &[]))?;
    dag.add_edge("a", "b")?;
    dag.add_edge("b", "c")?;
    assert!(matches!(
        dag.add_edge("c", "a"),
        Err(SwarmError::DagCycleDetected(_))
    ));
    dag.validate()?;
    assert_eq!(
        dag.topological_waves()?,
        vec![
            vec!["a".to_owned()],
            vec!["b".to_owned()],
            vec!["c".to_owned()],
        ]
    );

    Ok(())
}

#[tokio::test]
async fn approval_gate_pause_reject_and_approve_resume() -> TestResult {
    let dag = WorkflowDag::from_nodes(
        "wire-transfer-workflow",
        vec![
            browser_node("prepare-invoice", "https://erp.example.com/invoices", &[]),
            approval_gate_node(
                "cfo-approval",
                "Approve transfer of $5,000?",
                &["prepare-invoice"],
            ),
            cli_node(
                "execute-transfer",
                &["transfer-cli", "--note={{upstream.cfo-approval.output}}"],
                BTreeMap::new(),
                &["cfo-approval"],
            ),
        ],
    )?;

    let executor = Arc::new(MockHandExecutor::new());
    let (event_tx, mut event_rx) = broadcast::channel(32);
    let runner = DagRunner::new(Arc::clone(&executor) as Arc<dyn HandTaskExecutor>, 2)?
        .with_event_sender(event_tx);

    // 1. Initial run pauses at the gate and emits DaemonEvent::TakeoverRequested.
    let paused = runner.execute(&dag).await?;
    assert_eq!(
        paused.state,
        DagRunState::PausedForApproval {
            pending_gates: vec!["cfo-approval".to_owned()],
        }
    );
    assert_eq!(executor.attempts_for("prepare-invoice"), 1);
    assert_eq!(executor.attempts_for("execute-transfer"), 0);
    let Some(gate_cp) = paused.checkpoint.nodes.get("cfo-approval") else {
        return Err("missing gate node in checkpoint".into());
    };
    assert_eq!(gate_cp.status, DagNodeStatus::WaitingApproval);

    assert!(drain_events(&mut event_rx).iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::TakeoverRequested {
                hand_id,
                requested_by,
                reason,
                ..
            } if hand_id.as_str() == "dag-gate:cfo-approval"
                && requested_by == "dag-runner"
                && reason == "Approve transfer of $5,000?"
        )
    }));

    // 2. Rejecting the gate halts without re-running upstream or downstream nodes.
    let mut rejected_ckpt = paused.checkpoint.clone();
    DagRunner::reject_gate(
        &mut rejected_ckpt,
        "cfo-approval",
        "sec-ops",
        "exceeds daily limit",
    )?;
    let rejected_outcome = runner.execute_from_checkpoint(&dag, rejected_ckpt).await?;
    assert_eq!(
        rejected_outcome.state,
        DagRunState::Rejected {
            gate_id: "cfo-approval".to_owned(),
            reason: "exceeds daily limit".to_owned(),
        }
    );
    assert_eq!(executor.attempts_for("prepare-invoice"), 1);
    assert_eq!(executor.attempts_for("execute-transfer"), 0);

    // 3. Approving and resuming skips completed nodes and runs the downstream CLI node.
    let mut approved_ckpt = paused.checkpoint;
    DagRunner::approve_gate(
        &mut approved_ckpt,
        "cfo-approval",
        "cfo@acme.io",
        Some("invoice-verified".to_owned()),
    )?;
    let completed = runner.execute_from_checkpoint(&dag, approved_ckpt).await?;
    assert_eq!(completed.state, DagRunState::Completed);
    assert_eq!(completed.skipped_nodes, vec!["prepare-invoice".to_owned()]);
    assert_eq!(executor.attempts_for("prepare-invoice"), 1);
    assert_eq!(executor.attempts_for("execute-transfer"), 1);

    let transfer_inputs = executor.recorded_inputs("execute-transfer");
    let Some(transfer_input) = transfer_inputs.first() else {
        return Err("missing recorded input for execute-transfer".into());
    };
    assert_eq!(
        transfer_input.command.as_deref(),
        Some(
            &[
                "transfer-cli".to_owned(),
                "--note=invoice-verified".to_owned()
            ][..]
        )
    );

    Ok(())
}

#[tokio::test]
async fn checkpoint_persistence_and_crash_recovery_skips_succeeded_nodes() -> TestResult {
    let dag = WorkflowDag::from_nodes(
        "crash-recovery-pipeline",
        vec![
            browser_node("fetch-a", "https://example.com/a", &[]),
            browser_node("fetch-b", "https://example.com/b", &[]),
            cli_node(
                "transform",
                &[
                    "transform",
                    "{{upstream.fetch-a.output}}",
                    "{{upstream.fetch-b.output}}",
                ],
                BTreeMap::new(),
                &["fetch-a", "fetch-b"],
            ),
            browser_node(
                "upload",
                "https://example.com/upload?payload={{upstream.transform.output}}",
                &["transform"],
            ),
        ],
    )?;

    let executor = Arc::new(MockHandExecutor::new());
    executor.set_behavior(
        "transform",
        MockTaskBehavior::AlwaysFail {
            error_message: "simulated crash during transform".to_owned(),
            retryable: false,
            delay_ms: 5,
        },
    );
    let runner = DagRunner::new(Arc::clone(&executor) as Arc<dyn HandTaskExecutor>, 4)?;

    // First run completes wave 0, fails wave 1, and never starts wave 2.
    let first = runner.execute(&dag).await?;
    assert_eq!(
        first.state,
        DagRunState::Failed {
            failed_nodes: vec!["transform".to_owned()],
        }
    );
    assert_eq!(executor.attempts_for("fetch-a"), 1);
    assert_eq!(executor.attempts_for("fetch-b"), 1);
    assert_eq!(executor.attempts_for("transform"), 1);
    assert_eq!(executor.attempts_for("upload"), 0);

    // Verify JSON pretty & compact roundtrip equality.
    let pretty_json = first.checkpoint.to_json_pretty()?;
    assert_eq!(DagCheckpoint::from_json(&pretty_json)?, first.checkpoint);
    let compact_json = first.checkpoint.to_json_compact()?;
    assert_eq!(DagCheckpoint::from_json(&compact_json)?, first.checkpoint);

    // Save checkpoint atomically to disk and reload from file.
    let temp_dir = TempDirGuard::new("sahasra-swarm-ckpt");
    let ckpt_path = temp_dir.path.join("runs").join("checkpoint.json");
    first.checkpoint.save_to_path(&ckpt_path)?;
    let loaded_ckpt = DagCheckpoint::load_from_path(&ckpt_path)?;
    assert_eq!(loaded_ckpt, first.checkpoint);
    assert!(loaded_ckpt.is_succeeded("fetch-a"));
    assert!(loaded_ckpt.is_succeeded("fetch-b"));

    // Clear failure and resume from disk checkpoint; succeeded nodes MUST NOT re-execute.
    executor.clear_behavior("transform");
    let resumed = runner.execute_from_checkpoint(&dag, loaded_ckpt).await?;
    assert_eq!(resumed.state, DagRunState::Completed);
    assert_eq!(
        resumed.skipped_nodes,
        vec!["fetch-a".to_owned(), "fetch-b".to_owned()]
    );
    assert_eq!(
        resumed.executed_waves,
        vec![vec!["transform".to_owned()], vec!["upload".to_owned()]]
    );
    assert_eq!(executor.attempts_for("fetch-a"), 1);
    assert_eq!(executor.attempts_for("fetch-b"), 1);
    assert_eq!(executor.attempts_for("transform"), 2);
    assert_eq!(executor.attempts_for("upload"), 1);

    // Resumed transform still received preserved upstream outputs from the persisted checkpoint.
    let transform_inputs = executor.recorded_inputs("transform");
    let Some(resumed_transform_input) = transform_inputs.last() else {
        return Err("missing recorded input for resumed transform".into());
    };
    assert_eq!(
        resumed_transform_input.command.as_deref(),
        Some(
            &[
                "transform".to_owned(),
                "ok:fetch-a".to_owned(),
                "ok:fetch-b".to_owned(),
            ][..]
        )
    );

    Ok(())
}

#[test]
fn template_renderer_substitutes_variables_and_redacts_secrets_everywhere() -> TestResult {
    let renderer = TemplateRenderer::new();
    let ctx = VariableContext::new()
        .with_email("alice@acme.io")
        .with_totp("839201")
        .with_plain("region", "eu-west-1")
        .with_secret("api_key", "sk_live_topsecret42");

    let template =
        "email={{ email }} totp={{totp}} region={{region}} key={{api_key}} esc=\\{\\{literal\\}\\}";
    let extracted = TemplateRenderer::extract_variables(template)?;
    assert_eq!(extracted, ["email", "totp", "region", "api_key"]);

    let output = renderer.render(template, &ctx)?;
    assert_eq!(
        output.resolved(),
        "email=alice@acme.io totp=839201 region=eu-west-1 key=sk_live_topsecret42 esc={{literal}}"
    );
    assert_eq!(
        output.redacted(),
        "email=alice@acme.io totp=[REDACTED] region=eu-west-1 key=[REDACTED] esc={{literal}}"
    );
    assert!(output.has_secrets());
    assert_eq!(output.redacted_keys, ["totp", "api_key"]);

    // Display and Debug output on RenderedTemplate and VariableContext never leak secrets.
    for safe_repr in [
        format!("{output}"),
        format!("{output:?}"),
        format!("{ctx:?}"),
    ] {
        assert!(safe_repr.contains(REDACTED_PLACEHOLDER));
        assert_no_secrets(&safe_repr, &["839201", "sk_live_topsecret42"]);
    }

    // MissingTemplateVariable error preserves non-secret context while redacting all secrets.
    let missing = renderer.render("{{email}} {{totp}} {{api_key}} {{missing_pin}}", &ctx);
    let Err(SwarmError::MissingTemplateVariable {
        variable,
        redacted_template,
    }) = missing
    else {
        return Err("expected MissingTemplateVariable error".into());
    };
    assert_eq!(variable, "missing_pin");
    assert!(redacted_template.contains("alice@acme.io"));
    assert!(redacted_template.contains(REDACTED_PLACEHOLDER));
    assert!(redacted_template.contains("{{missing_pin}}"));
    assert_no_secrets(&redacted_template, &["839201", "sk_live_topsecret42"]);

    Ok(())
}

fn assert_enclave_policy_denials(bus: &MultiCursorBus, group_id: &str) {
    let mut human_only = EnclaveConfig::default_for("banking");
    human_only.policy.mode = EnclavePolicyMode::HumanOnly;
    human_only.policy.allow_multi_cursor = true;
    assert!(matches!(
        bus.add_follower(
            group_id,
            HandId::new("h-blocked-1"),
            Some(&human_only),
            VariableContext::new(),
        ),
        Err(SwarmError::MultiCursorPolicyDenied { .. })
    ));

    let default_enclave = EnclaveConfig::default_for("default-qa");
    assert!(matches!(
        bus.add_follower(
            group_id,
            HandId::new("h-blocked-2"),
            Some(&default_enclave),
            VariableContext::new(),
        ),
        Err(SwarmError::MultiCursorPolicyDenied { .. })
    ));
}

#[tokio::test]
async fn multicursor_policy_enforcement_secret_isolation_and_follower_opt_out() -> TestResult {
    let (event_tx, mut event_rx) = broadcast::channel(32);
    let bus = MultiCursorBus::with_daemon_events(event_tx);
    bus.create_group(SyncGroupConfig::new("mfa-sync", HandId::new("h0")).with_jitter(10, 30))?;
    assert_enclave_policy_denials(&bus, "mfa-sync");

    let allowed = allowed_multi_cursor_enclave("qa-fleet");
    for (hand, email, totp) in [
        ("h3", "u3@acme.io", "555666"),
        ("h1", "u1@acme.io", "111222"),
        ("h2", "u2@acme.io", "333444"),
    ] {
        bus.add_follower(
            "mfa-sync",
            HandId::new(hand),
            Some(&allowed),
            VariableContext::new().with_email(email).with_totp(totp),
        )?;
    }

    let mut group_rx = bus.subscribe_group("mfa-sync")?;
    let action = SemanticAction::Type {
        target: SemanticTarget::by_role_name("textbox", "2FA Code"),
        text_template: "{{email}}/{{totp}}".to_owned(),
        submit: true,
    };
    let secrets = ["111222", "333444", "555666"];

    let r1 = bus.broadcast_action("mfa-sync", &action)?;
    assert_eq!(
        (r1.total_followers, r1.delivered, r1.skipped, r1.failed),
        (3, 3, 0, 0)
    );
    let receipt_json = serde_json::to_string(&r1)?;
    assert_no_secrets(&receipt_json, &secrets);
    assert!(receipt_json.contains(REDACTED_PLACEHOLDER));

    for (expected_hand, expected_text, secret) in [
        ("h1", "u1@acme.io/111222", "111222"),
        ("h2", "u2@acme.io/333444", "333444"),
        ("h3", "u3@acme.io/555666", "555666"),
    ] {
        let dispatch = group_rx.recv().await?;
        assert_eq!(dispatch.follower.as_str(), expected_hand);
        assert!((10..=30).contains(&dispatch.jitter_ms));
        assert!(!dispatch.resolved.redacted_summary.contains(secret));
        let SemanticAction::Type { text_template, .. } = dispatch.resolved.action else {
            return Err("expected resolved SemanticAction::Type".into());
        };
        assert_eq!(text_template, expected_text);
    }

    let DaemonEvent::AuditLogged { record } = event_rx.recv().await? else {
        return Err("expected DaemonEvent::AuditLogged from MultiCursorBus".into());
    };
    let audit_json = serde_json::to_string(&record)?;
    assert_no_secrets(&audit_json, &secrets);
    assert!(audit_json.contains(REDACTED_PLACEHOLDER));

    // Per-follower pause & takeover opt-out isolates h2/h3 without breaking h1.
    bus.pause_follower("mfa-sync", &HandId::new("h2"))?;
    bus.enter_takeover("mfa-sync", &HandId::new("h3"))?;
    assert_eq!(
        bus.follower_state("mfa-sync", &HandId::new("h2"))?,
        FollowerState::Paused
    );
    assert_eq!(
        bus.follower_state("mfa-sync", &HandId::new("h3"))?,
        FollowerState::Takeover
    );

    let r2 = bus.broadcast_action("mfa-sync", &action)?;
    assert_eq!((r2.delivered, r2.skipped, r2.failed), (1, 2, 0));
    assert_eq!(r2.followers[0].status, FollowerDeliveryStatus::Delivered);
    assert_eq!(
        r2.followers[1].status,
        FollowerDeliveryStatus::SkippedPaused
    );
    assert_eq!(
        r2.followers[2].status,
        FollowerDeliveryStatus::SkippedTakeover
    );
    assert_eq!(group_rx.recv().await?.follower, HandId::new("h1"));
    assert!(group_rx.try_recv().is_err());

    // Resuming both followers restores full fan-out.
    bus.resume_follower("mfa-sync", &HandId::new("h2"))?;
    bus.resume_follower("mfa-sync", &HandId::new("h3"))?;
    let r3 = bus.broadcast_action("mfa-sync", &action)?;
    assert_eq!((r3.delivered, r3.skipped, r3.failed), (3, 0, 0));

    Ok(())
}

fn assert_shared_bus_events(events: &[DaemonEvent]) -> TestResult {
    assert!(
        events
            .iter()
            .any(|evt| matches!(evt, DaemonEvent::HandStateChanged { .. }))
    );
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record } if record.actor == "swarm-scheduler"
        )
    }));
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::TakeoverRequested { requested_by, .. } if requested_by == "dag-runner"
        )
    }));
    assert!(events.iter().any(|evt| {
        matches!(
            evt,
            DaemonEvent::AuditLogged { record } if record.actor == "multi-cursor-bus"
        )
    }));

    let all_events_json = serde_json::to_string(events)?;
    assert_no_secrets(&all_events_json, &["909090"]);
    Ok(())
}

#[tokio::test]
async fn swarm_orchestrator_facade_unifies_shared_daemon_event_bus() -> TestResult {
    let executor = Arc::new(MockHandExecutor::new().with_default_delay_ms(5));
    let orchestrator = SwarmOrchestrator::new(
        Arc::clone(&executor) as Arc<dyn HandTaskExecutor>,
        EntitlementGate::community(),
        SwarmSchedulerConfig {
            event_channel_capacity: 256,
            ..SwarmSchedulerConfig::default()
        },
    )?;
    let mut events_rx = orchestrator.subscribe_events();
    assert_eq!(orchestrator.scheduler().max_allowed_concurrency(), 8);

    // 1. Swarm manifest & direct request via facade.
    let manifest = SwarmTaskFile {
        schema_version: 1,
        swarm: SwarmMeta {
            name: "facade-smoke".to_owned(),
            default_enclave: "qa".to_owned(),
            concurrency: 2,
            ..SwarmMeta::default()
        },
        tasks: vec![
            sample_task("m1", "https://example.com/1"),
            sample_task("m2", "https://example.com/2"),
        ],
    };
    let manifest_status = orchestrator.run_manifest(&manifest).await?;
    assert_eq!(manifest_status.completed, 2);
    assert_eq!(
        orchestrator
            .swarm_status(&manifest_status.swarm_id)?
            .completed,
        2
    );

    let direct_status = orchestrator
        .run_swarm(SwarmRunRequest {
            concurrency: 1,
            enclave: "qa".to_owned(),
            tasks: vec![sample_task("d1", "https://example.com/direct")],
        })
        .await?;
    assert_eq!(direct_status.completed, 1);

    // 2. Workflow DAG with approval gate pause + resume via facade.
    let dag = WorkflowDag::from_nodes(
        "facade-dag",
        vec![
            browser_node("step-1", "https://example.com/step1", &[]),
            approval_gate_node("gate-1", "Proceed with facade deploy?", &["step-1"]),
            cli_node("step-2", &["echo", "done"], BTreeMap::new(), &["gate-1"]),
        ],
    )?;
    let paused = orchestrator.run_dag(&dag).await?;
    assert!(matches!(
        paused.state,
        DagRunState::PausedForApproval { .. }
    ));
    let mut ckpt = paused.checkpoint;
    DagRunner::approve_gate(&mut ckpt, "gate-1", "ops", Some("approved".to_owned()))?;
    assert_eq!(
        orchestrator.resume_dag(&dag, ckpt).await?.state,
        DagRunState::Completed
    );

    // 3. Multi-Cursor broadcast via facade.
    let enclave = allowed_multi_cursor_enclave("qa");
    orchestrator
        .multicursor()
        .create_group(SyncGroupConfig::new("facade-sync", HandId::new("h0")))?;
    orchestrator.multicursor().add_follower(
        "facade-sync",
        HandId::new("h1"),
        Some(&enclave),
        VariableContext::new()
            .with_email("ops@acme.io")
            .with_totp("909090"),
    )?;
    let _group_rx = orchestrator.multicursor().subscribe_group("facade-sync")?;
    let receipt = orchestrator.multicursor().broadcast_action(
        "facade-sync",
        &SemanticAction::Type {
            target: SemanticTarget::by_selector("input[name=otp]"),
            text_template: "{{totp}}".to_owned(),
            submit: true,
        },
    )?;
    assert_eq!(receipt.delivered, 1);

    assert_shared_bus_events(&drain_events(&mut events_rx))
}
