//! Eco lightweight browser engine discovery and `R-11` resilient routing resolution.
//!
//! Supports BYOB out-of-process discovery for [`BrowserEngine::Obscura`],
//! [`BrowserEngine::Moli`], and [`BrowserEngine::Lightpanda`] via environment overrides
//! (`SAHASRA_OBSCURA_BIN`, `SAHASRA_MOLI_BIN`, `SAHASRA_LIGHTPANDA_BIN`) and `PATH` lookup,
//! plus deterministic `R-11` fallback to Lite Profile Chromium when no native Eco engine
//! binary is installed.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use sahasra_core::{
    BrowserEngine, EnclaveConfig, EngineMode, InteractionMode, MigrationPolicy, SahasraError,
    SahasraResult,
};
use sahasra_proto::{AvailableEngines, EcoPageSignals, EcoRouteDecision, EcoRoutingPolicy};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::discovery::{
    DiscoverySource, SAHASRA_CHROMIUM_BIN_ENV, discover_chromium_with, standard_chromium_candidates,
};

/// Environment variable overriding `obscura` lightweight engine binary discovery.
pub const SAHASRA_OBSCURA_BIN_ENV: &str = "SAHASRA_OBSCURA_BIN";

/// Environment variable overriding `moli` lightweight engine binary discovery.
pub const SAHASRA_MOLI_BIN_ENV: &str = "SAHASRA_MOLI_BIN";

/// Environment variable overriding out-of-process BYOB `lightpanda` binary discovery.
pub const SAHASRA_LIGHTPANDA_BIN_ENV: &str = "SAHASRA_LIGHTPANDA_BIN";

/// Resolved Eco lightweight engine executable metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredEcoBinary {
    /// Eco browser engine backed by this executable.
    pub engine: BrowserEngine,
    /// Executable path discovered on disk.
    pub path: PathBuf,
    /// Provenance indicating how the binary was discovered.
    pub source: DiscoverySource,
    /// `true` when backed by an out-of-process BYOB AGPL binary (`lightpanda`).
    pub byob_agpl_external: bool,
}

/// Injectable environment snapshot for deterministic Eco + Chromium binary discovery.
///
/// Using this pure-input struct avoids mutating process environment variables and keeps all
/// discovery tests safe under Rust 2024's `#![deny(unsafe_code)]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EcoDiscoveryEnv {
    /// Optional `SAHASRA_OBSCURA_BIN` value.
    pub obscura_bin: Option<OsString>,
    /// Optional `SAHASRA_MOLI_BIN` value.
    pub moli_bin: Option<OsString>,
    /// Optional `SAHASRA_LIGHTPANDA_BIN` value.
    pub lightpanda_bin: Option<OsString>,
    /// Optional `SAHASRA_CHROMIUM_BIN` value.
    pub chromium_bin_env: Option<OsString>,
    /// Optional `chromium_bin` value from `GlobalConfig`.
    pub chromium_bin_config: Option<String>,
    /// Standard OS candidate paths for Chromium-compatible browsers.
    pub chromium_standard_candidates: Vec<PathBuf>,
    /// Optional `PATH` value used for binary lookup.
    pub path_env: Option<OsString>,
}

impl EcoDiscoveryEnv {
    /// Captures a discovery snapshot from the live process environment and optional config path.
    pub fn from_process(chromium_bin_config: Option<&str>) -> Self {
        Self {
            obscura_bin: std::env::var_os(SAHASRA_OBSCURA_BIN_ENV),
            moli_bin: std::env::var_os(SAHASRA_MOLI_BIN_ENV),
            lightpanda_bin: std::env::var_os(SAHASRA_LIGHTPANDA_BIN_ENV),
            chromium_bin_env: std::env::var_os(SAHASRA_CHROMIUM_BIN_ENV),
            chromium_bin_config: chromium_bin_config.map(str::to_owned),
            chromium_standard_candidates: standard_chromium_candidates(),
            path_env: std::env::var_os("PATH"),
        }
    }

    /// Returns the explicit environment override configured for `engine`, if any.
    pub fn env_override_for(&self, engine: BrowserEngine) -> Option<&OsStr> {
        match engine {
            BrowserEngine::Obscura => self.obscura_bin.as_deref(),
            BrowserEngine::Moli => self.moli_bin.as_deref(),
            BrowserEngine::Lightpanda => self.lightpanda_bin.as_deref(),
            BrowserEngine::Chromium => self.chromium_bin_env.as_deref(),
            BrowserEngine::Camoufox | BrowserEngine::NativeHttpEco => None,
        }
    }
}

