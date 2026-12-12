//! Integration tests for Stage 3 Track (b): Eco lightweight engine discovery,
//! engine-specific launch args, `R-11` Lite Profile Chromium fallback, BYOB Lightpanda
//! audit metadata, migration policy enforcement, and takeover guards.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::{
    AuditRecord, AuditSink, AuthContext, BrowserEngine, CallerSource, CreateHandRequest,
    EnclaveConfig, EngineMode, ErrorCode, GlobalConfig, HandState, InteractionMode,
    MigrationPolicy, SahasraError, SahasraPaths,
};
use sahasra_proto::{
    EcoFallbackReason, EcoPageSignals, EcoRoutingPolicy, LITE_CHROMIUM_PROFILE_FLAGS,
};
use sahasra_runtime::{
    DiscoverySource, EcoDiscoveryEnv, FakeMemorySampler, FakeProcessLauncher, PauseReason,
    RamGovernorConfig, RuntimeSupervisor, SAHASRA_CHROMIUM_BIN_ENV, SAHASRA_LIGHTPANDA_BIN_ENV,
    SAHASRA_MOLI_BIN_ENV, SAHASRA_OBSCURA_BIN_ENV, resolve_eco_engine_target_with,
};
use tempfile::{TempDir, tempdir};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Default)]
struct RecordingAuditSink {
    records: Arc<Mutex<Vec<AuditRecord>>>,
}

impl RecordingAuditSink {
    fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn find_action(&self, action: &str) -> Vec<AuditRecord> {
        self.records()
            .into_iter()
            .filter(|rec| rec.action == action && rec.outcome == "ok")
            .collect()
    }
}

#[async_trait]
impl AuditSink for RecordingAuditSink {
    async fn record(&self, event: &AuditRecord) -> Result<(), SahasraError> {
        let mut guard = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        guard.push(event.clone());
        Ok(())
    }
}

#[derive(Debug)]
struct EcoHarness {
    _tmp: TempDir,
    paths: SahasraPaths,
    supervisor: RuntimeSupervisor,
    launcher: Arc<FakeProcessLauncher>,
    audit: Arc<RecordingAuditSink>,
}

fn create_fake_executable(
    dir: &Path,
    name: &str,
    executable: bool,
) -> Result<PathBuf, std::io::Error> {
    let path = dir.join(name);
    fs::write(&path, b"#!/bin/sh\nexit 0\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(path)
}

fn build_eco_harness(
    env: EcoDiscoveryEnv,
    policy: EcoRoutingPolicy,
) -> Result<EcoHarness, Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let paths = SahasraPaths::from_home(tmp.path().join(".sahasra"));
    let launcher = Arc::new(FakeProcessLauncher::new());
    let sampler = Arc::new(FakeMemorySampler::new());
    let audit = Arc::new(RecordingAuditSink::default());

    let supervisor = RuntimeSupervisor::builder(GlobalConfig::default(), paths.clone())
        .with_ram_governor_config(RamGovernorConfig::default())
        .with_memory_sampler(Arc::clone(&sampler) as Arc<dyn sahasra_runtime::MemorySampler>)
        .with_process_launcher(Arc::clone(&launcher) as Arc<dyn sahasra_runtime::ProcessLauncher>)
        .with_audit_sink(Arc::clone(&audit) as Arc<dyn AuditSink>)
        .with_eco_discovery_env(env)
        .with_eco_routing_policy(policy)
        .with_grace_shutdown_timeout(Duration::from_millis(50))
        .build()?;

    Ok(EcoHarness {
        _tmp: tmp,
        paths,
        supervisor,
        launcher,
        audit,
    })
}

fn eco_create_request(
    name: &str,
    enclave: &str,
    interaction_mode: InteractionMode,
) -> CreateHandRequest {
    CreateHandRequest {
        name: name.to_owned(),
        enclave: enclave.to_owned(),
        url: Some("https://docs.example.com".to_owned()),
        engine_mode: EngineMode::Eco,
        engine: None,
        interaction_mode,
    }
}

