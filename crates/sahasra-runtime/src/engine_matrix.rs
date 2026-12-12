//! Phase 5 Multi-Engine Capability Matrix probing and honest capability reporting.
//!
//! Probes built-in and external Sahasra execution engines against an injectable
//! [`EcoDiscoveryEnv`] (or the live process environment) without spawning browser
//! processes or mutating environment variables.
//!
//! Reported engines are returned in a deterministic order:
//! 1. `native_http_eco` (built-in Apache-2.0 native HTTP/API Eco engine)
//! 2. `chromium` (BSD-3-Clause Full CDP engine + `R-11` Lite Profile Eco fallback)
//! 3. `obscura` (Apache-2.0 lightweight Rust Eco engine)
//! 4. `moli` (MIT/Apache-2.0 lightweight Rust structure-first Eco engine)
//! 5. `lightpanda` (AGPL-3.0-only out-of-process BYOB external Eco engine)
//! 6. `camoufox` (MPL-2.0 optional Firefox/Gecko-based Full engine via `PATH`)

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use sahasra_core::{BrowserEngine, EngineMode};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::discovery::{DiscoverySource, discover_chromium_with};
use crate::eco_engine::{EcoDiscoveryEnv, discover_eco_binary_with};

/// Canonical engine identifier for the built-in Rust native HTTP/API Eco engine.
pub const NATIVE_HTTP_ECO_ENGINE_ID: &str = BrowserEngine::NativeHttpEco.as_str();

/// Capability, provenance, and licensing metadata for a single execution engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct EngineMatrixEntry {
    /// Canonical stable identifier for this engine (e.g. `"native_http_eco"`, `"chromium"`).
    pub engine_id: String,
    /// Strongly typed [`BrowserEngine`]. Older reports can omit the built-in engine identity.
    pub engine: Option<BrowserEngine>,
    /// Execution resource class (`EngineMode::Full` or `EngineMode::Eco`).
    pub engine_mode: EngineMode,
    /// `true` when the engine is built in or its executable was discovered on disk.
    pub available: bool,
    /// `true` when compiled directly into Sahasra with no external binary requirement.
    pub built_in: bool,
    /// `true` when backed by an out-of-process BYOB AGPL external binary (`lightpanda`).
    pub byob_agpl_external: bool,
    /// Resolved executable path when discovered on disk.
    pub binary_path: Option<PathBuf>,
    /// Discovery provenance indicating how `binary_path` was located.
    pub discovery_source: Option<DiscoverySource>,
    /// SPDX license identifier or license expression for this engine.
    pub license: String,
    /// `true` when the engine supports in-process zero-restart visual takeover.
    pub supports_zero_restart_takeover: bool,
    /// Typical cold-start latency and resident memory class for operator planning.
    pub cold_start_class: String,
    /// Honest human-readable capability and boundary notes.
    pub notes: String,
}

/// Complete capability matrix report for the current host and discovery environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineMatrixReport {
    /// Host operating system identifier (`std::env::consts::OS`).
    pub host_os: String,
    /// Host CPU architecture identifier (`std::env::consts::ARCH`).
    pub host_arch: String,
    /// Honest default Full browser engine (`"chromium"` if available, else `"none"`).
    pub default_full_engine: String,
    /// Honest default Eco engine (`"obscura"` > `"moli"` > `"lightpanda"` > `"native_http_eco"`).
    pub default_eco_engine: String,
    /// Deterministic ordered capability entries for all known engines.
    pub entries: Vec<EngineMatrixEntry>,
}

impl EngineMatrixReport {
    /// Looks up a capability matrix entry by its canonical `engine_id`.
    pub fn entry(&self, engine_id: &str) -> Option<&EngineMatrixEntry> {
        self.entries
            .iter()
            .find(|entry| entry.engine_id == engine_id)
    }

    /// Returns references to all entries currently marked `available == true`.
    pub fn available_entries(&self) -> Vec<&EngineMatrixEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.available)
            .collect()
    }
}