/// Fully resolved Eco launch target combining binary discovery with routing policy decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedEcoEngineTarget {
    /// Engine originally requested by the enclave or default Eco preference.
    pub requested_engine: BrowserEngine,
    /// Actual engine selected after availability probing and `R-11` fallback routing.
    pub resolved_engine: BrowserEngine,
    /// Executable path to spawn for the resolved engine.
    pub binary: PathBuf,
    /// Discovery provenance of `binary`.
    pub source: DiscoverySource,
    /// `true` when `R-11` fell back to Lite Profile Chromium while preserving `EngineMode::Eco`.
    pub lite_profile_fallback: bool,
    /// `true` when resolved to out-of-process BYOB `lightpanda` (`AGPL-3.0-only`).
    pub byob_agpl_external: bool,
    /// Deterministic routing policy decision explaining the engine selection.
    pub decision: EcoRouteDecision,
}

/// Discovers a single Eco lightweight browser executable using explicit injectable inputs.
///
/// Precedence order:
/// 1. Non-empty `env_override` (must exist and be an executable file; otherwise fails without
///    falling through to `PATH`).
/// 2. First matching executable found while scanning `path_env`.
pub fn discover_eco_binary_with(
    engine: BrowserEngine,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> SahasraResult<DiscoveredEcoBinary> {
    let (env_var, binary_names) = eco_engine_descriptor(engine)?;
    let byob_agpl_external = engine == BrowserEngine::Lightpanda;

    if let Some(raw_env) = env_override
        && is_non_empty_os_str(Some(raw_env))
    {
        let path = PathBuf::from(raw_env);
        if is_executable_file(&path) {
            let discovered = DiscoveredEcoBinary {
                engine,
                path,
                source: DiscoverySource::EnvOverride,
                byob_agpl_external,
            };
            log_discovered(&discovered);
            return Ok(discovered);
        }
        return Err(SahasraError::BrowserNotFound(format!(
            "{env_var} points to `{}` which does not exist or is not executable",
            path.display()
        )));
    }

    if let Some(path_var) = path_env {
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in binary_names {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    let discovered = DiscoveredEcoBinary {
                        engine,
                        path: candidate,
                        source: DiscoverySource::PathLookup,
                        byob_agpl_external,
                    };
                    log_discovered(&discovered);
                    return Ok(discovered);
                }
            }
        }
    }

    Err(SahasraError::BrowserNotFound(format!(
        "no `{engine}` executable found via {env_var} or PATH"
    )))
}

/// Discovers an Eco lightweight browser executable from the live process environment.
pub fn discover_eco_binary(engine: BrowserEngine) -> SahasraResult<DiscoveredEcoBinary> {
    let (env_var, _) = eco_engine_descriptor(engine)?;
    let env_override = std::env::var_os(env_var);
    let path_env = std::env::var_os("PATH");
    discover_eco_binary_with(engine, env_override.as_deref(), path_env.as_deref())
}