#[tokio::test]
async fn obscura_and_moli_discovery_emit_engine_specific_cli_args() -> TestResult {
    let bin_dir = tempdir()?;
    let obscura_bin = create_fake_executable(bin_dir.path(), "obscura", true)?;
    let moli_bin = create_fake_executable(bin_dir.path(), "moli", true)?;
    let auth = AuthContext::local_community("local-user");

    // 1. SAHASRA_OBSCURA_BIN -> Obscura serve args
    let obscura_harness = build_eco_harness(
        EcoDiscoveryEnv {
            obscura_bin: Some(obscura_bin.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        },
        EcoRoutingPolicy::default(),
    )?;
    let obscura_hand = obscura_harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("obscura-worker", "default", InteractionMode::Headless),
        )
        .await?;
    assert_eq!(obscura_hand.engine_mode, EngineMode::Eco);
    assert_eq!(obscura_hand.engine, BrowserEngine::Obscura);

    let obscura_specs = obscura_harness.launcher.launched_specs();
    assert_eq!(obscura_specs.len(), 1);
    assert_eq!(obscura_specs[0].binary, obscura_bin);
    assert_eq!(obscura_specs[0].engine, BrowserEngine::Obscura);
    assert!(!obscura_specs[0].lite_profile);
    let obscura_args = obscura_specs[0].build_args_for_engine();
    assert_eq!(obscura_args[0], "serve");
    assert_eq!(obscura_args[1], "--host");
    assert_eq!(obscura_args[2], "127.0.0.1");
    assert_eq!(obscura_args[3], "--port");
    assert_eq!(obscura_args[5], "--user-data-dir");
    assert_eq!(
        obscura_args[6],
        obscura_specs[0].user_data_dir.display().to_string()
    );

    let obscura_audits = obscura_harness.audit.find_action("hand.create");
    assert_eq!(obscura_audits.len(), 1);
    assert_eq!(obscura_audits[0].metadata["requested_engine"], "obscura");
    assert_eq!(obscura_audits[0].metadata["resolved_engine"], "obscura");
    assert_eq!(obscura_audits[0].metadata["engine"], "obscura");
    assert_eq!(obscura_audits[0].metadata["engine_mode"], "eco");
    assert_eq!(obscura_audits[0].metadata["lite_profile_fallback"], false);
    assert_eq!(obscura_audits[0].metadata["byob_agpl_external"], false);

    // 2. SAHASRA_MOLI_BIN -> Moli headless CLI args
    let moli_harness = build_eco_harness(
        EcoDiscoveryEnv {
            moli_bin: Some(moli_bin.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        },
        EcoRoutingPolicy::default(),
    )?;
    let moli_hand = moli_harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("moli-worker", "default", InteractionMode::Headless),
        )
        .await?;
    assert_eq!(moli_hand.engine_mode, EngineMode::Eco);
    assert_eq!(moli_hand.engine, BrowserEngine::Moli);

    let moli_specs = moli_harness.launcher.launched_specs();
    assert_eq!(moli_specs.len(), 1);
    assert_eq!(moli_specs[0].binary, moli_bin);
    assert_eq!(moli_specs[0].engine, BrowserEngine::Moli);
    assert!(!moli_specs[0].lite_profile);
    let moli_args = moli_specs[0].build_args_for_engine();
    assert_eq!(moli_args[0], "--headless");
    assert!(moli_args[1].starts_with("--remote-debugging-port="));
    assert_eq!(
        moli_args[2],
        format!("--user-data-dir={}", moli_specs[0].user_data_dir.display())
    );

    Ok(())
}

#[tokio::test]
async fn lightpanda_byob_discovery_sets_agpl_audit_metadata_without_chromium_flags() -> TestResult {
    let bin_dir = tempdir()?;
    let lightpanda_bin = create_fake_executable(bin_dir.path(), "lightpanda", true)?;
    let auth = AuthContext::local_community("local-user");

    let lp_harness = build_eco_harness(
        EcoDiscoveryEnv {
            lightpanda_bin: Some(lightpanda_bin.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        },
        EcoRoutingPolicy::default(),
    )?;
    let lp_hand = lp_harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("lp-worker", "default", InteractionMode::Headless),
        )
        .await?;
    assert_eq!(lp_hand.engine_mode, EngineMode::Eco);
    assert_eq!(lp_hand.engine, BrowserEngine::Lightpanda);

    let lp_specs = lp_harness.launcher.launched_specs();
    assert_eq!(lp_specs.len(), 1);
    assert_eq!(lp_specs[0].binary, lightpanda_bin);
    assert_eq!(lp_specs[0].engine, BrowserEngine::Lightpanda);
    assert!(!lp_specs[0].lite_profile);
    let lp_args = lp_specs[0].build_args_for_engine();
    assert_eq!(
        lp_args,
        vec![
            "serve".to_owned(),
            "--host".to_owned(),
            "127.0.0.1".to_owned(),
            "--port".to_owned(),
            lp_specs[0].remote_debugging_port.to_string(),
        ]
    );
    for forbidden_prefix in [
        "--user-data-dir",
        "--headless=new",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-gpu",
        "--disable-extensions",
        "--mute-audio",
        "--blink-settings=",
    ] {
        assert!(
            !lp_args.iter().any(|arg| arg.starts_with(forbidden_prefix)),
            "Lightpanda launch args must never include `{forbidden_prefix}`: {lp_args:?}"
        );
    }

    let lp_audits = lp_harness.audit.find_action("hand.create");
    assert_eq!(lp_audits.len(), 1);
    assert_eq!(lp_audits[0].metadata["requested_engine"], "obscura");
    assert_eq!(lp_audits[0].metadata["resolved_engine"], "lightpanda");
    assert_eq!(lp_audits[0].metadata["engine"], "lightpanda");
    assert_eq!(lp_audits[0].metadata["engine_mode"], "eco");
    assert_eq!(lp_audits[0].metadata["lite_profile_fallback"], false);
    assert_eq!(lp_audits[0].metadata["byob_agpl_external"], true);

    Ok(())
}

