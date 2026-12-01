//! Isolated Enclave filesystem layout, atomic `enclave.toml` persistence, and profile hardening.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use sahasra_core::{EnclaveConfig, SahasraError, SahasraPaths, SahasraResult};
use tracing::debug;
use uuid::Uuid;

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
}