/// Probes the full Phase 5 Multi-Engine Capability Matrix using explicit injectable inputs.
///
/// This pure-input entry point avoids mutating process environment variables and is safe for
/// deterministic testing under Rust 2024's `#![deny(unsafe_code)]`.
pub fn probe_engine_matrix_with(env: &EcoDiscoveryEnv) -> EngineMatrixReport {
    let native_http_eco = native_http_eco_entry();
    let chromium = probe_chromium_entry(env);
    let obscura = probe_eco_entry(
        BrowserEngine::Obscura,
        env.obscura_bin.as_deref(),
        env.path_env.as_deref(),
        "Apache-2.0",
        false,
        "~20-60ms / ~15-35 MiB RSS",
        "Lightweight Rust headless Eco browser engine (preferred Eco browser when installed via SAHASRA_OBSCURA_BIN or PATH).",
    );
    let moli = probe_eco_entry(
        BrowserEngine::Moli,
        env.moli_bin.as_deref(),
        env.path_env.as_deref(),
        "MIT/Apache-2.0",
        false,
        "~25-80ms / ~20-45 MiB RSS",
        "Lightweight Rust structure-first headless Eco browser engine (discovered via SAHASRA_MOLI_BIN or PATH).",
    );
    let lightpanda = probe_eco_entry(
        BrowserEngine::Lightpanda,
        env.lightpanda_bin.as_deref(),
        env.path_env.as_deref(),
        "AGPL-3.0-only",
        true,
        "~30-100ms / ~25-60 MiB RSS",
        "Out-of-process BYOB external Eco engine (AGPL-3.0-only); never bundled or linked into Sahasra.",
    );
    let camoufox = probe_camoufox_entry(env.path_env.as_deref());

    let default_eco_engine = if obscura.available {
        BrowserEngine::Obscura.as_str()
    } else if moli.available {
        BrowserEngine::Moli.as_str()
    } else if lightpanda.available {
        BrowserEngine::Lightpanda.as_str()
    } else {
        NATIVE_HTTP_ECO_ENGINE_ID
    }
    .to_owned();

    let default_full_engine = if chromium.available {
        BrowserEngine::Chromium.as_str()
    } else {
        "none"
    }
    .to_owned();

    let report = EngineMatrixReport {
        host_os: std::env::consts::OS.to_owned(),
        host_arch: std::env::consts::ARCH.to_owned(),
        default_full_engine,
        default_eco_engine,
        entries: vec![
            native_http_eco,
            chromium,
            obscura,
            moli,
            lightpanda,
            camoufox,
        ],
    };

    debug!(
        host_os = %report.host_os,
        host_arch = %report.host_arch,
        default_full_engine = %report.default_full_engine,
        default_eco_engine = %report.default_eco_engine,
        available_count = report.available_entries().len(),
        "probed multi-engine capability matrix"
    );

    report
}

/// Probes the Phase 5 Multi-Engine Capability Matrix against the live process environment.
pub fn probe_engine_matrix(chromium_bin_config: Option<&str>) -> EngineMatrixReport {
    let env = EcoDiscoveryEnv::from_process(chromium_bin_config);
    probe_engine_matrix_with(&env)
}

fn native_http_eco_entry() -> EngineMatrixEntry {
    EngineMatrixEntry {
        engine_id: NATIVE_HTTP_ECO_ENGINE_ID.to_owned(),
        engine: Some(BrowserEngine::NativeHttpEco),
        engine_mode: EngineMode::Eco,
        available: true,
        built_in: true,
        byob_agpl_external: false,
        binary_path: None,
        discovery_source: None,
        license: "Apache-2.0".to_owned(),
        supports_zero_restart_takeover: false,
        cold_start_class: "<5ms / ~2 MiB RSS".to_owned(),
        notes: "Built-in Rust HTTP/HTML engine without JavaScript or visual takeover. Supports process environment HTTP(S) proxies. Enclave-managed upstream proxies are unsupported.".to_owned(),
    }
}

