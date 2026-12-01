//! Enclave profile directory manager and zero-`unsafe` Copy-on-Write (CoW) profile cloning.

use std::path::{Path, PathBuf};

use sahasra_core::{SahasraError, SahasraPaths, SahasraResult};
use serde::{Deserialize, Serialize};
use tokio::fs;
use tracing::debug;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::process::Command;

const CHROMIUM_SINGLETON_ARTIFACTS: &[&str] =
    &["SingletonLock", "SingletonCookie", "SingletonSocket"];

/// Strategy used by [`ProfileManager::clone_profile_cow`] to clone an Enclave profile directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneStrategy {
    /// macOS APFS zero-copy clone via `cp -cR`.
    ApfsClone,
    /// Linux filesystem reflink copy via `cp --reflink=auto -R` (verified reflink).
    ReflinkClone,
    /// Portable recursive file copy fallback when filesystem CoW is unavailable.
    StandardCopy,
}

impl CloneStrategy {
    /// Returns the canonical `snake_case` name of this clone strategy.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApfsClone => "apfs_clone",
            Self::ReflinkClone => "reflink_clone",
            Self::StandardCopy => "standard_copy",
        }
    }
}

/// Manages per-Enclave isolated browser profile directories rooted at [`SahasraPaths`].
#[derive(Debug, Clone)]
pub struct ProfileManager {
    paths: SahasraPaths,
}

impl ProfileManager {
    /// Creates a new [`ProfileManager`] rooted at `paths`.
    pub const fn new(paths: SahasraPaths) -> Self {
        Self { paths }
    }

    /// Returns a reference to the underlying [`SahasraPaths`].
    pub const fn paths(&self) -> &SahasraPaths {
        &self.paths
    }

    /// Returns the isolated browser profile directory path for `enclave` without touching disk.
    pub fn profile_dir(&self, enclave: &str) -> PathBuf {
        self.paths.enclave_profile_dir(enclave)
    }

    /// Ensures `<home>/enclaves/<enclave>/profile` exists with `0700` permissions on Unix.
    pub async fn ensure_enclave_dirs(&self, enclave: &str) -> SahasraResult<PathBuf> {
        validate_enclave_name(enclave)?;

        let enclave_dir = self.paths.enclave_dir(enclave);
        let profile_dir = self.paths.enclave_profile_dir(enclave);

        for dir in [
            self.paths.home_dir.as_path(),
            self.paths.enclaves_dir.as_path(),
            enclave_dir.as_path(),
            profile_dir.as_path(),
        ] {
            fs::create_dir_all(dir).await.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to create enclave directory `{}`: {err}",
                    dir.display()
                ))
            })?;
            set_dir_owner_only(dir).await?;
        }

        Ok(profile_dir)
    }

    /// Clones an existing browser profile directory from `src` to `dst` using platform CoW
    /// semantics where available (`cp -cR` on macOS APFS, `cp --reflink=auto -R` / reflink on
    /// Linux), automatically falling back to a portable recursive copy when CoW is unsupported.
    pub async fn clone_profile_cow(&self, src: &Path, dst: &Path) -> SahasraResult<CloneStrategy> {
        clone_profile_cow(src, dst).await
    }

    /// Removes the isolated profile directory for `enclave` if it exists (idempotent).
    pub async fn remove_profile(&self, enclave: &str) -> SahasraResult<()> {
        validate_enclave_name(enclave)?;
        let profile_dir = self.paths.enclave_profile_dir(enclave);
        match fs::remove_dir_all(&profile_dir).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(SahasraError::Internal(format!(
                "failed to remove profile directory `{}`: {err}",
                profile_dir.display()
            ))),
        }
    }
}

/// Clones `src` to `dst`, preferring OS-level Copy-on-Write (`cp -cR` on macOS APFS,
/// Linux reflink `cp`) and falling back cleanly to a pure-Rust recursive copy.
pub async fn clone_profile_cow(src: &Path, dst: &Path) -> SahasraResult<CloneStrategy> {
    let src_meta = fs::metadata(src).await.map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "source profile directory `{}` is unreadable: {err}",
            src.display()
        ))
    })?;
    if !src_meta.is_dir() {
        return Err(SahasraError::InvalidConfig(format!(
            "source profile path `{}` is not a directory",
            src.display()
        )));
    }

    if src == dst {
        return Err(SahasraError::InvalidConfig(format!(
            "cannot clone profile `{}` onto itself",
            src.display()
        )));
    }

    if let Ok(canon_src) = fs::canonicalize(src).await
        && let Ok(canon_dst) = fs::canonicalize(dst).await
        && (canon_src == canon_dst
            || canon_dst.starts_with(&canon_src)
            || canon_src.starts_with(&canon_dst))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "cannot clone overlapping profile paths `{}` -> `{}`",
            src.display(),
            dst.display()
        )));
    }

    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create parent directory `{}` for profile clone: {err}",
                parent.display()
            ))
        })?;
        set_dir_owner_only(parent).await?;
    }

    // Ensure `dst` does not exist before invoking `cp -R` so `cp` never nests `src` inside `dst`.
    remove_if_exists(dst).await?;

    #[cfg(target_os = "macos")]
    {
        if try_macos_apfs_clone(src, dst).await {
            cleanup_chromium_singleton_locks(dst).await;
            set_dir_owner_only(dst).await?;
            return Ok(CloneStrategy::ApfsClone);
        }
        // Clean any partial state left by a failed `cp -cR` before falling back.
        let _ = remove_if_exists(dst).await;
    }

    #[cfg(target_os = "linux")]
    {
        if try_linux_reflink_clone(src, dst).await {
            cleanup_chromium_singleton_locks(dst).await;
            set_dir_owner_only(dst).await?;
            return Ok(CloneStrategy::ReflinkClone);
        }
        let _ = remove_if_exists(dst).await;
    }

    standard_copy_dir_recursive(src, dst).await?;
    cleanup_chromium_singleton_locks(dst).await;
    set_dir_owner_only(dst).await?;
    Ok(CloneStrategy::StandardCopy)
}