#[tokio::test]
async fn r11_lite_chromium_fallback_denies_takeover_and_allows_approval_pause() -> TestResult {
    let bin_dir = tempdir()?;
    let chromium_bin = create_fake_executable(bin_dir.path(), "chromium", true)?;
    let env = EcoDiscoveryEnv {
        chromium_bin_env: Some(chromium_bin.clone().into_os_string()),
        ..EcoDiscoveryEnv::default()
    };
    let harness = build_eco_harness(env, EcoRoutingPolicy::default())?;
    let auth = AuthContext::local_community("local-user");

    // 1. Eco + Takeover on create_hand MUST be denied BEFORE R-11 substitutes Chromium!
    let Err(create_takeover_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("eco-takeover-denied", "default", InteractionMode::Takeover),
        )
        .await
    else {
        panic!("Eco create_hand with InteractionMode::Takeover must be denied before R-11");
    };
    assert_eq!(create_takeover_err.code(), ErrorCode::PolicyDenied);
    assert!(harness.launcher.launched_specs().is_empty());

    // 2. Eco Headless falls back via R-11 to Lite Profile Chromium
    let eco_hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("eco-lite", "default", InteractionMode::Headless),
        )
        .await?;
    assert_eq!(eco_hand.state, HandState::Running);
    assert_eq!(eco_hand.engine_mode, EngineMode::Eco);
    assert_eq!(eco_hand.engine, BrowserEngine::Chromium);

    let specs = harness.launcher.launched_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].binary, chromium_bin);
    assert_eq!(specs[0].engine, BrowserEngine::Chromium);
    assert!(specs[0].lite_profile);
    let lite_args = specs[0].build_args_for_engine();
    for flag in LITE_CHROMIUM_PROFILE_FLAGS {
        assert!(
            lite_args.iter().any(|arg| arg == flag),
            "expected Lite Chromium flag `{flag}` in {lite_args:?}"
        );
    }
    assert!(lite_args.iter().any(|arg| arg == "--headless=new"));

    let create_audits = harness.audit.find_action("hand.create");
    assert_eq!(create_audits.len(), 1);
    assert_eq!(create_audits[0].metadata["requested_engine"], "obscura");
    assert_eq!(create_audits[0].metadata["resolved_engine"], "chromium");
    assert_eq!(create_audits[0].metadata["engine"], "chromium");
    assert_eq!(create_audits[0].metadata["engine_mode"], "eco");
    assert_eq!(create_audits[0].metadata["lite_profile_fallback"], true);
    assert_eq!(create_audits[0].metadata["byob_agpl_external"], false);

    // 3. Even when backed by Chromium (R-11 Lite Profile), acquire_takeover MUST fail with PolicyDenied
    let Err(takeover_err) = harness
        .supervisor
        .acquire_takeover(&eco_hand.hand_id, "operator-1", None, false)
        .await
    else {
        panic!("Eco hand backed by Lite Profile Chromium must still reject acquire_takeover");
    };
    assert_eq!(takeover_err.code(), ErrorCode::PolicyDenied);

    // 4. Approval pause -> resume still works identically
    let paused = harness
        .supervisor
        .pause_hand(
            &eco_hand.hand_id,
            PauseReason::Approval,
            Some("policy gate".to_owned()),
        )
        .await?;
    assert_eq!(paused.state, HandState::Paused);
    let (resumed_pause, release) = harness
        .supervisor
        .resume_hand(&eco_hand.hand_id, None, "operator-1", None, false)
        .await?;
    assert!(release.is_none());
    assert_eq!(resumed_pause.state, HandState::Running);

    Ok(())
}