/// Resolves an Eco engine target using injectable environment inputs, page signals, and policy.
///
/// Enforces enclave migration constraints (`RequireFullFromStart` -> [`SahasraError::InvalidConfig`],
/// `Takeover` + `Forbid` -> [`SahasraError::PolicyDenied`]), fails fast when an explicit non-empty
/// Eco environment override points to a missing or non-executable binary, probes available Eco and
/// Chromium executables, and delegates selection to [`EcoRoutingPolicy::decide`].
pub fn resolve_eco_engine_target_with(
    enclave: &EnclaveConfig,
    interaction_mode: InteractionMode,
    signals: &EcoPageSignals,
    policy: &EcoRoutingPolicy,
    env: &EcoDiscoveryEnv,
) -> SahasraResult<ResolvedEcoEngineTarget> {
    if enclave.engine.migration_policy == MigrationPolicy::RequireFullFromStart {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave `{}` requires a full browser engine (`migration_policy = require_full_from_start`)",
            enclave.enclave.name
        )));
    }

    if interaction_mode == InteractionMode::Takeover
        && enclave.engine.migration_policy == MigrationPolicy::Forbid
    {
        return Err(SahasraError::PolicyDenied(format!(
            "enclave `{}` forbids migration from eco mode to a full engine for takeover interaction mode",
            enclave.enclave.name
        )));
    }

    if enclave.engine.driver == BrowserEngine::NativeHttpEco {
        return Err(SahasraError::InvalidConfig(
            "native_http_eco is built in and has no executable to resolve".to_owned(),
        ));
    }

    let obscura = probe_eco_engine(
        BrowserEngine::Obscura,
        env.obscura_bin.as_deref(),
        env.path_env.as_deref(),
    )?;
    let moli = probe_eco_engine(
        BrowserEngine::Moli,
        env.moli_bin.as_deref(),
        env.path_env.as_deref(),
    )?;
    let lightpanda = probe_eco_engine(
        BrowserEngine::Lightpanda,
        env.lightpanda_bin.as_deref(),
        env.path_env.as_deref(),
    )?;

    let (chromium, chromium_err) = match discover_chromium_with(
        env.chromium_bin_env.as_deref(),
        env.chromium_bin_config.as_deref(),
        &env.chromium_standard_candidates,
        env.path_env.as_deref(),
    ) {
        Ok(discovered) => (Some(discovered), None),
        Err(err) => (None, Some(err)),
    };

    let available = AvailableEngines {
        obscura: obscura.is_some(),
        moli: moli.is_some(),
        lightpanda_byob: lightpanda.is_some(),
        chromium: chromium.is_some(),
        camoufox: false,
    };

    let requested_engine = if enclave.engine.driver.engine_mode() == EngineMode::Eco {
        enclave.engine.driver
    } else {
        BrowserEngine::Obscura
    };

    let decision = match policy.decide(
        EngineMode::Eco,
        enclave,
        interaction_mode,
        &available,
        signals,
    ) {
        Ok(decision) => decision,
        Err(SahasraError::BrowserNotFound(_)) => {
            return Err(missing_eco_and_chromium_error(chromium_err.as_ref()));
        }
        Err(err) => return Err(err),
    };

    let (binary, source) = match decision.resolved_engine {
        BrowserEngine::Obscura => obscura
            .map(|bin| (bin.path, bin.source))
            .ok_or_else(|| missing_eco_and_chromium_error(chromium_err.as_ref()))?,
        BrowserEngine::Moli => moli
            .map(|bin| (bin.path, bin.source))
            .ok_or_else(|| missing_eco_and_chromium_error(chromium_err.as_ref()))?,
        BrowserEngine::Lightpanda => lightpanda
            .map(|bin| (bin.path, bin.source))
            .ok_or_else(|| missing_eco_and_chromium_error(chromium_err.as_ref()))?,
        BrowserEngine::Chromium => chromium
            .map(|bin| (bin.path, bin.source))
            .ok_or_else(|| missing_eco_and_chromium_error(chromium_err.as_ref()))?,
        BrowserEngine::Camoufox | BrowserEngine::NativeHttpEco => {
            return Err(missing_eco_and_chromium_error(chromium_err.as_ref()));
        }
    };

    let byob_agpl_external =
        decision.byob_agpl_external || decision.resolved_engine == BrowserEngine::Lightpanda;

    Ok(ResolvedEcoEngineTarget {
        requested_engine,
        resolved_engine: decision.resolved_engine,
        binary,
        source,
        lite_profile_fallback: decision.lite_chromium_fallback,
        byob_agpl_external,
        decision,
    })
}

/// Resolves an Eco engine target from the live process environment with default routing policy.
pub fn resolve_eco_engine_target(
    enclave: &EnclaveConfig,
    chromium_bin_config: Option<&str>,
) -> SahasraResult<ResolvedEcoEngineTarget> {
    let env = EcoDiscoveryEnv::from_process(chromium_bin_config);
    let policy = EcoRoutingPolicy::default();
    let signals = EcoPageSignals::default();
    resolve_eco_engine_target_with(
        enclave,
        enclave.engine.interaction_mode,
        &signals,
        &policy,
        &env,
    )
}

fn eco_engine_descriptor(
    engine: BrowserEngine,
) -> SahasraResult<(&'static str, &'static [&'static str])> {
    match engine {
        BrowserEngine::Obscura => Ok((SAHASRA_OBSCURA_BIN_ENV, obscura_binary_names())),
        BrowserEngine::Moli => Ok((SAHASRA_MOLI_BIN_ENV, moli_binary_names())),
        BrowserEngine::Lightpanda => Ok((SAHASRA_LIGHTPANDA_BIN_ENV, lightpanda_binary_names())),
        BrowserEngine::Chromium | BrowserEngine::Camoufox | BrowserEngine::NativeHttpEco => {
            Err(SahasraError::InvalidConfig(format!(
                "engine `{engine}` has no external Eco executable (expected obscura, moli, or lightpanda)"
            )))
        }
    }
}

const fn obscura_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["obscura.exe", "obscura"]
    }
    #[cfg(not(windows))]
    {
        &["obscura"]
    }
}

const fn moli_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["moli.exe", "moli"]
    }
    #[cfg(not(windows))]
    {
        &["moli"]
    }
}

