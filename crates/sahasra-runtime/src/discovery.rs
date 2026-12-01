//! Cross-platform Chromium-compatible browser executable discovery.
//!
//! Discovery strictly respects the following precedence order:
//! 1. Non-empty `SAHASRA_CHROMIUM_BIN` environment override (must exist and be executable).
//! 2. Non-empty `chromium_bin` configuration override (must exist and be executable).
//! 3. First executable candidate from standard OS install locations.
//! 4. First executable match found by scanning `PATH`.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

use sahasra_core::{SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};
use tracing::debug;

/// Environment variable overriding Chromium binary discovery.
pub const SAHASRA_CHROMIUM_BIN_ENV: &str = "SAHASRA_CHROMIUM_BIN";

/// Provenance indicating how a Chromium-compatible browser binary was located.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    EnvOverride,
    ConfigOverride,
    StandardPath,
    PathLookup,
}

impl DiscoverySource {
    /// Returns the canonical `snake_case` name of this discovery source.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EnvOverride => "env_override",
            Self::ConfigOverride => "config_override",
            Self::StandardPath => "standard_path",
            Self::PathLookup => "path_lookup",
        }
    }
}

impl fmt::Display for DiscoverySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resolved browser executable metadata returned by Chromium discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredBrowser {
    pub path: PathBuf,
    pub source: DiscoverySource,
    pub kind: String,
}

/// Returns standard OS-specific candidate paths for Chromium-compatible browsers.
pub fn standard_chromium_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ]
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/usr/bin/chromium-browser"),
            PathBuf::from("/usr/bin/google-chrome"),
            PathBuf::from("/usr/bin/google-chrome-stable"),
            PathBuf::from("/snap/bin/chromium"),
        ]
    }

    #[cfg(target_os = "windows")]
    {
        windows_chromium_candidates_from(
            std::env::var_os("ProgramFiles").as_deref(),
            std::env::var_os("ProgramFiles(x86)").as_deref(),
            std::env::var_os("LocalAppData").as_deref(),
        )
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        Vec::new()
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_chromium_candidates_from(
    program_files: Option<&OsStr>,
    program_files_x86: Option<&OsStr>,
    local_app_data: Option<&OsStr>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for base in [program_files, program_files_x86, local_app_data]
        .into_iter()
        .flatten()
    {
        if base.to_string_lossy().trim().is_empty() {
            continue;
        }
        let root = PathBuf::from(base);
        candidates.push(
            root.join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
        );
        candidates.push(root.join("Chromium").join("Application").join("chrome.exe"));
    }

    if candidates.is_empty() {
        candidates.extend([
            PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
            PathBuf::from(r"C:\Program Files\Chromium\Application\chrome.exe"),
        ]);
    }

    candidates
}

fn make_discovered(path: PathBuf, source: DiscoverySource) -> DiscoveredBrowser {
    let discovered = DiscoveredBrowser {
        kind: detect_browser_kind(&path),
        path,
        source,
    };
    debug!(
        source = %discovered.source,
        kind = %discovered.kind,
        path = %discovered.path.display(),
        "discovered Chromium browser"
    );
    discovered
}

/// Discovers a Chromium-compatible browser executable using explicit injectable inputs.
///
/// This pure-input entry point avoids mutating process environment variables and is safe
/// for deterministic unit testing under Rust 2024's `#![deny(unsafe_code)]`.
pub fn discover_chromium_with(
    env_override: Option<&OsStr>,
    config_override: Option<&str>,
    standard_candidates: &[PathBuf],
    path_env: Option<&OsStr>,
) -> SahasraResult<DiscoveredBrowser> {
    if let Some(raw_env) = env_override
        && !raw_env.to_string_lossy().trim().is_empty()
    {
        let path = PathBuf::from(raw_env);
        if is_executable_file(&path) {
            return Ok(make_discovered(path, DiscoverySource::EnvOverride));
        }
        return Err(SahasraError::BrowserNotFound(format!(
            "{SAHASRA_CHROMIUM_BIN_ENV} points to `{}` which does not exist or is not executable",
            path.display()
        )));
    }

    if let Some(raw_cfg) = config_override {
        let trimmed = raw_cfg.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if is_executable_file(&path) {
                return Ok(make_discovered(path, DiscoverySource::ConfigOverride));
            }
            return Err(SahasraError::BrowserNotFound(format!(
                "configured chromium_bin `{}` does not exist or is not executable",
                path.display()
            )));
        }
    }

    for candidate in standard_candidates {
        if is_executable_file(candidate) {
            return Ok(make_discovered(
                candidate.clone(),
                DiscoverySource::StandardPath,
            ));
        }
    }

    if let Some(path_var) = path_env {
        let binary_names = path_lookup_binary_names();
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in binary_names {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Ok(make_discovered(candidate, DiscoverySource::PathLookup));
                }
            }
        }
    }

    Err(SahasraError::BrowserNotFound(format!(
        "no Chromium-compatible browser executable found via {SAHASRA_CHROMIUM_BIN_ENV}, chromium_bin config, standard install paths, or PATH"
    )))
}

