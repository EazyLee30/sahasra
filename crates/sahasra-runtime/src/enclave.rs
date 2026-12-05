//! Isolated Enclave filesystem layout, atomic `enclave.toml` persistence, and profile hardening.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::{Command, Stdio};

use sahasra_core::{EnclaveConfig, SahasraError, SahasraPaths, SahasraResult};
use serde::{Deserialize, Serialize};
use tracing::debug;
use uuid::Uuid;

/// Result summary returned after cloning an Enclave browser profile via Copy-on-Write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneProfileReport {
    pub source: String,
    pub destination: String,
    pub strategy: String,
    pub files_copied: usize,
    pub destination_dir: PathBuf,
}

/// Materialized filesystem layout and validated configuration for a named Enclave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnclaveLayout {
    pub name: String,
    pub root_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub config_path: PathBuf,
    pub checkpoints_dir: PathBuf,
    pub config: EnclaveConfig,
}

/// Manages on-disk Enclave directories, isolated browser profiles, and `enclave.toml` configs.
#[derive(Debug, Clone)]
pub struct EnclaveManager {
    paths: SahasraPaths,
}

impl EnclaveManager {
    /// Creates a new [`EnclaveManager`] rooted at `paths`.
    pub const fn new(paths: SahasraPaths) -> Self {
        Self { paths }
    }

    /// Returns the underlying [`SahasraPaths`] layout.
    pub const fn paths(&self) -> &SahasraPaths {
        &self.paths
    }

    /// Ensures `<home_dir>` and `<home_dir>/enclaves` exist with private permissions (`0o700` on Unix).
    pub fn ensure_home_layout(&self) -> SahasraResult<()> {
        ensure_dir_private(&self.paths.home_dir)?;
        ensure_dir_private(&self.paths.enclaves_dir)?;
        Ok(())
    }