const fn lightpanda_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["lightpanda.exe", "lightpanda"]
    }
    #[cfg(not(windows))]
    {
        &["lightpanda"]
    }
}

fn probe_eco_engine(
    engine: BrowserEngine,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> SahasraResult<Option<DiscoveredEcoBinary>> {
    match discover_eco_binary_with(engine, env_override, path_env) {
        Ok(discovered) => Ok(Some(discovered)),
        Err(err) => {
            if is_non_empty_os_str(env_override) {
                Err(err)
            } else {
                Ok(None)
            }
        }
    }
}

fn is_non_empty_os_str(value: Option<&OsStr>) -> bool {
    value.is_some_and(|raw| !raw.to_string_lossy().trim().is_empty())
}

fn missing_eco_and_chromium_error(chromium_err: Option<&SahasraError>) -> SahasraError {
    let detail = chromium_err
        .map(|err| format!(" ({err})"))
        .unwrap_or_default();
    SahasraError::BrowserNotFound(format!(
        "no Eco lightweight engine or Chromium fallback binary found; set one of {SAHASRA_OBSCURA_BIN_ENV}, {SAHASRA_MOLI_BIN_ENV}, {SAHASRA_LIGHTPANDA_BIN_ENV}, or {SAHASRA_CHROMIUM_BIN_ENV} (or add an executable to PATH){detail}"
    ))
}

fn log_discovered(discovered: &DiscoveredEcoBinary) {
    debug!(
        engine = %discovered.engine,
        source = %discovered.source,
        byob_agpl_external = discovered.byob_agpl_external,
        path = %discovered.path.display(),
        "discovered Eco lightweight engine binary"
    );
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};

    use sahasra_core::{
        BrowserEngine, EnclaveConfig, EngineMode, ErrorCode, InteractionMode, MigrationPolicy,
    };
    use sahasra_proto::{EcoFallbackReason, EcoPageSignals, EcoRoutingPolicy};
    use tempfile::tempdir;

    use super::{
        EcoDiscoveryEnv, SAHASRA_LIGHTPANDA_BIN_ENV, SAHASRA_MOLI_BIN_ENV, SAHASRA_OBSCURA_BIN_ENV,
        discover_eco_binary_with, resolve_eco_engine_target_with,
    };
    use crate::discovery::{DiscoverySource, SAHASRA_CHROMIUM_BIN_ENV};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn create_fake_binary(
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

    #[test]
    fn discover_eco_binary_with_respects_env_precedence_and_byob_flag() -> TestResult {
        let dir = tempdir()?;
        let env_obscura = create_fake_binary(dir.path(), "obscura-custom", true)?;
        let path_obscura = create_fake_binary(dir.path(), "obscura", true)?;
        let path_lightpanda = create_fake_binary(dir.path(), "lightpanda", true)?;
        let path_env = std::env::join_paths([dir.path()])?;

        let found_env = discover_eco_binary_with(
            BrowserEngine::Obscura,
            Some(env_obscura.as_os_str()),
            Some(path_env.as_os_str()),
        )?;
        assert_eq!(found_env.engine, BrowserEngine::Obscura);
        assert_eq!(found_env.path, env_obscura);
        assert_eq!(found_env.source, DiscoverySource::EnvOverride);
        assert!(!found_env.byob_agpl_external);

        let found_path = discover_eco_binary_with(
            BrowserEngine::Obscura,
            Some(OsStr::new("   ")),
            Some(path_env.as_os_str()),
        )?;
        assert_eq!(found_path.path, path_obscura);
        assert_eq!(found_path.source, DiscoverySource::PathLookup);

        let found_lp =
            discover_eco_binary_with(BrowserEngine::Lightpanda, None, Some(path_env.as_os_str()))?;
        assert_eq!(found_lp.engine, BrowserEngine::Lightpanda);
        assert_eq!(found_lp.path, path_lightpanda);
        assert_eq!(found_lp.source, DiscoverySource::PathLookup);
        assert!(found_lp.byob_agpl_external);

        let Err(non_eco) = discover_eco_binary_with(BrowserEngine::Chromium, None, None) else {
            panic!("expected InvalidConfig when discovering Chromium as Eco binary");
        };
        assert_eq!(non_eco.code(), ErrorCode::InvalidConfig);
        Ok(())
    }

    #[test]
    fn invalid_explicit_eco_env_override_fails_with_env_var_name() -> TestResult {
        let dir = tempdir()?;
        let missing = dir.path().join("missing-moli");
        let path_moli = create_fake_binary(dir.path(), "moli", true)?;
        let path_env = std::env::join_paths([dir.path()])?;
        assert!(path_moli.exists());

        let Err(err) = discover_eco_binary_with(
            BrowserEngine::Moli,
            Some(missing.as_os_str()),
            Some(path_env.as_os_str()),
        ) else {
            panic!("expected BrowserNotFound for missing explicit SAHASRA_MOLI_BIN");
        };
        assert_eq!(err.code(), ErrorCode::BrowserNotFound);
        assert!(err.to_string().contains(SAHASRA_MOLI_BIN_ENV));

        #[cfg(unix)]
        {
            let non_exec = create_fake_binary(dir.path(), "non-exec-lp", false)?;
            let Err(lp_err) = discover_eco_binary_with(
                BrowserEngine::Lightpanda,
                Some(non_exec.as_os_str()),
                None,
            ) else {
                panic!("expected BrowserNotFound for non-executable SAHASRA_LIGHTPANDA_BIN");
            };
            assert_eq!(lp_err.code(), ErrorCode::BrowserNotFound);
            assert!(lp_err.to_string().contains(SAHASRA_LIGHTPANDA_BIN_ENV));
        }

        Ok(())
    }

    #[test]
    fn resolve_eco_target_falls_back_to_lite_chromium_and_reports_all_env_vars_when_absent()
    -> TestResult {
        let dir = tempdir()?;
        let chromium = create_fake_binary(dir.path(), "chromium", true)?;
        let enclave = EnclaveConfig::default_for("eco-test");

        let env_with_chromium = EcoDiscoveryEnv {
            chromium_bin_env: Some(chromium.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        };
        let resolved = resolve_eco_engine_target_with(
            &enclave,
            InteractionMode::Headless,
            &EcoPageSignals::default(),
            &EcoRoutingPolicy::default(),
            &env_with_chromium,
        )?;
        assert_eq!(resolved.requested_engine, BrowserEngine::Obscura);
        assert_eq!(resolved.resolved_engine, BrowserEngine::Chromium);
        assert_eq!(resolved.binary, chromium);
        assert!(resolved.lite_profile_fallback);
        assert!(!resolved.byob_agpl_external);
        assert_eq!(resolved.decision.effective_mode, EngineMode::Eco);
        assert_eq!(
            resolved.decision.fallback_reason,
            Some(EcoFallbackReason::NoNativeEcoBinary)
        );

        let Err(missing_all) = resolve_eco_engine_target_with(
            &enclave,
            InteractionMode::Headless,
            &EcoPageSignals::default(),
            &EcoRoutingPolicy::default(),
            &EcoDiscoveryEnv::default(),
        ) else {
            panic!("expected BrowserNotFound when all Eco and Chromium binaries are absent");
        };
        assert_eq!(missing_all.code(), ErrorCode::BrowserNotFound);
        let msg = missing_all.to_string();
        for env_var in [
            SAHASRA_OBSCURA_BIN_ENV,
            SAHASRA_MOLI_BIN_ENV,
            SAHASRA_LIGHTPANDA_BIN_ENV,
            SAHASRA_CHROMIUM_BIN_ENV,
        ] {
            assert!(
                msg.contains(env_var),
                "expected BrowserNotFound error `{msg}` to mention {env_var}"
            );
        }

        Ok(())
    }

    #[test]
    fn resolve_eco_target_enforces_migration_policies() -> TestResult {
        let dir = tempdir()?;
        let chromium = create_fake_binary(dir.path(), "chromium", true)?;
        let env = EcoDiscoveryEnv {
            chromium_bin_env: Some(chromium.into_os_string()),
            ..EcoDiscoveryEnv::default()
        };

        let mut require_full = EnclaveConfig::default_for("full-only");
        require_full.engine.migration_policy = MigrationPolicy::RequireFullFromStart;
        let Err(req_err) = resolve_eco_engine_target_with(
            &require_full,
            InteractionMode::Headless,
            &EcoPageSignals::default(),
            &EcoRoutingPolicy::default(),
            &env,
        ) else {
            panic!("expected InvalidConfig for RequireFullFromStart");
        };
        assert_eq!(req_err.code(), ErrorCode::InvalidConfig);

        let mut forbid = EnclaveConfig::default_for("eco-locked");
        forbid.engine.migration_policy = MigrationPolicy::Forbid;
        let Err(forbid_err) = resolve_eco_engine_target_with(
            &forbid,
            InteractionMode::Takeover,
            &EcoPageSignals::default(),
            &EcoRoutingPolicy::default(),
            &env,
        ) else {
            panic!("expected PolicyDenied for Takeover under MigrationPolicy::Forbid");
        };
        assert_eq!(forbid_err.code(), ErrorCode::PolicyDenied);

        Ok(())
    }
}
