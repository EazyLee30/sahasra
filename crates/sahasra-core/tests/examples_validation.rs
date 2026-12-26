//! Integration tests validating every configuration, enclave, swarm, and MCP
//! example under `examples/` against `sahasra-core` strict schemas and security invariants.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use sahasra_core::{
    ActKind, AuditLogLevel, AuthContext, BrowserEngine, CURRENT_SCHEMA_VERSION, CallerSource,
    DefaultPolicyHook, EnclaveConfig, EnclavePolicyMode, EngineMode, ErrorCode, GlobalConfig,
    InteractionMode, IsolationLevel, MigrationPolicy, OverflowMode, PolicyAction, PolicyDecision,
    PolicyEnforcementHook, RoutingMode, SwarmTaskFile,
};

struct NoopWake;

impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

fn poll_ready<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(future);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("expected zero-IO policy future to resolve immediately"),
    }
}

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn read_example(rel_path: &str) -> String {
    let full_path = examples_root().join(rel_path);
    fs::read_to_string(&full_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", full_path.display()))
}

fn list_files_with_ext(rel_dir: &str, ext: &str) -> Vec<PathBuf> {
    let dir = examples_root().join(rel_dir);
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("failed to read directory {}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file() && path.extension().and_then(|s| s.to_str()) == Some(ext))
        .collect();
    paths.sort();
    paths
}

#[test]
fn example_global_config_parses_and_validates() {
    let raw = read_example("config.toml");
    let cfg = GlobalConfig::from_toml_str(&raw).expect("examples/config.toml must parse cleanly");

    assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(cfg.max_ram_mb >= 128);
    assert!(cfg.max_concurrent_hands >= 1);
    assert!(!cfg.default_enclave.is_empty());
    assert_eq!(cfg.overflow_mode, OverflowMode::LocalOnly);

    let roundtrip = GlobalConfig::from_toml_str(&cfg.to_toml_string().unwrap()).unwrap();
    assert_eq!(roundtrip, cfg);
}

#[test]
fn all_example_enclaves_parse_and_roundtrip() {
    let files = list_files_with_ext("enclaves", "toml");
    let names: BTreeSet<String> = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    for expected in [
        "work.toml",
        "supervised-ops.toml",
        "personal-human-only.toml",
    ] {
        assert!(
            names.contains(expected),
            "missing required enclave example `{expected}`"
        );
    }

    for path in files {
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let cfg = EnclaveConfig::from_toml_str(&raw)
            .unwrap_or_else(|err| panic!("failed to validate {}: {err}", path.display()));
        let roundtrip = EnclaveConfig::from_toml_str(&cfg.to_toml_string().unwrap()).unwrap();
        assert_eq!(roundtrip, cfg);
    }
}

#[test]
fn work_enclave_enforces_autonomous_l2_defaults() {
    let cfg = EnclaveConfig::from_toml_str(&read_example("enclaves/work.toml")).unwrap();
    assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(cfg.enclave.name, "work");
    assert_eq!(cfg.engine.engine_mode, EngineMode::Full);
    assert_eq!(cfg.engine.driver, BrowserEngine::Chromium);
    assert_eq!(cfg.network.isolation_level, IsolationLevel::L2);
    assert_eq!(cfg.network.routing_mode, RoutingMode::Direct);
    assert_eq!(cfg.network.audit_log, AuditLogLevel::Metadata);
    assert!(!cfg.network.strict_isolation);
    assert!(cfg.network.effective_shared_asset_cache());
    assert!(!cfg.network.allow_domains.is_empty());
    assert!(!cfg.network.deny_domains.is_empty());
    assert_eq!(cfg.policy.mode, EnclavePolicyMode::Autonomous);

    let hook = DefaultPolicyHook;
    let auth = AuthContext::local_community("claude-code");
    assert!(hook.is_enclave_visible(CallerSource::McpAgent, &cfg));
    let decision = poll_ready(hook.evaluate(
        &auth,
        CallerSource::McpAgent,
        &cfg,
        &PolicyAction::Navigate {
            url: "https://docs.rs/sahasra-core".to_owned(),
        },
    ))
    .unwrap();
    assert_eq!(decision, PolicyDecision::Allow);
}

#[test]
fn supervised_ops_enclave_requires_approval_on_sensitive_urls_and_actions() {
    let cfg = EnclaveConfig::from_toml_str(&read_example("enclaves/supervised-ops.toml")).unwrap();
    assert_eq!(cfg.enclave.name, "supervised-ops");
    assert_eq!(cfg.engine.engine_mode, EngineMode::Full);
    assert_eq!(cfg.engine.driver, BrowserEngine::Chromium);
    assert_eq!(cfg.engine.interaction_mode, InteractionMode::Observe);
    assert_eq!(
        cfg.engine.migration_policy,
        MigrationPolicy::RequireFullFromStart
    );
    assert!(cfg.network.strict_isolation);
    assert!(!cfg.network.effective_shared_asset_cache());
    assert_eq!(cfg.policy.mode, EnclavePolicyMode::Supervised);
    assert!(!cfg.policy.allow_multi_cursor);
    assert!(cfg.policy.pause_on_actions.iter().any(|a| a == "submit"));
    assert!(cfg.policy.pause_on_actions.iter().any(|a| a == "delete"));

    let hook = DefaultPolicyHook;
    let auth = AuthContext::local_community("claude-code");
    assert!(hook.is_enclave_visible(CallerSource::McpAgent, &cfg));

    // Checkout and billing URLs must pause for human approval / Zero-restart Takeover
    for sensitive_url in [
        "https://shop.example.com/cart/checkout?step=2",
        "https://app.example.com/org/settings/billing",
    ] {
        let decision = poll_ready(hook.evaluate(
            &auth,
            CallerSource::McpAgent,
            &cfg,
            &PolicyAction::Navigate {
                url: sensitive_url.to_owned(),
            },
        ))
        .unwrap();
        assert!(
            matches!(decision, PolicyDecision::RequireApproval { .. }),
            "expected RequireApproval for `{sensitive_url}`, got {decision:?}"
        );
    }

    // Destructive / submit actions must also require approval
    for action_name in ["submit", "delete"] {
        let decision = poll_ready(hook.evaluate(
            &auth,
            CallerSource::McpAgent,
            &cfg,
            &PolicyAction::ExecuteAction {
                action_name: action_name.to_owned(),
                url: None,
            },
        ))
        .unwrap();
        assert!(
            matches!(decision, PolicyDecision::RequireApproval { .. }),
            "expected RequireApproval for action `{action_name}`, got {decision:?}"
        );
    }

    // Non-sensitive navigation stays allowed
    let safe_decision = poll_ready(hook.evaluate(
        &auth,
        CallerSource::McpAgent,
        &cfg,
        &PolicyAction::Navigate {
            url: "https://status.example.com/incidents".to_owned(),
        },
    ))
    .unwrap();
    assert_eq!(safe_decision, PolicyDecision::Allow);

    // Multi-cursor sync is blocked when allow_multi_cursor = false
    let sync_err = poll_ready(hook.enforce(
        &auth,
        CallerSource::HumanLocal,
        &cfg,
        &PolicyAction::MultiCursorSync,
    ))
    .unwrap_err();
    assert_eq!(sync_err.code(), ErrorCode::PolicyDenied);
}

#[test]
fn personal_human_only_enclave_enforces_mcp_invisibility_and_strict_isolation() {
    let cfg =
        EnclaveConfig::from_toml_str(&read_example("enclaves/personal-human-only.toml")).unwrap();
    assert_eq!(cfg.enclave.name, "personal-human-only");
    assert_eq!(cfg.policy.mode, EnclavePolicyMode::HumanOnly);
    assert!(cfg.network.strict_isolation);
    assert!(!cfg.policy.allow_multi_cursor);
    assert!(!cfg.network.effective_shared_asset_cache());

    // Even if shared_asset_cache were toggled on, strict_isolation unconditionally disables it
    let mut with_cache_flag = cfg.clone();
    with_cache_flag.network.shared_asset_cache = true;
    assert!(!with_cache_flag.network.effective_shared_asset_cache());

    let hook = DefaultPolicyHook;
    let auth = AuthContext::local_community("local-user");

    assert!(!hook.is_enclave_visible(CallerSource::McpAgent, &cfg));
    assert!(!hook.is_enclave_visible(CallerSource::ExternalApi, &cfg));
    assert!(hook.is_enclave_visible(CallerSource::HumanLocal, &cfg));

    for action in [
        PolicyAction::ListEnclave,
        PolicyAction::CreateHand,
        PolicyAction::Navigate {
            url: "https://bank.example.com".to_owned(),
        },
    ] {
        let err = poll_ready(hook.enforce(&auth, CallerSource::McpAgent, &cfg, &action))
            .expect_err("MCP callers must be denied access to human_only enclaves");
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
    }

    // Even local humans cannot attach human_only enclaves to MultiCursorSync
    let mc_err = poll_ready(hook.enforce(
        &auth,
        CallerSource::HumanLocal,
        &cfg,
        &PolicyAction::MultiCursorSync,
    ))
    .unwrap_err();
    assert_eq!(mc_err.code(), ErrorCode::PolicyDenied);
}

#[test]
fn example_swarm_competitor_research_parses_six_tasks_and_all_act_kinds() {
    let raw = read_example("swarms/competitor-research.toml");
    let manifest = SwarmTaskFile::from_toml_str(&raw)
        .expect("examples/swarms/competitor-research.toml must parse cleanly");

    assert_eq!(manifest.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(manifest.swarm.name, "competitor-research");
    assert_eq!(manifest.swarm.default_enclave, "work");
    assert_eq!(manifest.swarm.concurrency, 6);
    assert_eq!(manifest.tasks.len(), 6);

    let mut seen_kinds = BTreeSet::new();
    for task in &manifest.tasks {
        assert!(!task.actions.is_empty(), "task `{}` needs actions", task.id);
        for action in &task.actions {
            let kind = match action {
                ActKind::Navigate { .. } => "navigate",
                ActKind::Click { .. } => "click",
                ActKind::PointerClick { .. } => "pointer_click",
                ActKind::FillDigits { .. } => "fill_digits",
                ActKind::WaitForValue { .. } => "wait_for_value",
                ActKind::Drag { .. } => "drag",
                ActKind::Type { .. } => "type",
                ActKind::Fill { .. } => "fill",
                ActKind::Clear { .. } => "clear",
                ActKind::Check { .. } => "check",
                ActKind::Uncheck { .. } => "uncheck",
                ActKind::Focus { .. } => "focus",
                ActKind::DoubleClick { .. } => "double_click",
                ActKind::Key { .. } => "key",
                ActKind::WaitMs { .. } => "wait_ms",
                ActKind::Eval { .. } => "eval",
                ActKind::Hover { .. } => "hover",
                ActKind::Select { .. } => "select",
                ActKind::Scroll { .. } => "scroll",
                ActKind::WaitForText { .. } => "wait_for_text",
                ActKind::WaitForUrl { .. } => "wait_for_url",
                ActKind::WaitForSelector { .. } => "wait_for_selector",
                ActKind::Upload { .. } => "upload",
            };
            seen_kinds.insert(kind);
        }
    }

    for required_kind in ["navigate", "click", "type", "key", "wait_ms", "eval"] {
        assert!(
            seen_kinds.contains(required_kind),
            "competitor-research.toml should exercise ActKind::{required_kind}"
        );
    }

    let roundtrip = SwarmTaskFile::from_toml_str(&manifest.to_toml_string().unwrap()).unwrap();
    assert_eq!(roundtrip, manifest);
}

#[test]
fn all_example_mcp_configs_are_valid_json_with_sahasra_server() {
    let files = list_files_with_ext("mcp", "json");
    let names: BTreeSet<String> = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    for expected in ["claude-code.json", "codex.json"] {
        assert!(
            names.contains(expected),
            "missing required MCP example `{expected}`"
        );
    }

    for path in files {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let value: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("invalid JSON in {}: {err}", path.display()));

        let server = value
            .get("mcpServers")
            .and_then(|servers| servers.get("sahasra"))
            .unwrap_or_else(|| panic!("{} must define `mcpServers.sahasra`", path.display()));

        assert_eq!(
            server.get("command").and_then(serde_json::Value::as_str),
            Some("sahasra"),
            "{} must invoke `sahasra`",
            path.display()
        );

        let args: Vec<&str> = server
            .get("args")
            .and_then(serde_json::Value::as_array)
            .expect("`mcpServers.sahasra.args` must be a JSON array")
            .iter()
            .map(|v| v.as_str().expect("args entries must be strings"))
            .collect();

        assert_eq!(
            args,
            vec!["mcp", "--client-name", stem.as_str()],
            "unexpected MCP args in {}",
            path.display()
        );
    }
}