#[tokio::test]
async fn r11_lite_chromium_fallback_preserves_lite_spec_across_warm_and_cold_hibernation()
-> TestResult {
    let bin_dir = tempdir()?;
    let chromium_bin = create_fake_executable(bin_dir.path(), "chromium", true)?;
    let env = EcoDiscoveryEnv {
        chromium_bin_env: Some(chromium_bin.into_os_string()),
        ..EcoDiscoveryEnv::default()
    };
    let harness = build_eco_harness(env.clone(), EcoRoutingPolicy::default())?;
    let auth = AuthContext::local_community("local-user");

    let eco_hand = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("eco-hib", "default", InteractionMode::Headless),
        )
        .await?;

    // Hibernate -> warm resume preserves Lite Profile Chromium launch spec and audit metadata
    let (hibernated, checkpoint_path) = harness
        .supervisor
        .hibernate_hand(&eco_hand.hand_id, Some("idle".to_owned()))
        .await?;
    assert_eq!(hibernated.state, HandState::Hibernated);
    assert!(checkpoint_path.is_file());

    let (warm_resumed, warm_release) = harness
        .supervisor
        .resume_hand(&eco_hand.hand_id, None, "supervisor", None, true)
        .await?;
    assert!(warm_release.is_none());
    assert_eq!(warm_resumed.state, HandState::Running);
    assert_eq!(warm_resumed.engine_mode, EngineMode::Eco);
    assert_eq!(warm_resumed.engine, BrowserEngine::Chromium);

    let specs_after_resume = harness.launcher.launched_specs();
    assert_eq!(specs_after_resume.len(), 2);
    assert_eq!(specs_after_resume[1].engine, BrowserEngine::Chromium);
    assert!(specs_after_resume[1].lite_profile);
    let resumed_args = specs_after_resume[1].build_args_for_engine();
    for flag in LITE_CHROMIUM_PROFILE_FLAGS {
        assert!(resumed_args.iter().any(|arg| arg == flag));
    }

    let resume_audits = harness.audit.find_action("hand.resume.hibernated");
    assert_eq!(resume_audits.len(), 1);
    assert_eq!(resume_audits[0].metadata["requested_engine"], "obscura");
    assert_eq!(resume_audits[0].metadata["resolved_engine"], "chromium");
    assert_eq!(resume_audits[0].metadata["engine"], "chromium");
    assert_eq!(resume_audits[0].metadata["engine_mode"], "eco");
    assert_eq!(resume_audits[0].metadata["lite_profile_fallback"], true);
    assert_eq!(resume_audits[0].metadata["byob_agpl_external"], false);

    // Cold resume from disk checkpoint in a fresh supervisor instance also preserves Lite Profile
    let _ = harness
        .supervisor
        .hibernate_hand(&eco_hand.hand_id, Some("cold-restart".to_owned()))
        .await?;
    let cold_launcher = Arc::new(FakeProcessLauncher::new());
    let cold_audit = Arc::new(RecordingAuditSink::default());
    let cold_supervisor =
        RuntimeSupervisor::builder(GlobalConfig::default(), harness.paths.clone())
            .with_process_launcher(
                Arc::clone(&cold_launcher) as Arc<dyn sahasra_runtime::ProcessLauncher>
            )
            .with_audit_sink(Arc::clone(&cold_audit) as Arc<dyn AuditSink>)
            .with_eco_discovery_env(env)
            .with_grace_shutdown_timeout(Duration::from_millis(50))
            .build()?;

    let (cold_resumed, _) = cold_supervisor
        .resume_hand(&eco_hand.hand_id, None, "supervisor", None, false)
        .await?;
    assert_eq!(cold_resumed.state, HandState::Running);
    assert_eq!(cold_resumed.engine_mode, EngineMode::Eco);
    assert_eq!(cold_resumed.engine, BrowserEngine::Chromium);
    let cold_specs = cold_launcher.launched_specs();
    assert_eq!(cold_specs.len(), 1);
    assert_eq!(cold_specs[0].engine, BrowserEngine::Chromium);
    assert!(cold_specs[0].lite_profile);

    // Cold-resumed Eco hand backed by Lite Chromium must still deny takeover
    let Err(cold_takeover_err) = cold_supervisor
        .acquire_takeover(&eco_hand.hand_id, "operator-2", None, false)
        .await
    else {
        panic!("cold-resumed Eco hand must reject acquire_takeover");
    };
    assert_eq!(cold_takeover_err.code(), ErrorCode::PolicyDenied);

    Ok(())
}