    /// Ensures a named Enclave exists on disk, loading existing `enclave.toml` or writing defaults.
    pub fn ensure_enclave(&self, name: &str) -> SahasraResult<EnclaveLayout> {
        validate_enclave_name(name)?;
        self.ensure_home_layout()?;

        let root_dir = self.paths.enclave_dir(name);
        let profile_dir = self.paths.enclave_profile_dir(name);
        let config_path = self.paths.enclave_config_path(name);
        let checkpoints_dir = root_dir.join("checkpoints");

        reject_if_symlink(&root_dir, "enclave root directory")?;
        reject_if_symlink(&profile_dir, "enclave profile directory")?;
        reject_if_symlink(&checkpoints_dir, "enclave checkpoints directory")?;
        reject_if_symlink(&config_path, "enclave configuration file")?;

        ensure_dir_private(&root_dir)?;
        ensure_dir_private(&profile_dir)?;
        ensure_dir_private(&checkpoints_dir)?;
        verify_path_within_enclaves(&self.paths.enclaves_dir, &root_dir, name)?;

        let config = match fs::symlink_metadata(&config_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SahasraError::PolicyDenied(format!(
                        "enclave `{name}` config path {} must not be a symlink",
                        config_path.display()
                    )));
                }
                let raw = fs::read_to_string(&config_path).map_err(|err| {
                    SahasraError::Internal(format!(
                        "failed to read enclave config {}: {err}",
                        config_path.display()
                    ))
                })?;
                let parsed = EnclaveConfig::from_toml_str(&raw)?;
                if parsed.enclave.name != name {
                    return Err(SahasraError::InvalidConfig(format!(
                        "enclave config {} declares name `{}` but resides under `{name}`",
                        config_path.display(),
                        parsed.enclave.name
                    )));
                }
                parsed
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let default_cfg = EnclaveConfig::default_for(name);
                default_cfg.validate()?;
                let serialized = default_cfg.to_toml_string()?;
                write_file_atomic(&config_path, &serialized)?;
                default_cfg
            }
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to inspect enclave config {}: {err}",
                    config_path.display()
                )));
            }
        };

        let layout = EnclaveLayout {
            name: name.to_owned(),
            root_dir,
            profile_dir,
            config_path,
            checkpoints_dir,
            config,
        };
        self.verify_profile_permissions(&layout)?;

        debug!(
            enclave = %layout.name,
            profile_dir = %layout.profile_dir.display(),
            "ensured enclave layout"
        );
        Ok(layout)
    }

    /// Loads and validates an existing Enclave from disk.
    pub fn load_enclave(&self, name: &str) -> SahasraResult<EnclaveLayout> {
        validate_enclave_name(name)?;

        let root_dir = self.paths.enclave_dir(name);
        let profile_dir = self.paths.enclave_profile_dir(name);
        let config_path = self.paths.enclave_config_path(name);
        let checkpoints_dir = root_dir.join("checkpoints");

        let root_meta = match fs::symlink_metadata(&root_dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(SahasraError::EnclaveNotFound(name.to_owned()));
            }
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to inspect enclave directory {}: {err}",
                    root_dir.display()
                )));
            }
        };
        if root_meta.file_type().is_symlink() {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{name}` directory {} must not be a symlink",
                root_dir.display()
            )));
        }
        if !root_meta.is_dir() {
            return Err(SahasraError::EnclaveNotFound(name.to_owned()));
        }

        let cfg_meta = match fs::symlink_metadata(&config_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(SahasraError::EnclaveNotFound(name.to_owned()));
            }
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to inspect enclave config {}: {err}",
                    config_path.display()
                )));
            }
        };
        if cfg_meta.file_type().is_symlink() {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{name}` config {} must not be a symlink",
                config_path.display()
            )));
        }

        let raw = fs::read_to_string(&config_path).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to read enclave config {}: {err}",
                config_path.display()
            ))
        })?;
        let config = EnclaveConfig::from_toml_str(&raw)?;
        if config.enclave.name != name {
            return Err(SahasraError::InvalidConfig(format!(
                "enclave config {} declares name `{}` but resides under `{name}`",
                config_path.display(),
                config.enclave.name
            )));
        }

        Ok(EnclaveLayout {
            name: name.to_owned(),
            root_dir,
            profile_dir,
            config_path,
            checkpoints_dir,
            config,
        })
    }

    /// Validates and atomically persists an [`EnclaveConfig`], ensuring all Enclave directories exist.
    pub fn save_enclave_config(&self, config: &EnclaveConfig) -> SahasraResult<EnclaveLayout> {
        config.validate()?;
        self.ensure_home_layout()?;

        let name = config.enclave.name.as_str();
        let root_dir = self.paths.enclave_dir(name);
        let profile_dir = self.paths.enclave_profile_dir(name);
        let config_path = self.paths.enclave_config_path(name);
        let checkpoints_dir = root_dir.join("checkpoints");

        reject_if_symlink(&root_dir, "enclave root directory")?;
        reject_if_symlink(&profile_dir, "enclave profile directory")?;
        reject_if_symlink(&checkpoints_dir, "enclave checkpoints directory")?;
        reject_if_symlink(&config_path, "enclave configuration file")?;

        ensure_dir_private(&root_dir)?;
        ensure_dir_private(&profile_dir)?;
        ensure_dir_private(&checkpoints_dir)?;
        verify_path_within_enclaves(&self.paths.enclaves_dir, &root_dir, name)?;

        let serialized = config.to_toml_string()?;
        write_file_atomic(&config_path, &serialized)?;

        let layout = EnclaveLayout {
            name: name.to_owned(),
            root_dir,
            profile_dir,
            config_path,
            checkpoints_dir,
            config: config.clone(),
        };
        self.verify_profile_permissions(&layout)?;
        Ok(layout)
    }

    /// Lists all valid Enclaves under `enclaves_dir`, sorted alphabetically by name.
    ///
    /// Returns an empty vector if `enclaves_dir` has not yet been created.
    pub fn list_enclaves(&self) -> SahasraResult<Vec<EnclaveLayout>> {
        let entries = match fs::read_dir(&self.paths.enclaves_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to read enclaves directory {}: {err}",
                    self.paths.enclaves_dir.display()
                )));
            }
        };

        let mut layouts = Vec::new();
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to read entry in {}: {err}",
                    self.paths.enclaves_dir.display()
                ))
            })?;
            let file_type = entry.file_type().map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect entry {}: {err}",
                    entry.path().display()
                ))
            })?;
            if !file_type.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if validate_enclave_name(&name).is_err() {
                continue;
            }
            if !self.paths.enclave_config_path(&name).exists() {
                continue;
            }
            layouts.push(self.load_enclave(&name)?);
        }

        layouts.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(layouts)
    }

    /// Verifies that `layout.profile_dir` is a real directory contained within `enclaves_dir`
    /// with owner-only (`0o700`) permissions on Unix.
    pub fn verify_profile_permissions(&self, layout: &EnclaveLayout) -> SahasraResult<()> {
        let symlink_meta = match fs::symlink_metadata(&layout.profile_dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(SahasraError::EnclaveNotFound(format!(
                    "enclave `{}` profile directory {} does not exist",
                    layout.name,
                    layout.profile_dir.display()
                )));
            }
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to inspect profile directory {}: {err}",
                    layout.profile_dir.display()
                )));
            }
        };

        if symlink_meta.file_type().is_symlink() {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{}` profile directory {} must not be a symlink",
                layout.name,
                layout.profile_dir.display()
            )));
        }
        if !symlink_meta.is_dir() {
            return Err(SahasraError::InvalidConfig(format!(
                "enclave `{}` profile path {} is not a directory",
                layout.name,
                layout.profile_dir.display()
            )));
        }

        verify_path_within_enclaves(&self.paths.enclaves_dir, &layout.profile_dir, &layout.name)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = symlink_meta.permissions().mode() & 0o777;
            if mode != 0o700 {
                return Err(SahasraError::PolicyDenied(format!(
                    "enclave `{}` profile directory {} has permissions {mode:04o}; expected 0700",
                    layout.name,
                    layout.profile_dir.display()
                )));
            }
        }

        Ok(())
    }

    /// Formats the Chromium `--user-data-dir=<profile_dir>` command-line flag for an Enclave.
    pub fn chromium_user_data_dir_arg(layout: &EnclaveLayout) -> String {
        format!("--user-data-dir={}", layout.profile_dir.display())
    }

    /// Clones `source`'s isolated browser profile directory into `destination` using OS Copy-on-Write
    /// (`clonefile(2)` via `cp -c -R` on macOS, `cp --reflink=auto` on Linux, or safe recursive copy fallback).
    pub fn clone_profile_cow(
        &self,
        source: &str,
        destination: &str,
    ) -> SahasraResult<CloneProfileReport> {
        validate_enclave_name(source)?;
        validate_enclave_name(destination)?;
        if source == destination {
            return Err(SahasraError::InvalidConfig(format!(
                "cannot clone enclave `{source}` onto itself"
            )));
        }

        let src_layout = self.load_enclave(source)?;
        verify_existing_profile_dir(&self.paths.enclaves_dir, &src_layout.profile_dir, source)?;
        let entry_count = scan_profile_reject_symlinks(&src_layout.profile_dir, source)?;

        let mut dst_layout = self.ensure_enclave(destination)?;
        ensure_dir_empty(&dst_layout.profile_dir)?;

        let strategy = clone_profile_contents(
            &src_layout.profile_dir,
            &dst_layout.profile_dir,
            entry_count,
        )?;

        set_dir_permissions_private(&dst_layout.profile_dir).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to set private permissions on {}: {err}",
                dst_layout.profile_dir.display()
            ))
        })?;

        dst_layout.config.enclave.cow_clone_from = Some(source.to_owned());
        let dst_layout = self.save_enclave_config(&dst_layout.config)?;
        let files_copied =
            count_regular_files_reject_symlinks(&dst_layout.profile_dir, destination)?;

        Ok(CloneProfileReport {
            source: source.to_owned(),
            destination: destination.to_owned(),
            strategy,
            files_copied,
            destination_dir: dst_layout.profile_dir,
        })
    }
}

fn verify_existing_profile_dir(
    enclaves_dir: &Path,
    profile_dir: &Path,
    name: &str,
) -> SahasraResult<()> {
    let meta = match fs::symlink_metadata(profile_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SahasraError::EnclaveNotFound(format!(
                "enclave `{name}` profile directory {} does not exist",
                profile_dir.display()
            )));
        }
        Err(err) => {
            return Err(SahasraError::Internal(format!(
                "failed to inspect profile directory {}: {err}",
                profile_dir.display()
            )));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(SahasraError::PolicyDenied(format!(
            "enclave `{name}` profile directory {} must not be a symlink",
            profile_dir.display()
        )));
    }
    if !meta.is_dir() {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave `{name}` profile path {} is not a directory",
            profile_dir.display()
        )));
    }
    verify_path_within_enclaves(enclaves_dir, profile_dir, name)
}

fn scan_profile_reject_symlinks(profile_dir: &Path, enclave_name: &str) -> SahasraResult<usize> {
    let mut entries_seen = 0usize;
    let mut stack = vec![profile_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to read profile directory {}: {err}",
                dir.display()
            ))
        })?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect entry in {}: {err}",
                    dir.display()
                ))
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                SahasraError::Internal(format!("failed to inspect {}: {err}", path.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(SahasraError::PolicyDenied(format!(
                    "enclave `{enclave_name}` profile contains disallowed symlink {}",
                    path.display()
                )));
            }
            entries_seen += 1;
            if meta.is_dir() {
                stack.push(path);
            } else if !meta.is_file() {
                return Err(SahasraError::InvalidConfig(format!(
                    "enclave `{enclave_name}` profile contains unsupported non-regular entry {}",
                    path.display()
                )));
            }
        }
    }
    Ok(entries_seen)
}

fn count_regular_files_reject_symlinks(
    profile_dir: &Path,
    enclave_name: &str,
) -> SahasraResult<usize> {
    let mut files = 0usize;
    let mut stack = vec![profile_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to read profile directory {}: {err}",
                dir.display()
            ))
        })?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect entry in {}: {err}",
                    dir.display()
                ))
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                SahasraError::Internal(format!("failed to inspect {}: {err}", path.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(SahasraError::PolicyDenied(format!(
                    "enclave `{enclave_name}` profile contains disallowed symlink {}",
                    path.display()
                )));
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                files += 1;
            }
        }
    }
    Ok(files)
}

fn ensure_dir_empty(dir: &Path) -> SahasraResult<()> {
    let mut entries = fs::read_dir(dir).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to read destination profile directory {}: {err}",
            dir.display()
        ))
    })?;
    if entries.next().is_some() {
        return Err(SahasraError::InvalidConfig(format!(
            "destination enclave profile directory is not empty: {}",
            dir.display()
        )));
    }
    Ok(())
}

fn clone_profile_contents(
    src_profile: &Path,
    dst_profile: &Path,
    entry_count: usize,
) -> SahasraResult<String> {
    if entry_count == 0 {
        return Ok("empty_profile".to_owned());
    }

    #[cfg(target_os = "macos")]
    {
        let src_dot = src_profile.join(".");
        let status = Command::new("cp")
            .args(["-c", "-R", "--"])
            .arg(&src_dot)
            .arg(dst_profile)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Ok(exit) = status
            && exit.success()
        {
            return Ok("apfs_clonefile".to_owned());
        }
        clear_directory_contents(dst_profile)?;
        copy_dir_recursive_safe(src_profile, dst_profile)?;
        Ok("recursive_copy".to_owned())
    }

    #[cfg(target_os = "linux")]
    {
        let src_dot = src_profile.join(".");
        let status = Command::new("cp")
            .args(["--reflink=auto", "-R", "-P", "--"])
            .arg(&src_dot)
            .arg(dst_profile)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Ok(exit) = status
            && exit.success()
        {
            return Ok("linux_reflink".to_owned());
        }
        clear_directory_contents(dst_profile)?;
        copy_dir_recursive_safe(src_profile, dst_profile)?;
        Ok("recursive_copy".to_owned())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        copy_dir_recursive_safe(src_profile, dst_profile)?;
        Ok("recursive_copy".to_owned())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn clear_directory_contents(dir: &Path) -> SahasraResult<()> {
    let entries = fs::read_dir(dir).map_err(|err| {
        SahasraError::Internal(format!("failed to read {}: {err}", dir.display()))
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to inspect entry in {}: {err}",
                dir.display()
            ))
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            SahasraError::Internal(format!("failed to inspect {}: {err}", path.display()))
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            fs::remove_file(&path).map_err(|err| {
                SahasraError::Internal(format!("failed to remove {}: {err}", path.display()))
            })?;
        } else {
            fs::remove_dir_all(&path).map_err(|err| {
                SahasraError::Internal(format!("failed to remove {}: {err}", path.display()))
            })?;
        }
    }
    Ok(())
}

fn copy_dir_recursive_safe(src_root: &Path, dst_root: &Path) -> SahasraResult<()> {
    let mut stack = vec![(src_root.to_path_buf(), dst_root.to_path_buf())];
    while let Some((src_dir, dst_dir)) = stack.pop() {
        fs::create_dir_all(&dst_dir).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create directory {}: {err}",
                dst_dir.display()
            ))
        })?;
        let entries = fs::read_dir(&src_dir).map_err(|err| {
            SahasraError::Internal(format!("failed to read {}: {err}", src_dir.display()))
        })?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect entry in {}: {err}",
                    src_dir.display()
                ))
            })?;
            let src_path = entry.path();
            let dst_path = dst_dir.join(entry.file_name());
            let meta = fs::symlink_metadata(&src_path).map_err(|err| {
                SahasraError::Internal(format!("failed to inspect {}: {err}", src_path.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(SahasraError::PolicyDenied(format!(
                    "cannot copy disallowed symlink {}",
                    src_path.display()
                )));
            }
            if meta.is_dir() {
                stack.push((src_path, dst_path));
            } else if meta.is_file() {
                fs::copy(&src_path, &dst_path).map_err(|err| {
                    SahasraError::Internal(format!(
                        "failed copying {} to {}: {err}",
                        src_path.display(),
                        dst_path.display()
                    ))
                })?;
            } else {
                return Err(SahasraError::InvalidConfig(format!(
                    "cannot copy unsupported non-regular entry {}",
                    src_path.display()
                )));
            }
        }
    }
    Ok(())
}

fn validate_enclave_name(name: &str) -> SahasraResult<()> {
    EnclaveConfig::default_for(name).validate()
}

fn reject_if_symlink(path: &Path, label: &str) -> SahasraResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(SahasraError::PolicyDenied(format!(
            "{label} {} must not be a symlink",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SahasraError::Internal(format!(
            "failed to inspect {label} {}: {err}",
            path.display()
        ))),
    }
}

fn verify_path_within_enclaves(
    enclaves_dir: &Path,
    target: &Path,
    name: &str,
) -> SahasraResult<()> {
    let canonical_enclaves = fs::canonicalize(enclaves_dir).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to canonicalize enclaves directory {}: {err}",
            enclaves_dir.display()
        ))
    })?;
    let canonical_target = fs::canonicalize(target).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to canonicalize enclave `{name}` path {}: {err}",
            target.display()
        ))
    })?;

    if !canonical_target.starts_with(&canonical_enclaves) || canonical_target == canonical_enclaves
    {
        return Err(SahasraError::PolicyDenied(format!(
            "enclave `{name}` path {} escapes enclaves root {}",
            canonical_target.display(),
            canonical_enclaves.display()
        )));
    }
    Ok(())
}

fn ensure_dir_private(path: &Path) -> SahasraResult<()> {
    fs::create_dir_all(path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create directory {}: {err}",
            path.display()
        ))
    })?;
    set_dir_permissions_private(path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to set private permissions on {}: {err}",
            path.display()
        ))
    })?;
    Ok(())
}

fn set_dir_permissions_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn set_file_permissions_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn write_file_atomic(path: &Path, contents: &str) -> SahasraResult<()> {
    let parent = path.parent().ok_or_else(|| {
        SahasraError::Internal(format!(
            "cannot determine parent directory for {}",
            path.display()
        ))
    })?;
    let file_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("enclave.toml");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4().simple()));

    let write_res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;

        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        set_file_permissions_private(&tmp_path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(SahasraError::Internal(format!(
            "failed to write temporary file {}: {err}",
            tmp_path.display()
        )));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SahasraError::Internal(format!(
            "failed to atomically replace {}: {err}",
            path.display()
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sahasra_core::{EnclaveConfig, EnclavePolicyMode, ErrorCode, SahasraPaths};
    use tempfile::tempdir;

    use super::EnclaveManager;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn ensure_home_and_enclave_creates_isolated_private_layout() -> TestResult {
        let tmp = tempdir()?;
        let paths = SahasraPaths::from_home(tmp.path().join(".sahasra"));
        let manager = EnclaveManager::new(paths.clone());
        assert_eq!(manager.paths(), &paths);

        assert!(manager.list_enclaves()?.is_empty());

        let layout = manager.ensure_enclave("work-prod")?;
        assert_eq!(layout.name, "work-prod");
        assert_eq!(layout.root_dir, paths.enclave_dir("work-prod"));
        assert_eq!(layout.profile_dir, paths.enclave_profile_dir("work-prod"));
        assert_eq!(layout.config_path, paths.enclave_config_path("work-prod"));
        assert_eq!(
            layout.checkpoints_dir,
            paths.enclave_dir("work-prod").join("checkpoints")
        );
        assert!(layout.root_dir.is_dir());
        assert!(layout.profile_dir.is_dir());
        assert!(layout.checkpoints_dir.is_dir());
        assert!(layout.config_path.is_file());
        assert_eq!(layout.config.enclave.name, "work-prod");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let home_mode = fs::metadata(&paths.home_dir)?.permissions().mode() & 0o777;
            let enclaves_mode = fs::metadata(&paths.enclaves_dir)?.permissions().mode() & 0o777;
            let profile_mode = fs::metadata(&layout.profile_dir)?.permissions().mode() & 0o777;
            let config_mode = fs::metadata(&layout.config_path)?.permissions().mode() & 0o777;
            assert_eq!(home_mode, 0o700);
            assert_eq!(enclaves_mode, 0o700);
            assert_eq!(profile_mode, 0o700);
            assert_eq!(config_mode, 0o600);
        }

        let arg = EnclaveManager::chromium_user_data_dir_arg(&layout);
        assert_eq!(
            arg,
            format!("--user-data-dir={}", layout.profile_dir.display())
        );
        Ok(())
    }

    #[test]
    fn rejects_path_traversal_and_invalid_enclave_names() -> TestResult {
        let tmp = tempdir()?;
        let manager = EnclaveManager::new(SahasraPaths::from_home(tmp.path().join(".sahasra")));

        for bad_name in ["", "../escape", "..", "nested/name", r"win\path", "-bad"] {
            let Err(err) = manager.ensure_enclave(bad_name) else {
                panic!("expected InvalidConfig for `{bad_name}`");
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }
        Ok(())
    }

    #[test]
    fn save_load_and_list_enclaves_sorted() -> TestResult {
        let tmp = tempdir()?;
        let manager = EnclaveManager::new(SahasraPaths::from_home(tmp.path().join(".sahasra")));

        let Err(missing) = manager.load_enclave("unknown") else {
            panic!("expected EnclaveNotFound for unknown enclave");
        };
        assert_eq!(missing.code(), ErrorCode::EnclaveNotFound);

        let mut finance = EnclaveConfig::default_for("zeta-finance");
        finance.policy.mode = EnclavePolicyMode::HumanOnly;
        finance.enclave.description = "Sensitive banking vault".to_owned();
        let saved_finance = manager.save_enclave_config(&finance)?;
        assert_eq!(
            saved_finance.config.policy.mode,
            EnclavePolicyMode::HumanOnly
        );

        let alpha = manager.ensure_enclave("alpha-qa")?;
        assert_eq!(alpha.name, "alpha-qa");
        assert_ne!(alpha.profile_dir, saved_finance.profile_dir);

        // Re-ensuring preserves customized config rather than overwriting it.
        let reloaded = manager.ensure_enclave("zeta-finance")?;
        assert_eq!(reloaded.config, finance);

        let loaded = manager.load_enclave("zeta-finance")?;
        assert_eq!(loaded.config, finance);

        let listed = manager.list_enclaves()?;
        let names: Vec<&str> = listed.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["alpha-qa", "zeta-finance"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn verify_profile_permissions_blocks_insecure_mode_and_symlink_escape() -> TestResult {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempdir()?;
        let outside = tmp.path().join("outside-profile");
        fs::create_dir_all(&outside)?;
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700))?;

        let paths = SahasraPaths::from_home(tmp.path().join(".sahasra"));
        let manager = EnclaveManager::new(paths.clone());
        let layout = manager.ensure_enclave("sandbox")?;

        // Broad permissions fail verification.
        fs::set_permissions(&layout.profile_dir, fs::Permissions::from_mode(0o755))?;
        let Err(mode_err) = manager.verify_profile_permissions(&layout) else {
            panic!("expected PolicyDenied for 0755 profile directory");
        };
        assert_eq!(mode_err.code(), ErrorCode::PolicyDenied);

        // Restore valid mode and confirm verification succeeds again.
        fs::set_permissions(&layout.profile_dir, fs::Permissions::from_mode(0o700))?;
        manager.verify_profile_permissions(&layout)?;

        // Replace profile_dir with symlink pointing outside enclaves_dir.
        fs::remove_dir_all(&layout.profile_dir)?;
        symlink(&outside, &layout.profile_dir)?;

        let Err(symlink_err) = manager.verify_profile_permissions(&layout) else {
            panic!("expected PolicyDenied for symlink profile escape");
        };
        assert_eq!(symlink_err.code(), ErrorCode::PolicyDenied);

        let Err(ensure_err) = manager.ensure_enclave("sandbox") else {
            panic!("expected PolicyDenied on ensure_enclave symlink escape");
        };
        assert_eq!(ensure_err.code(), ErrorCode::PolicyDenied);

        // Also guard against symlink at the enclave root directory itself.
        let escaped_root = paths.enclave_dir("escaped-root");
        symlink(&outside, &escaped_root)?;
        let Err(root_err) = manager.ensure_enclave("escaped-root") else {
            panic!("expected PolicyDenied for symlink enclave root");
        };
        assert_eq!(root_err.code(), ErrorCode::PolicyDenied);
        Ok(())
    }

    #[test]
    fn clone_profile_cow_copies_bytes_and_preserves_copy_on_write_isolation() -> TestResult {
        let tmp = tempdir()?;
        let paths = SahasraPaths::from_home(tmp.path().join(".sahasra"));
        let manager = EnclaveManager::new(paths);

        let src = manager.ensure_enclave("src-cow")?;
        let nested_dir = src.profile_dir.join("Default").join("Local Storage");
        fs::create_dir_all(&nested_dir)?;
        let cookies_path = src.profile_dir.join("Default").join("Cookies");
        let prefs_path = nested_dir.join("prefs.json");
        let dot_path = src.profile_dir.join(".lockfile");

        let cookies_bytes = b"cookie-payload-v1-0123456789";
        let prefs_bytes = br#"{"theme":"dark","session":true}"#;
        let dot_bytes = b"lock-marker";
        fs::write(&cookies_path, cookies_bytes)?;
        fs::write(&prefs_path, prefs_bytes)?;
        fs::write(&dot_path, dot_bytes)?;

        let report = manager.clone_profile_cow("src-cow", "dst-cow")?;
        assert_eq!(report.source, "src-cow");
        assert_eq!(report.destination, "dst-cow");
        assert_eq!(report.files_copied, 3);
        #[cfg(target_os = "macos")]
        assert_eq!(report.strategy, "apfs_clonefile");
        #[cfg(target_os = "linux")]
        assert!(matches!(
            report.strategy.as_str(),
            "linux_reflink" | "recursive_copy"
        ));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        assert_eq!(report.strategy, "recursive_copy");

        let dst_layout = manager.load_enclave("dst-cow")?;
        assert_eq!(report.destination_dir, dst_layout.profile_dir);
        assert_eq!(
            dst_layout.config.enclave.cow_clone_from.as_deref(),
            Some("src-cow")
        );
        manager.verify_profile_permissions(&dst_layout)?;

        let dst_cookies = dst_layout.profile_dir.join("Default").join("Cookies");
        let dst_prefs = dst_layout
            .profile_dir
            .join("Default")
            .join("Local Storage")
            .join("prefs.json");
        let dst_dot = dst_layout.profile_dir.join(".lockfile");

        assert_eq!(fs::read(&dst_cookies)?, cookies_bytes);
        assert_eq!(fs::read(&dst_prefs)?, prefs_bytes);
        assert_eq!(fs::read(&dst_dot)?, dot_bytes);

        // Mutating the cloned file must never alter the source file.
        fs::write(&dst_cookies, b"mutated-destination-cookie")?;
        assert_eq!(fs::read(&cookies_path)?, cookies_bytes);
        Ok(())
    }

    #[test]
    fn clone_profile_cow_handles_empty_profile() -> TestResult {
        let tmp = tempdir()?;
        let manager = EnclaveManager::new(SahasraPaths::from_home(tmp.path().join(".sahasra")));
        manager.ensure_enclave("empty-src")?;

        let report = manager.clone_profile_cow("empty-src", "empty-dst")?;
        assert_eq!(report.files_copied, 0);
        assert_eq!(report.strategy, "empty_profile");

        let dst_layout = manager.load_enclave("empty-dst")?;
        assert_eq!(
            dst_layout.config.enclave.cow_clone_from.as_deref(),
            Some("empty-src")
        );
        Ok(())
    }

    #[test]
    fn clone_profile_cow_rejects_self_clone_missing_source_and_non_empty_destination() -> TestResult
    {
        let tmp = tempdir()?;
        let manager = EnclaveManager::new(SahasraPaths::from_home(tmp.path().join(".sahasra")));

        let Err(self_err) = manager.clone_profile_cow("same", "same") else {
            panic!("expected InvalidConfig for self clone");
        };
        assert_eq!(self_err.code(), ErrorCode::InvalidConfig);

        let Err(missing_err) = manager.clone_profile_cow("missing-src", "dst") else {
            panic!("expected EnclaveNotFound for missing source");
        };
        assert_eq!(missing_err.code(), ErrorCode::EnclaveNotFound);

        let src = manager.ensure_enclave("valid-src")?;
        fs::write(src.profile_dir.join("data.txt"), b"src")?;

        let dst = manager.ensure_enclave("non-empty-dst")?;
        let existing_file = dst.profile_dir.join("existing.txt");
        fs::write(&existing_file, b"keep-me")?;

        let Err(non_empty_err) = manager.clone_profile_cow("valid-src", "non-empty-dst") else {
            panic!("expected InvalidConfig for non-empty destination");
        };
        assert_eq!(non_empty_err.code(), ErrorCode::InvalidConfig);
        assert!(
            non_empty_err
                .to_string()
                .contains("destination enclave profile directory is not empty")
        );
        assert_eq!(fs::read(&existing_file)?, b"keep-me");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn clone_profile_cow_rejects_symlinks_inside_source_profile() -> TestResult {
        use std::os::unix::fs::symlink;

        let tmp = tempdir()?;
        let outside_secret = tmp.path().join("outside-secret.txt");
        fs::write(&outside_secret, b"top-secret")?;

        let manager = EnclaveManager::new(SahasraPaths::from_home(tmp.path().join(".sahasra")));
        let src = manager.ensure_enclave("symlink-src")?;
        symlink(&outside_secret, src.profile_dir.join("exfiltrate.txt"))?;

        let Err(err) = manager.clone_profile_cow("symlink-src", "symlink-dst") else {
            panic!("expected PolicyDenied for symlink inside source profile");
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
        assert!(!manager.paths().enclave_dir("symlink-dst").exists());
        Ok(())
    }
}