fn probe_chromium_entry(env: &EcoDiscoveryEnv) -> EngineMatrixEntry {
    let discovered = discover_chromium_with(
        env.chromium_bin_env.as_deref(),
        env.chromium_bin_config.as_deref(),
        &env.chromium_standard_candidates,
        env.path_env.as_deref(),
    )
    .ok();

    EngineMatrixEntry {
        engine_id: BrowserEngine::Chromium.as_str().to_owned(),
        engine: Some(BrowserEngine::Chromium),
        engine_mode: EngineMode::Full,
        available: discovered.is_some(),
        built_in: false,
        byob_agpl_external: false,
        binary_path: discovered.as_ref().map(|item| item.path.clone()),
        discovery_source: discovered.as_ref().map(|item| item.source),
        license: "BSD-3-Clause".to_owned(),
        supports_zero_restart_takeover: true,
        cold_start_class: "~400-900ms / ~120-250 MiB RSS".to_owned(),
        notes: "Full CDP browser engine with zero-restart visual takeover; also provides R-11 Lite Profile Eco fallback when no native Eco binary is installed.".to_owned(),
    }
}

fn probe_eco_entry(
    engine: BrowserEngine,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
    license: &str,
    byob_agpl_external: bool,
    cold_start_class: &str,
    notes: &str,
) -> EngineMatrixEntry {
    let discovered = discover_eco_binary_with(engine, env_override, path_env).ok();

    EngineMatrixEntry {
        engine_id: engine.as_str().to_owned(),
        engine: Some(engine),
        engine_mode: EngineMode::Eco,
        available: discovered.is_some(),
        built_in: false,
        byob_agpl_external,
        binary_path: discovered.as_ref().map(|item| item.path.clone()),
        discovery_source: discovered.as_ref().map(|item| item.source),
        license: license.to_owned(),
        supports_zero_restart_takeover: false,
        cold_start_class: cold_start_class.to_owned(),
        notes: notes.to_owned(),
    }
}

fn probe_camoufox_entry(path_env: Option<&OsStr>) -> EngineMatrixEntry {
    let binary_path = discover_camoufox_in_path(path_env);
    let available = binary_path.is_some();

    EngineMatrixEntry {
        engine_id: BrowserEngine::Camoufox.as_str().to_owned(),
        engine: Some(BrowserEngine::Camoufox),
        engine_mode: EngineMode::Full,
        available,
        built_in: false,
        byob_agpl_external: false,
        binary_path,
        discovery_source: available.then_some(DiscoverySource::PathLookup),
        license: "MPL-2.0".to_owned(),
        supports_zero_restart_takeover: true,
        cold_start_class: "~500-1100ms / ~150-300 MiB RSS".to_owned(),
        notes: "Optional Firefox/Gecko-based Full engine discovered from PATH with zero-restart takeover support.".to_owned(),
    }
}