#[tokio::test]
async fn migration_policies_enforced_in_target_resolution_and_supervisor() -> TestResult {
    let bin_dir = tempdir()?;
    let chromium_bin = create_fake_executable(bin_dir.path(), "chromium", true)?;
    let obscura_bin = create_fake_executable(bin_dir.path(), "obscura", true)?;
    let env = EcoDiscoveryEnv {
        obscura_bin: Some(obscura_bin.into_os_string()),
        chromium_bin_env: Some(chromium_bin.into_os_string()),
        ..EcoDiscoveryEnv::default()
    };

    // Enclave 1: RequireFullFromStart -> InvalidConfig for Eco in both helper & supervisor
    let mut require_full_cfg = EnclaveConfig::default_for("full-required");
    require_full_cfg.engine.migration_policy = MigrationPolicy::RequireFullFromStart;

    let Err(helper_req_err) = resolve_eco_engine_target_with(
        &require_full_cfg,
        InteractionMode::Headless,
        &EcoPageSignals::default(),
        &EcoRoutingPolicy::default(),
        &env,
    ) else {
        panic!(
            "expected InvalidConfig from resolve_eco_engine_target_with for RequireFullFromStart"
        );
    };
    assert_eq!(helper_req_err.code(), ErrorCode::InvalidConfig);

    // Enclave 2: MigrationPolicy::Forbid + Takeover -> PolicyDenied in both helper & supervisor
    let mut forbid_cfg = EnclaveConfig::default_for("eco-forbid");
    forbid_cfg.engine.engine_mode = EngineMode::Eco;
    forbid_cfg.engine.driver = BrowserEngine::Obscura;
    forbid_cfg.engine.migration_policy = MigrationPolicy::Forbid;

    let Err(helper_forbid_err) = resolve_eco_engine_target_with(
        &forbid_cfg,
        InteractionMode::Takeover,
        &EcoPageSignals::default(),
        &EcoRoutingPolicy::default(),
        &env,
    ) else {
        panic!("expected PolicyDenied from resolve_eco_engine_target_with for Forbid + Takeover");
    };
    assert_eq!(helper_forbid_err.code(), ErrorCode::PolicyDenied);

    let harness = build_eco_harness(env, EcoRoutingPolicy::default())?;
    harness
        .supervisor
        .enclave_manager()
        .save_enclave_config(&require_full_cfg)?;
    harness
        .supervisor
        .enclave_manager()
        .save_enclave_config(&forbid_cfg)?;
    let auth = AuthContext::local_community("local-user");

    let Err(sup_req_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("blocked-eco", "full-required", InteractionMode::Headless),
        )
        .await
    else {
        panic!("expected InvalidConfig from supervisor for RequireFullFromStart");
    };
    assert_eq!(sup_req_err.code(), ErrorCode::InvalidConfig);

    let Err(sup_forbid_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("blocked-takeover", "eco-forbid", InteractionMode::Takeover),
        )
        .await
    else {
        panic!("expected PolicyDenied from supervisor for Forbid + Takeover");
    };
    assert_eq!(sup_forbid_err.code(), ErrorCode::PolicyDenied);
    assert!(harness.launcher.launched_specs().is_empty());

    Ok(())
}