#[cfg(target_os = "macos")]
async fn try_macos_apfs_clone(src: &Path, dst: &Path) -> bool {
    match Command::new("cp")
        .arg("-cR")
        .arg(src)
        .arg(dst)
        .output()
        .await
    {
        Ok(output) if output.status.success() => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                "cloned enclave profile via macOS APFS cp -cR"
            );
            true
        }
        Ok(output) => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                status = ?output.status.code(),
                stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                "macOS APFS cp -cR unavailable; falling back to standard recursive copy"
            );
            false
        }
        Err(err) => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                error = %err,
                "failed executing cp -cR; falling back to standard recursive copy"
            );
            false
        }
    }
}

#[cfg(target_os = "linux")]
async fn try_linux_reflink_clone(src: &Path, dst: &Path) -> bool {
    // Use `--reflink=always` first to verify genuine CoW reflink support; if unsupported,
    // fall back honestly to `StandardCopy` instead of silently misreporting `ReflinkClone`.
    match Command::new("cp")
        .arg("--reflink=always")
        .arg("-R")
        .arg(src)
        .arg(dst)
        .output()
        .await
    {
        Ok(output) if output.status.success() => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                "cloned enclave profile via Linux reflink cp"
            );
            true
        }
        Ok(output) => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                status = ?output.status.code(),
                stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                "Linux reflink cp unsupported on filesystem; falling back to standard recursive copy"
            );
            false
        }
        Err(err) => {
            debug!(
                src = %src.display(),
                dst = %dst.display(),
                error = %err,
                "failed executing reflink cp; falling back to standard recursive copy"
            );
            false
        }
    }
}

/// Portable iterative recursive directory copy fallback (handles nested dirs and regular files,
/// skipping Chromium transient singleton lock entries).
pub(crate) async fn standard_copy_dir_recursive(src: &Path, dst: &Path) -> SahasraResult<()> {
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];

    while let Some((cur_src, cur_dst)) = stack.pop() {
        fs::create_dir_all(&cur_dst).await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to create destination directory `{}` during profile copy: {err}",
                cur_dst.display()
            ))
        })?;

        let mut entries = fs::read_dir(&cur_src).await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to read directory `{}` during profile copy: {err}",
                cur_src.display()
            ))
        })?;

        while let Some(entry) = entries.next_entry().await.map_err(|err| {
            SahasraError::Internal(format!(
                "failed to iterate directory `{}` during profile copy: {err}",
                cur_src.display()
            ))
        })? {
            let file_name = entry.file_name();
            if let Some(name_str) = file_name.to_str()
                && CHROMIUM_SINGLETON_ARTIFACTS.contains(&name_str)
            {
                continue;
            }

            let entry_src = entry.path();
            let entry_dst = cur_dst.join(&file_name);
            let file_type = entry.file_type().await.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect `{}` during profile copy: {err}",
                    entry_src.display()
                ))
            })?;

            if file_type.is_dir() {
                stack.push((entry_src, entry_dst));
            } else if file_type.is_file() {
                fs::copy(&entry_src, &entry_dst).await.map_err(|err| {
                    SahasraError::Internal(format!(
                        "failed to copy `{}` -> `{}`: {err}",
                        entry_src.display(),
                        entry_dst.display()
                    ))
                })?;
            } else if file_type.is_symlink() {
                // Copy symlink target only if it resolves to an existing regular file.
                if let Ok(target_meta) = fs::metadata(&entry_src).await
                    && target_meta.is_file()
                {
                    fs::copy(&entry_src, &entry_dst).await.map_err(|err| {
                        SahasraError::Internal(format!(
                            "failed to copy symlinked file `{}` -> `{}`: {err}",
                            entry_src.display(),
                            entry_dst.display()
                        ))
                    })?;
                }
            }
        }
    }

    Ok(())
}