fn discover_camoufox_in_path(path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_var = path_env?;
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in camoufox_binary_names() {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

const fn camoufox_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["camoufox.exe", "camoufox"]
    }
    #[cfg(not(windows))]
    {
        &["camoufox"]
    }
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
    use std::fs;
    use std::path::{Path, PathBuf};

    use sahasra_core::{BrowserEngine, EngineMode};
    use tempfile::tempdir;

    use super::{
        EngineMatrixReport, NATIVE_HTTP_ECO_ENGINE_ID, probe_engine_matrix,
        probe_engine_matrix_with,
    };
    use crate::discovery::DiscoverySource;
    use crate::eco_engine::EcoDiscoveryEnv;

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
    fn empty_env_reports_six_engines_with_honest_defaults_and_licenses() -> TestResult {
        let report = probe_engine_matrix_with(&EcoDiscoveryEnv::default());

        assert_eq!(report.host_os, std::env::consts::OS);
        assert_eq!(report.host_arch, std::env::consts::ARCH);
        assert_eq!(report.default_eco_engine, NATIVE_HTTP_ECO_ENGINE_ID);
        assert_eq!(report.default_full_engine, "none");

        let ids: Vec<&str> = report
            .entries
            .iter()
            .map(|entry| entry.engine_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "native_http_eco",
                "chromium",
                "obscura",
                "moli",
                "lightpanda",
                "camoufox",
            ]
        );

        let available = report.available_entries();
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].engine_id, NATIVE_HTTP_ECO_ENGINE_ID);

        let native = report
            .entry(NATIVE_HTTP_ECO_ENGINE_ID)
            .ok_or("missing native_http_eco entry")?;
        assert_eq!(native.engine, Some(BrowserEngine::NativeHttpEco));
        assert_eq!(native.engine_mode, EngineMode::Eco);
        assert!(native.available);
        assert!(native.built_in);
        assert!(!native.byob_agpl_external);
        assert_eq!(native.binary_path, None);
        assert_eq!(native.discovery_source, None);
        assert_eq!(native.license, "Apache-2.0");
        assert!(!native.supports_zero_restart_takeover);
        assert_eq!(native.cold_start_class, "<5ms / ~2 MiB RSS");

        let chromium = report.entry("chromium").ok_or("missing chromium entry")?;
        assert_eq!(chromium.engine, Some(BrowserEngine::Chromium));
        assert_eq!(chromium.engine_mode, EngineMode::Full);
        assert!(!chromium.available);
        assert!(!chromium.built_in);
        assert!(!chromium.byob_agpl_external);
        assert_eq!(chromium.license, "BSD-3-Clause");
        assert!(chromium.supports_zero_restart_takeover);
        assert!(chromium.notes.contains("R-11"));

        let obscura = report.entry("obscura").ok_or("missing obscura entry")?;
        assert_eq!(obscura.engine, Some(BrowserEngine::Obscura));
        assert_eq!(obscura.engine_mode, EngineMode::Eco);
        assert!(!obscura.available);
        assert!(!obscura.built_in);
        assert!(!obscura.byob_agpl_external);
        assert_eq!(obscura.license, "Apache-2.0");
        assert!(!obscura.supports_zero_restart_takeover);

        let moli = report.entry("moli").ok_or("missing moli entry")?;
        assert_eq!(moli.engine, Some(BrowserEngine::Moli));
        assert_eq!(moli.engine_mode, EngineMode::Eco);
        assert!(!moli.available);
        assert!(!moli.built_in);
        assert!(!moli.byob_agpl_external);
        assert_eq!(moli.license, "MIT/Apache-2.0");
        assert!(!moli.supports_zero_restart_takeover);

        let lightpanda = report
            .entry("lightpanda")
            .ok_or("missing lightpanda entry")?;
        assert_eq!(lightpanda.engine, Some(BrowserEngine::Lightpanda));
        assert_eq!(lightpanda.engine_mode, EngineMode::Eco);
        assert!(!lightpanda.available);
        assert!(!lightpanda.built_in);
        assert!(lightpanda.byob_agpl_external);
        assert_eq!(lightpanda.license, "AGPL-3.0-only");
        assert!(!lightpanda.supports_zero_restart_takeover);
        assert!(lightpanda.notes.contains("BYOB"));
        assert!(lightpanda.notes.contains("never bundled or linked"));

        let camoufox = report.entry("camoufox").ok_or("missing camoufox entry")?;
        assert_eq!(camoufox.engine, Some(BrowserEngine::Camoufox));
        assert_eq!(camoufox.engine_mode, EngineMode::Full);
        assert!(!camoufox.available);
        assert!(!camoufox.built_in);
        assert!(!camoufox.byob_agpl_external);
        assert_eq!(camoufox.license, "MPL-2.0");
        assert!(camoufox.supports_zero_restart_takeover);

        assert!(report.entry("nonexistent_engine").is_none());
        Ok(())
    }

    #[test]
    fn installed_eco_precedence_obscura_over_moli_over_lightpanda_over_native() -> TestResult {
        let dir = tempdir()?;
        let lp_bin = create_fake_binary(dir.path(), "lightpanda", true)?;
        let moli_bin = create_fake_binary(dir.path(), "moli", true)?;
        let obscura_bin = create_fake_binary(dir.path(), "obscura", true)?;

        // Lightpanda only -> default_eco_engine == "lightpanda"
        let env_lp = EcoDiscoveryEnv {
            lightpanda_bin: Some(lp_bin.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        };
        let report_lp = probe_engine_matrix_with(&env_lp);
        assert_eq!(report_lp.default_eco_engine, "lightpanda");
        let lp_entry = report_lp
            .entry("lightpanda")
            .ok_or("missing lightpanda entry")?;
        assert!(lp_entry.available);
        assert!(lp_entry.byob_agpl_external);
        assert_eq!(lp_entry.binary_path, Some(lp_bin.clone()));
        assert_eq!(
            lp_entry.discovery_source,
            Some(DiscoverySource::EnvOverride)
        );

        // Moli + Lightpanda -> default_eco_engine == "moli"
        let env_moli_lp = EcoDiscoveryEnv {
            moli_bin: Some(moli_bin.clone().into_os_string()),
            lightpanda_bin: Some(lp_bin.clone().into_os_string()),
            ..EcoDiscoveryEnv::default()
        };
        let report_moli_lp = probe_engine_matrix_with(&env_moli_lp);
        assert_eq!(report_moli_lp.default_eco_engine, "moli");
        let moli_entry = report_moli_lp.entry("moli").ok_or("missing moli entry")?;
        assert!(moli_entry.available);
        assert_eq!(moli_entry.binary_path, Some(moli_bin.clone()));
        assert_eq!(
            moli_entry.discovery_source,
            Some(DiscoverySource::EnvOverride)
        );

        // Obscura + Moli + Lightpanda -> default_eco_engine == "obscura"
        let env_all_eco = EcoDiscoveryEnv {
            obscura_bin: Some(obscura_bin.clone().into_os_string()),
            moli_bin: Some(moli_bin.into_os_string()),
            lightpanda_bin: Some(lp_bin.into_os_string()),
            ..EcoDiscoveryEnv::default()
        };
        let report_all_eco = probe_engine_matrix_with(&env_all_eco);
        assert_eq!(report_all_eco.default_eco_engine, "obscura");
        let obscura_entry = report_all_eco
            .entry("obscura")
            .ok_or("missing obscura entry")?;
        assert!(obscura_entry.available);
        assert_eq!(obscura_entry.binary_path, Some(obscura_bin));
        assert_eq!(
            obscura_entry.discovery_source,
            Some(DiscoverySource::EnvOverride)
        );
        assert_eq!(report_all_eco.available_entries().len(), 4);

        // Missing env override does not panic and falls back cleanly to native_http_eco
        let env_missing = EcoDiscoveryEnv {
            obscura_bin: Some(dir.path().join("does-not-exist").into_os_string()),
            ..EcoDiscoveryEnv::default()
        };
        let report_missing = probe_engine_matrix_with(&env_missing);
        assert_eq!(report_missing.default_eco_engine, NATIVE_HTTP_ECO_ENGINE_ID);
        assert!(
            !report_missing
                .entry("obscura")
                .ok_or("missing obscura entry")?
                .available
        );

        Ok(())
    }

    #[test]
    fn chromium_and_camoufox_discovery_sets_full_default_and_takeover_flags() -> TestResult {
        let chromium_dir = tempdir()?;
        let path_dir = tempdir()?;
        let chromium_bin = create_fake_binary(chromium_dir.path(), "chromium", true)?;
        let camoufox_bin = create_fake_binary(path_dir.path(), "camoufox", true)?;
        let path_env = std::env::join_paths([path_dir.path()])?;

        // Camoufox alone in PATH -> discovered, but default_full_engine remains "none"
        let camoufox_only_env = EcoDiscoveryEnv {
            path_env: Some(path_env.clone()),
            ..EcoDiscoveryEnv::default()
        };
        let camoufox_only = probe_engine_matrix_with(&camoufox_only_env);
        assert_eq!(camoufox_only.default_full_engine, "none");
        let cam_entry = camoufox_only
            .entry("camoufox")
            .ok_or("missing camoufox entry")?;
        assert!(cam_entry.available);
        assert_eq!(cam_entry.binary_path, Some(camoufox_bin.clone()));
        assert_eq!(
            cam_entry.discovery_source,
            Some(DiscoverySource::PathLookup)
        );
        assert!(cam_entry.supports_zero_restart_takeover);

        // Chromium + Camoufox -> default_full_engine == "chromium"
        let both_env = EcoDiscoveryEnv {
            chromium_bin_config: chromium_bin.to_str().map(str::to_owned),
            path_env: Some(path_env),
            ..EcoDiscoveryEnv::default()
        };
        let both = probe_engine_matrix_with(&both_env);
        assert_eq!(both.default_full_engine, "chromium");
        let chr_entry = both.entry("chromium").ok_or("missing chromium entry")?;
        assert!(chr_entry.available);
        assert_eq!(chr_entry.binary_path, Some(chromium_bin));
        assert_eq!(
            chr_entry.discovery_source,
            Some(DiscoverySource::ConfigOverride)
        );
        assert!(chr_entry.supports_zero_restart_takeover);

        #[cfg(unix)]
        {
            let non_exec_dir = tempdir()?;
            let _non_exec_camoufox = create_fake_binary(non_exec_dir.path(), "camoufox", false)?;
            let non_exec_path = std::env::join_paths([non_exec_dir.path()])?;
            let report = probe_engine_matrix_with(&EcoDiscoveryEnv {
                path_env: Some(non_exec_path),
                ..EcoDiscoveryEnv::default()
            });
            let entry = report.entry("camoufox").ok_or("missing camoufox entry")?;
            assert!(!entry.available);
            assert_eq!(entry.binary_path, None);
            assert_eq!(entry.discovery_source, None);
        }

        Ok(())
    }

    #[test]
    fn engine_matrix_report_json_serialization_roundtrip() -> TestResult {
        let dir = tempdir()?;
        let chromium_bin = create_fake_binary(dir.path(), "google-chrome", true)?;
        let obscura_bin = create_fake_binary(dir.path(), "obscura", true)?;
        let camoufox_bin = create_fake_binary(dir.path(), "camoufox", true)?;
        let path_env = std::env::join_paths([dir.path()])?;

        let env = EcoDiscoveryEnv {
            obscura_bin: Some(obscura_bin.into_os_string()),
            chromium_bin_env: Some(chromium_bin.into_os_string()),
            path_env: Some(path_env),
            ..EcoDiscoveryEnv::default()
        };
        let report = probe_engine_matrix_with(&env);
        assert_eq!(
            report
                .entry("camoufox")
                .ok_or("missing camoufox entry")?
                .binary_path,
            Some(camoufox_bin)
        );

        let encoded = serde_json::to_string_pretty(&report)?;
        let decoded: EngineMatrixReport = serde_json::from_str(&encoded)?;
        assert_eq!(decoded, report);
        Ok(())
    }

    #[test]
    fn probe_engine_matrix_live_environment_always_includes_builtin_native_http_eco() -> TestResult
    {
        let report = probe_engine_matrix(None);
        assert_eq!(report.entries.len(), 6);
        let native = report
            .entry(NATIVE_HTTP_ECO_ENGINE_ID)
            .ok_or("missing native_http_eco entry")?;
        assert!(native.available);
        assert!(native.built_in);
        Ok(())
    }
}
