//! Copy-on-Write (APFS `clonefile` / Linux `reflink`) Enclave profile cloning for `sahasra enclave clone`.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use sahasra_core::{EnclaveConfig, SahasraError, SahasraPaths, SahasraResult};
use serde::{Deserialize, Serialize};

use crate::error::CliError;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Result summary returned by `sahasra enclave clone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneProfileReport {
    pub source: String,
    pub destination: String,
    pub strategy: String,
    pub files_copied: usize,
    pub destination_dir: PathBuf,
}

/// Clones `source`'s Enclave profile directory into `destination` using the default or `--data-dir` Sahasra home.
pub fn clone_enclave_profile(
    source: &str,
    destination: &str,
    data_dir: Option<&Path>,
) -> Result<CloneProfileReport, CliError> {
    let paths = resolve_clone_paths(data_dir)?;
    clone_enclave_profile_with_paths(&paths, source, destination)
}

/// Clones `source`'s Enclave profile directory into `destination` under explicit [`SahasraPaths`].
pub fn clone_enclave_profile_with_paths(
    paths: &SahasraPaths,
    source: &str,
    destination: &str,
) -> Result<CloneProfileReport, CliError> {
    validate_enclave_name(source)?;
    validate_enclave_name(destination)?;
    if source == destination {
        return Err(CliError::Core(SahasraError::InvalidConfig(format!(
            "cannot clone enclave `{source}` onto itself"
        ))));
    }

    let (_, src_profile_dir) = load_source_enclave(paths, source)?;
    verify_existing_profile_dir(&paths.enclaves_dir, &src_profile_dir, source)?;
    let entry_count = scan_profile_reject_symlinks(&src_profile_dir, source)?;

    let (mut dst_config, dst_profile_dir, dst_config_path) =
        ensure_destination_enclave(paths, destination)?;
    ensure_dir_empty(&dst_profile_dir)?;

    let strategy = clone_profile_contents(&src_profile_dir, &dst_profile_dir, entry_count)?;

    set_dir_permissions_private(&dst_profile_dir).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to set private permissions on {}: {err}",
            dst_profile_dir.display()
        ))
    })?;
    verify_profile_permissions(&paths.enclaves_dir, &dst_profile_dir, destination)?;

    dst_config.enclave.cow_clone_from = Some(source.to_owned());
    dst_config.validate()?;
    let serialized = dst_config.to_toml_string()?;
    write_file_atomic(&dst_config_path, &serialized)?;

    let files_copied = count_regular_files_reject_symlinks(&dst_profile_dir, destination)?;

    Ok(CloneProfileReport {
        source: source.to_owned(),
        destination: destination.to_owned(),
        strategy,
        files_copied,
        destination_dir: dst_profile_dir,
    })
}

fn resolve_clone_paths(data_dir: Option<&Path>) -> Result<SahasraPaths, CliError> {
    if let Some(dir) = data_dir {
        if dir.as_os_str().is_empty() || dir.to_string_lossy().trim().is_empty() {
            return Err(CliError::usage(
                "INVALID_CONFIG",
                "`--data-dir` path must not be empty",
                None,
            ));
        }
        return Ok(SahasraPaths::from_home(dir.to_path_buf()));
    }
    Ok(SahasraPaths::resolve_default()?)
}

fn validate_enclave_name(name: &str) -> SahasraResult<()> {
    EnclaveConfig::default_for(name).validate()
}

fn load_source_enclave(
    paths: &SahasraPaths,
    name: &str,
) -> SahasraResult<(EnclaveConfig, PathBuf)> {
    let root_dir = paths.enclave_dir(name);
    let profile_dir = paths.enclave_profile_dir(name);
    let config_path = paths.enclave_config_path(name);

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

    Ok((config, profile_dir))
}

fn ensure_destination_enclave(
    paths: &SahasraPaths,
    name: &str,
) -> SahasraResult<(EnclaveConfig, PathBuf, PathBuf)> {
    ensure_dir_private(&paths.home_dir)?;
    ensure_dir_private(&paths.enclaves_dir)?;

    let root_dir = paths.enclave_dir(name);
    let profile_dir = paths.enclave_profile_dir(name);
    let config_path = paths.enclave_config_path(name);
    let checkpoints_dir = root_dir.join("checkpoints");

    reject_if_symlink(&root_dir, "enclave root directory")?;
    reject_if_symlink(&profile_dir, "enclave profile directory")?;
    reject_if_symlink(&checkpoints_dir, "enclave checkpoints directory")?;
    reject_if_symlink(&config_path, "enclave configuration file")?;

    ensure_dir_private(&root_dir)?;
    ensure_dir_private(&profile_dir)?;
    ensure_dir_private(&checkpoints_dir)?;
    verify_path_within_enclaves(&paths.enclaves_dir, &root_dir, name)?;
    verify_profile_permissions(&paths.enclaves_dir, &profile_dir, name)?;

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

    Ok((config, profile_dir, config_path))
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

fn verify_profile_permissions(
    enclaves_dir: &Path,
    profile_dir: &Path,
    name: &str,
) -> SahasraResult<()> {
    let symlink_meta = match fs::symlink_metadata(profile_dir) {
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

    if symlink_meta.file_type().is_symlink() {
        return Err(SahasraError::PolicyDenied(format!(
            "enclave `{name}` profile directory {} must not be a symlink",
            profile_dir.display()
        )));
    }
    if !symlink_meta.is_dir() {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave `{name}` profile path {} is not a directory",
            profile_dir.display()
        )));
    }

    verify_path_within_enclaves(enclaves_dir, profile_dir, name)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = symlink_meta.permissions().mode() & 0o777;
        if mode != 0o700 {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{name}` profile directory {} has permissions {mode:04o}; expected 0700",
                profile_dir.display()
            )));
        }
    }

    Ok(())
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
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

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
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use clap::Parser;
    use sahasra_core::{ApiEnvelope, EnclaveConfig, SahasraPaths};

    use super::{CloneProfileReport, clone_enclave_profile_with_paths, ensure_destination_enclave};
    use crate::cli::Cli;
    use crate::error::{EXIT_NOT_FOUND, EXIT_OK, EXIT_POLICY_OR_TAKEOVER, EXIT_USAGE_OR_CONFIG};
    use crate::output::OutputConfig;

    static TEST_HOME_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempHome {
        dir: PathBuf,
    }

    impl TempHome {
        fn new(tag: &str) -> Self {
            let seq = TEST_HOME_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "sahasra-enclave-clone-{}-{seq}-{tag}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn paths(&self) -> SahasraPaths {
            SahasraPaths::from_home(self.dir.clone())
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn clone_enclave_profile_copies_bytes_and_isolates_cow_writes() {
        let home = TempHome::new("cow");
        let paths = home.paths();

        let (_, src_profile, _) = ensure_destination_enclave(&paths, "alpha").unwrap();
        let nested = src_profile.join("Default").join("IndexedDB");
        fs::create_dir_all(&nested).unwrap();
        let file_a = src_profile.join("Default").join("Cookies");
        let file_b = nested.join("data.bin");
        fs::write(&file_a, b"session-cookie-alpha").unwrap();
        fs::write(&file_b, b"\x00\x01\x02\x03").unwrap();

        let report = clone_enclave_profile_with_paths(&paths, "alpha", "beta").unwrap();
        assert_eq!(report.source, "alpha");
        assert_eq!(report.destination, "beta");
        assert_eq!(report.files_copied, 2);
        #[cfg(target_os = "macos")]
        assert_eq!(report.strategy, "apfs_clonefile");
        #[cfg(target_os = "linux")]
        assert!(matches!(
            report.strategy.as_str(),
            "linux_reflink" | "recursive_copy"
        ));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        assert_eq!(report.strategy, "recursive_copy");

        let dst_a = report.destination_dir.join("Default").join("Cookies");
        let dst_b = report
            .destination_dir
            .join("Default")
            .join("IndexedDB")
            .join("data.bin");
        assert_eq!(fs::read(&dst_a).unwrap(), b"session-cookie-alpha");
        assert_eq!(fs::read(&dst_b).unwrap(), b"\x00\x01\x02\x03");

        fs::write(&dst_a, b"mutated-beta").unwrap();
        assert_eq!(fs::read(&file_a).unwrap(), b"session-cookie-alpha");

        let dst_cfg = EnclaveConfig::from_toml_str(
            &fs::read_to_string(paths.enclave_config_path("beta")).unwrap(),
        )
        .unwrap();
        assert_eq!(dst_cfg.enclave.cow_clone_from.as_deref(), Some("alpha"));
    }

    #[test]
    fn clone_enclave_profile_rejects_invalid_self_missing_and_non_empty_targets() {
        let home = TempHome::new("errors");
        let paths = home.paths();

        let self_err = clone_enclave_profile_with_paths(&paths, "same", "same").unwrap_err();
        assert_eq!(self_err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert_eq!(self_err.to_error_body().code, "INVALID_CONFIG");

        let missing_err = clone_enclave_profile_with_paths(&paths, "nope", "dst").unwrap_err();
        assert_eq!(missing_err.exit_code(), EXIT_NOT_FOUND);
        assert_eq!(missing_err.to_error_body().code, "ENCLAVE_NOT_FOUND");

        let (_, src_profile, _) = ensure_destination_enclave(&paths, "src").unwrap();
        fs::write(src_profile.join("seed.txt"), b"seed").unwrap();
        let (_, dst_profile, _) = ensure_destination_enclave(&paths, "dst").unwrap();
        fs::write(dst_profile.join("occupied.txt"), b"occupied").unwrap();

        let occupied_err = clone_enclave_profile_with_paths(&paths, "src", "dst").unwrap_err();
        assert_eq!(occupied_err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert!(
            occupied_err
                .to_error_body()
                .message
                .contains("destination enclave profile directory is not empty")
        );
    }

    #[cfg(unix)]
    #[test]
    fn clone_enclave_profile_rejects_symlink_inside_source_profile() {
        use std::os::unix::fs::symlink;

        let home = TempHome::new("symlink");
        let paths = home.paths();
        let secret = home.dir.join("outside-secret");
        fs::write(&secret, b"secret").unwrap();

        let (_, src_profile, _) = ensure_destination_enclave(&paths, "src").unwrap();
        symlink(&secret, src_profile.join("leak.txt")).unwrap();

        let err = clone_enclave_profile_with_paths(&paths, "src", "dst").unwrap_err();
        assert_eq!(err.exit_code(), EXIT_POLICY_OR_TAKEOVER);
        assert_eq!(err.to_error_body().code, "POLICY_DENIED");
    }

    #[tokio::test]
    async fn cli_execute_enclave_clone_runs_offline_and_renders_json_and_human() {
        let home = TempHome::new("cli-exec");
        let paths = home.paths();
        let (_, src_profile, _) = ensure_destination_enclave(&paths, "base").unwrap();
        fs::write(src_profile.join("Local State"), b"{\"profile\":true}").unwrap();

        let data_dir_str = home.dir.to_string_lossy().into_owned();
        let cli_json = Cli::try_parse_from([
            "sahasra",
            "--socket",
            "/tmp/sahasra-nonexistent-clone-test.sock",
            "--json",
            "enclave",
            "clone",
            "base",
            "worker-1",
            "--data-dir",
            &data_dir_str,
        ])
        .unwrap();

        let out_json = crate::execute(cli_json, OutputConfig::new(true, false, true))
            .await
            .unwrap();
        assert_eq!(out_json.exit_code, EXIT_OK);
        let env: ApiEnvelope<CloneProfileReport> = serde_json::from_str(&out_json.stdout).unwrap();
        let report = env.data.unwrap();
        assert_eq!(report.source, "base");
        assert_eq!(report.destination, "worker-1");
        assert_eq!(report.files_copied, 1);

        let cli_human = Cli::try_parse_from([
            "sahasra",
            "--socket",
            "/tmp/sahasra-nonexistent-clone-test.sock",
            "enclave",
            "clone",
            "base",
            "worker-2",
            "--data-dir",
            &data_dir_str,
        ])
        .unwrap();
        let out_human = crate::execute(cli_human, OutputConfig::new(false, false, true))
            .await
            .unwrap();
        assert_eq!(out_human.exit_code, EXIT_OK);
        assert!(out_human.stdout.contains("base -> worker-2"));
        assert!(out_human.stdout.contains("files_copied : 1"));
    }
}