/// Discovers a Chromium-compatible browser executable from the live environment and optional config.
pub fn discover_chromium(config_override: Option<&str>) -> SahasraResult<DiscoveredBrowser> {
    let env_override = std::env::var_os(SAHASRA_CHROMIUM_BIN_ENV);
    let standard_candidates = standard_chromium_candidates();
    let path_env = std::env::var_os("PATH");
    discover_chromium_with(
        env_override.as_deref(),
        config_override,
        &standard_candidates,
        path_env.as_deref(),
    )
}

const fn path_lookup_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "chromium.exe",
            "chromium-browser.exe",
            "google-chrome.exe",
            "google-chrome-stable.exe",
            "chrome.exe",
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
        ]
    }
    #[cfg(not(windows))]
    {
        &[
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
        ]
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

fn detect_browser_kind(path: &Path) -> String {
    let file_name = path.file_name().map_or_else(String::new, |name| {
        name.to_string_lossy().to_ascii_lowercase()
    });
    let full_path = path.to_string_lossy().to_ascii_lowercase();

    if file_name.contains("brave") || full_path.contains("brave") {
        "brave".to_owned()
    } else if file_name.contains("edge")
        || file_name.contains("msedge")
        || full_path.contains("microsoft edge")
    {
        "edge".to_owned()
    } else if file_name.contains("chromium") || full_path.contains("chromium") {
        "chromium".to_owned()
    } else if file_name.contains("chrome") || full_path.contains("google chrome") {
        "chrome".to_owned()
    } else {
        "chromium".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};

    use sahasra_core::ErrorCode;
    use tempfile::tempdir;

    use super::{
        DiscoverySource, SAHASRA_CHROMIUM_BIN_ENV, discover_chromium_with,
        standard_chromium_candidates, windows_chromium_candidates_from,
    };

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
    fn env_override_takes_highest_precedence() -> TestResult {
        let dir = tempdir()?;
        let env_bin = create_fake_binary(dir.path(), "google-chrome", true)?;
        let cfg_bin = create_fake_binary(dir.path(), "chromium", true)?;
        let std_bin = create_fake_binary(dir.path(), "Brave Browser", true)?;
        let path_env = std::env::join_paths([dir.path()])?;

        let discovered = discover_chromium_with(
            Some(env_bin.as_os_str()),
            cfg_bin.to_str(),
            &[std_bin],
            Some(path_env.as_os_str()),
        )?;

        assert_eq!(discovered.path, env_bin);
        assert_eq!(discovered.source, DiscoverySource::EnvOverride);
        assert_eq!(discovered.kind, "chrome");
        Ok(())
    }

    #[test]
    fn invalid_env_override_fails_without_fallback() -> TestResult {
        let dir = tempdir()?;
        let cfg_bin = create_fake_binary(dir.path(), "chromium", true)?;
        let missing_env = dir.path().join("does-not-exist");

        let Err(err) = discover_chromium_with(
            Some(missing_env.as_os_str()),
            cfg_bin.to_str(),
            std::slice::from_ref(&cfg_bin),
            None,
        ) else {
            panic!("expected BrowserNotFound for missing env override");
        };
        assert_eq!(err.code(), ErrorCode::BrowserNotFound);
        assert!(err.to_string().contains(SAHASRA_CHROMIUM_BIN_ENV));

        #[cfg(unix)]
        {
            let non_exec = create_fake_binary(dir.path(), "non-exec-chrome", false)?;
            let Err(non_exec_err) = discover_chromium_with(
                Some(non_exec.as_os_str()),
                cfg_bin.to_str(),
                std::slice::from_ref(&cfg_bin),
                None,
            ) else {
                panic!("expected BrowserNotFound for non-executable file");
            };
            assert_eq!(non_exec_err.code(), ErrorCode::BrowserNotFound);
        }

        Ok(())
    }

    #[test]
    fn blank_env_override_falls_through_to_config_override() -> TestResult {
        let dir = tempdir()?;
        let cfg_bin = create_fake_binary(dir.path(), "chromium-browser", true)?;
        let std_bin = create_fake_binary(dir.path(), "google-chrome", true)?;

        let discovered =
            discover_chromium_with(Some(OsStr::new("   ")), cfg_bin.to_str(), &[std_bin], None)?;
        assert_eq!(discovered.path, cfg_bin);
        assert_eq!(discovered.source, DiscoverySource::ConfigOverride);
        assert_eq!(discovered.kind, "chromium");
        Ok(())
    }

    #[test]
    fn invalid_config_override_rejects_directories_and_missing_files() -> TestResult {
        let dir = tempdir()?;
        let std_bin = create_fake_binary(dir.path(), "chromium", true)?;

        let Err(dir_err) = discover_chromium_with(
            None,
            dir.path().to_str(),
            std::slice::from_ref(&std_bin),
            None,
        ) else {
            panic!("expected BrowserNotFound for directory override");
        };
        assert_eq!(dir_err.code(), ErrorCode::BrowserNotFound);

        let missing = dir.path().join("missing-chromium");
        let Err(missing_err) = discover_chromium_with(None, missing.to_str(), &[std_bin], None)
        else {
            panic!("expected BrowserNotFound for missing config bin");
        };
        assert_eq!(missing_err.code(), ErrorCode::BrowserNotFound);
        Ok(())
    }

    #[test]
    fn standard_candidates_picks_first_executable_file() -> TestResult {
        let dir = tempdir()?;
        let missing = dir.path().join("missing-browser");
        let non_exec = create_fake_binary(dir.path(), "not-executable", false)?;
        let brave_bin = create_fake_binary(dir.path(), "Brave Browser", true)?;
        let edge_bin = create_fake_binary(dir.path(), "Microsoft Edge", true)?;

        let candidates = if cfg!(unix) {
            vec![missing, non_exec, brave_bin.clone(), edge_bin]
        } else {
            vec![missing, brave_bin.clone(), edge_bin]
        };

        let discovered = discover_chromium_with(None, None, &candidates, None)?;
        assert_eq!(discovered.path, brave_bin);
        assert_eq!(discovered.source, DiscoverySource::StandardPath);
        assert_eq!(discovered.kind, "brave");
        Ok(())
    }

    #[test]
    fn path_lookup_discovers_chromium_in_order() -> TestResult {
        let first_dir = tempdir()?;
        let second_dir = tempdir()?;
        let chrome_bin = create_fake_binary(second_dir.path(), "google-chrome-stable", true)?;
        let path_env = std::env::join_paths([first_dir.path(), second_dir.path()])?;

        let discovered = discover_chromium_with(None, Some("  "), &[], Some(path_env.as_os_str()))?;
        assert_eq!(discovered.path, chrome_bin);
        assert_eq!(discovered.source, DiscoverySource::PathLookup);
        assert_eq!(discovered.kind, "chrome");
        Ok(())
    }

    #[test]
    fn returns_browser_not_found_without_panicking_when_absent() -> TestResult {
        let empty_dir = tempdir()?;
        let path_env = std::env::join_paths([empty_dir.path()])?;
        let missing = empty_dir.path().join("nonexistent-chrome");

        let Err(err) = discover_chromium_with(None, None, &[missing], Some(path_env.as_os_str()))
        else {
            panic!("expected BrowserNotFound when no browser exists");
        };
        assert_eq!(err.code(), ErrorCode::BrowserNotFound);
        Ok(())
    }

    #[test]
    fn standard_candidates_and_windows_builder_cover_platforms() -> TestResult {
        let candidates = standard_chromium_candidates();
        assert!(!candidates.is_empty());

        let win_candidates = windows_chromium_candidates_from(
            Some(OsStr::new(r"C:\Program Files")),
            Some(OsStr::new(r"C:\Program Files (x86)")),
            Some(OsStr::new(r"C:\Users\dev\AppData\Local")),
        );
        assert_eq!(win_candidates.len(), 6);
        assert!(
            win_candidates
                .iter()
                .any(|p| p.to_string_lossy().contains("Google")
                    && p.to_string_lossy().contains("chrome.exe"))
        );
        assert!(
            win_candidates
                .iter()
                .any(|p| p.to_string_lossy().contains("Chromium")
                    && p.to_string_lossy().contains("chrome.exe"))
        );

        let serialized = serde_json::to_string(&DiscoverySource::PathLookup)?;
        assert_eq!(serialized, "\"path_lookup\"");
        let parsed: DiscoverySource = serde_json::from_str(&serialized)?;
        assert_eq!(parsed, DiscoverySource::PathLookup);
        assert_eq!(parsed.to_string(), "path_lookup");
        Ok(())
    }
}