async fn cleanup_chromium_singleton_locks(profile_dir: &Path) {
    for artifact in CHROMIUM_SINGLETON_ARTIFACTS {
        let lock_path = profile_dir.join(artifact);
        let _ = fs::remove_file(&lock_path).await;
    }
}

async fn remove_if_exists(path: &Path) -> SahasraResult<()> {
    match fs::symlink_metadata(path).await {
        Ok(meta) => if meta.is_dir() {
            fs::remove_dir_all(path).await
        } else {
            fs::remove_file(path).await
        }
        .map_err(|err| {
            SahasraError::Internal(format!(
                "failed to clear existing destination `{}` before profile clone: {err}",
                path.display()
            ))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SahasraError::Internal(format!(
            "failed to inspect destination `{}` before profile clone: {err}",
            path.display()
        ))),
    }
}

#[cfg(unix)]
async fn set_dir_owner_only(dir: &Path) -> SahasraResult<()> {
    use std::os::unix::fs::PermissionsExt;

    let perms = std::fs::Permissions::from_mode(0o700);
    fs::set_permissions(dir, perms).await.map_err(|err| {
        SahasraError::Internal(format!(
            "failed to set 0700 permissions on `{}`: {err}",
            dir.display()
        ))
    })
}

#[cfg(not(unix))]
async fn set_dir_owner_only(_dir: &Path) -> SahasraResult<()> {
    Ok(())
}

pub(crate) fn validate_enclave_name(name: &str) -> SahasraResult<()> {
    if name.is_empty() || name.len() > 63 {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave name `{name}` must be 1..=63 characters"
        )));
    }
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(SahasraError::InvalidConfig(
            "enclave name must not be empty".to_owned(),
        ));
    };
    if !first.is_ascii_alphanumeric()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SahasraError::InvalidConfig(format!(
            "enclave name `{name}` must start with an ASCII alphanumeric character and contain only ASCII alphanumeric, `-`, or `_`"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use sahasra_core::ErrorCode;
    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn profile_manager_creates_secure_dirs_and_removes_profiles() {
        let tmp = TempDir::new().unwrap();
        let paths = SahasraPaths::from_home(tmp.path().join("sahasra-home"));
        let mgr = ProfileManager::new(paths.clone());

        let profile_dir = mgr.ensure_enclave_dirs("qa-staging").await.unwrap();
        assert_eq!(profile_dir, paths.enclave_profile_dir("qa-staging"));
        assert!(profile_dir.is_dir());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&profile_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700);
        }

        // Rejects path traversal names
        let bad = mgr.ensure_enclave_dirs("../escape").await.unwrap_err();
        assert_eq!(bad.code(), ErrorCode::InvalidConfig);

        // Removes profile cleanly and is idempotent
        std::fs::write(profile_dir.join("Preferences"), b"{}").unwrap();
        mgr.remove_profile("qa-staging").await.unwrap();
        assert!(!profile_dir.exists());
        mgr.remove_profile("qa-staging").await.unwrap();
    }

    #[tokio::test]
    async fn clone_profile_cow_and_standard_fallback_preserve_nested_files() {
        let tmp = TempDir::new().unwrap();
        let paths = SahasraPaths::from_home(tmp.path().join("home"));
        let mgr = ProfileManager::new(paths);

        let src = mgr.ensure_enclave_dirs("base").await.unwrap();
        let nested_dir = src.join("Default").join("Local Storage");
        fs::create_dir_all(&nested_dir).await.unwrap();
        fs::write(src.join("Local State"), b"{\"profile\":true}")
            .await
            .unwrap();
        fs::write(nested_dir.join("leveldb.log"), b"cookie-session-data")
            .await
            .unwrap();
        // Transient lock file should not survive into the clone
        fs::write(src.join("SingletonLock"), b"stale-lock")
            .await
            .unwrap();

        let dst = mgr.profile_dir("worker-1");
        let strategy = mgr.clone_profile_cow(&src, &dst).await.unwrap();
        assert!(matches!(
            strategy,
            CloneStrategy::ApfsClone | CloneStrategy::ReflinkClone | CloneStrategy::StandardCopy
        ));

        assert_eq!(
            fs::read_to_string(dst.join("Local State")).await.unwrap(),
            "{\"profile\":true}"
        );
        assert_eq!(
            fs::read_to_string(
                dst.join("Default")
                    .join("Local Storage")
                    .join("leveldb.log")
            )
            .await
            .unwrap(),
            "cookie-session-data"
        );
        assert!(!dst.join("SingletonLock").exists());

        // Verify pure-Rust standard recursive fallback directly as well
        let fallback_dst = mgr.profile_dir("worker-fallback");
        standard_copy_dir_recursive(&src, &fallback_dst)
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(
                fallback_dst
                    .join("Default")
                    .join("Local Storage")
                    .join("leveldb.log")
            )
            .await
            .unwrap(),
            "cookie-session-data"
        );
        assert!(!fallback_dst.join("SingletonLock").exists());

        // Self-clone rejected cleanly
        let err = mgr.clone_profile_cow(&src, &src).await.unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
    }
}