#[tokio::test]
async fn missing_all_eco_and_chromium_binaries_lists_all_four_env_vars() -> TestResult {
    let empty_env = EcoDiscoveryEnv::default();
    let enclave = EnclaveConfig::default_for("default");

    let Err(helper_err) = resolve_eco_engine_target_with(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals::default(),
        &EcoRoutingPolicy::default(),
        &empty_env,
    ) else {
        panic!("expected BrowserNotFound when no Eco or Chromium binary exists");
    };
    assert_eq!(helper_err.code(), ErrorCode::BrowserNotFound);
    let helper_msg = helper_err.to_string();
    for env_var in [
        SAHASRA_OBSCURA_BIN_ENV,
        SAHASRA_MOLI_BIN_ENV,
        SAHASRA_LIGHTPANDA_BIN_ENV,
        SAHASRA_CHROMIUM_BIN_ENV,
    ] {
        assert!(
            helper_msg.contains(env_var),
            "expected helper BrowserNotFound `{helper_msg}` to mention {env_var}"
        );
    }

    let harness = build_eco_harness(empty_env, EcoRoutingPolicy::default())?;
    let auth = AuthContext::local_community("local-user");
    let Err(sup_err) = harness
        .supervisor
        .create_hand(
            &auth,
            CallerSource::HumanLocal,
            eco_create_request("no-binary", "default", InteractionMode::Headless),
        )
        .await
    else {
        panic!("expected BrowserNotFound from supervisor when all binaries are missing");
    };
    assert_eq!(sup_err.code(), ErrorCode::BrowserNotFound);
    let sup_msg = sup_err.to_string();
    for env_var in [
        SAHASRA_OBSCURA_BIN_ENV,
        SAHASRA_MOLI_BIN_ENV,
        SAHASRA_LIGHTPANDA_BIN_ENV,
        SAHASRA_CHROMIUM_BIN_ENV,
    ] {
        assert!(
            sup_msg.contains(env_var),
            "expected supervisor BrowserNotFound `{sup_msg}` to mention {env_var}"
        );
    }

    Ok(())
}

#[test]
fn eco_routing_preference_path_lookup_and_invalid_env_fail_fast() -> TestResult {
    let path_dir = tempdir()?;
    let moli_path = create_fake_executable(path_dir.path(), "moli", true)?;
    let lp_path = create_fake_executable(path_dir.path(), "lightpanda", true)?;
    let chromium_path = create_fake_executable(path_dir.path(), "chromium", true)?;
    let path_env = std::env::join_paths([path_dir.path()])?;
    let enclave = EnclaveConfig::default_for("eco-path");

    // PATH discovery selects Moli ahead of Lightpanda when Obscura is absent
    let env_path_only = EcoDiscoveryEnv {
        path_env: Some(path_env),
        ..EcoDiscoveryEnv::default()
    };
    let chosen_moli = resolve_eco_engine_target_with(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals::default(),
        &EcoRoutingPolicy::default(),
        &env_path_only,
    )?;
    assert_eq!(chosen_moli.resolved_engine, BrowserEngine::Moli);
    assert_eq!(chosen_moli.binary, moli_path);
    assert_eq!(chosen_moli.source, DiscoverySource::PathLookup);
    assert!(!chosen_moli.lite_profile_fallback);
    assert!(!chosen_moli.byob_agpl_external);

    // Disabling allow_byob_lightpanda falls back to R-11 Lite Chromium instead of Lightpanda
    let env_lp_and_chromium = EcoDiscoveryEnv {
        lightpanda_bin: Some(lp_path.into_os_string()),
        chromium_bin_env: Some(chromium_path.clone().into_os_string()),
        ..EcoDiscoveryEnv::default()
    };
    let no_byob_policy = EcoRoutingPolicy {
        allow_lite_chromium_fallback: true,
        allow_byob_lightpanda: false,
    };
    let fallback = resolve_eco_engine_target_with(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals::default(),
        &no_byob_policy,
        &env_lp_and_chromium,
    )?;
    assert_eq!(fallback.resolved_engine, BrowserEngine::Chromium);
    assert_eq!(fallback.binary, chromium_path);
    assert!(fallback.lite_profile_fallback);
    assert!(!fallback.byob_agpl_external);
    assert_eq!(
        fallback.decision.fallback_reason,
        Some(EcoFallbackReason::NoNativeEcoBinary)
    );

    // Explicit invalid SAHASRA_OBSCURA_BIN fails fast rather than silently falling back
    let bad_env = EcoDiscoveryEnv {
        obscura_bin: Some(path_dir.path().join("missing-obscura").into_os_string()),
        chromium_bin_env: Some(chromium_path.into_os_string()),
        ..EcoDiscoveryEnv::default()
    };
    let Err(bad_err) = resolve_eco_engine_target_with(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals::default(),
        &EcoRoutingPolicy::default(),
        &bad_env,
    ) else {
        panic!("expected BrowserNotFound for invalid explicit SAHASRA_OBSCURA_BIN");
    };
    assert_eq!(bad_err.code(), ErrorCode::BrowserNotFound);
    assert!(bad_err.to_string().contains(SAHASRA_OBSCURA_BIN_ENV));

    Ok(())
}
