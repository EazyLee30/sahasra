//! Durable disk checkpoint serialization and atomic persistence for hibernated Hands.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sahasra_core::{BrowserEngine, EngineMode, HandId, SahasraError, SahasraPaths, SahasraResult};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Current supported JSON schema version for persisted [`HandCheckpoint`] files.
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

const CHECKPOINT_FILE_SUFFIX: &str = ".checkpoint.json";

/// Metadata summary of a cookie captured when hibernating a Hand (never stores raw secret values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieManifestEntry {
    /// Cookie domain attribute (e.g., `"app.example.com"`).
    pub domain: String,
    /// Cookie name.
    pub name: String,
    /// Cookie path attribute (e.g., `"/"`).
    pub path: String,
    /// Whether the `Secure` flag is set.
    pub secure: bool,
    /// Whether the `HttpOnly` flag is set.
    pub http_only: bool,
    /// Optional expiration timestamp (`None` for session cookies).
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// Metadata summary of web storage keys present for a single origin at hibernation time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageOriginManifest {
    /// Origin URL (e.g., `"https://app.example.com"`).
    pub origin: String,
    /// Key names present in `localStorage`.
    #[serde(default)]
    pub local_storage_keys: Vec<String>,
    /// Key names present in `sessionStorage`.
    #[serde(default)]
    pub session_storage_keys: Vec<String>,
}

/// Durable checkpoint describing a hibernated Hand so it can be restored via Session Resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandCheckpoint {
    /// Checkpoint format schema version (must equal [`CHECKPOINT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Identifier of the hibernated Hand.
    pub hand_id: HandId,
    /// Human-readable Hand name.
    pub name: String,
    /// Enclave owning this Hand.
    pub enclave: String,
    /// Orthogonal engine mode (`full` or `eco`).
    pub engine_mode: EngineMode,
    /// Backing browser engine driver.
    pub engine: BrowserEngine,
    /// Last known page URL before hibernation.
    #[serde(default)]
    pub url: Option<String>,
    /// Last known page title before hibernation.
    #[serde(default)]
    pub title: Option<String>,
    /// Last AXTree snapshot revision observed before hibernation.
    #[serde(default)]
    pub snapshot_rev: u64,
    /// Cookie metadata manifest captured before process teardown.
    #[serde(default)]
    pub cookies_manifest: Vec<CookieManifestEntry>,
    /// Web storage origin manifest captured before process teardown.
    #[serde(default)]
    pub storage_manifest: Vec<StorageOriginManifest>,
    /// Arbitrary string metadata carried across hibernation and resume.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    /// UTC timestamp when the checkpoint was recorded.
    pub hibernated_at: DateTime<Utc>,
}

impl HandCheckpoint {
    /// Creates a new [`HandCheckpoint`] initialized with [`CHECKPOINT_SCHEMA_VERSION`].
    pub fn new(
        hand_id: HandId,
        name: impl Into<String>,
        enclave: impl Into<String>,
        engine_mode: EngineMode,
        engine: BrowserEngine,
        hibernated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            hand_id,
            name: name.into(),
            enclave: enclave.into(),
            engine_mode,
            engine,
            url: None,
            title: None,
            snapshot_rev: 0,
            cookies_manifest: Vec::new(),
            storage_manifest: Vec::new(),
            metadata: BTreeMap::new(),
            hibernated_at,
        }
    }

    /// Sets the captured page URL.
    pub fn with_url(mut self, url: Option<String>) -> Self {
        self.url = url;
        self
    }

    /// Sets the captured page title.
    pub fn with_title(mut self, title: Option<String>) -> Self {
        self.title = title;
        self
    }

    /// Sets the captured snapshot revision number.
    pub const fn with_snapshot_rev(mut self, snapshot_rev: u64) -> Self {
        self.snapshot_rev = snapshot_rev;
        self
    }

    /// Sets the captured cookie manifest.
    pub fn with_cookies_manifest(mut self, cookies_manifest: Vec<CookieManifestEntry>) -> Self {
        self.cookies_manifest = cookies_manifest;
        self
    }

    /// Sets the captured storage origin manifest.
    pub fn with_storage_manifest(mut self, storage_manifest: Vec<StorageOriginManifest>) -> Self {
        self.storage_manifest = storage_manifest;
        self
    }

    /// Sets arbitrary key-value checkpoint metadata.
    pub fn with_metadata(mut self, metadata: BTreeMap<String, String>) -> Self {
        self.metadata = metadata;
        self
    }
}

/// Manages atomic disk storage of [`HandCheckpoint`] files under a checkpoints root directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HibernationManager {
    checkpoints_root: PathBuf,
}

impl HibernationManager {
    /// Creates a new [`HibernationManager`] rooted at `checkpoints_root`.
    pub const fn new(checkpoints_root: PathBuf) -> Self {
        Self { checkpoints_root }
    }

    /// Creates a [`HibernationManager`] rooted at `<home_dir>/checkpoints`.
    pub fn from_paths(paths: &SahasraPaths) -> Self {
        Self::new(paths.home_dir.join("checkpoints"))
    }

    /// Returns the directory containing persisted checkpoint files.
    pub fn checkpoints_root(&self) -> &Path {
        &self.checkpoints_root
    }

    /// Validates `hand_id` and returns `<checkpoints_root>/<hand_id>.checkpoint.json`.
    pub fn checkpoint_path(&self, hand_id: &HandId) -> SahasraResult<PathBuf> {
        validate_checkpoint_hand_id(hand_id)?;
        Ok(self
            .checkpoints_root
            .join(format!("{}{CHECKPOINT_FILE_SUFFIX}", hand_id.as_str())))
    }

    /// Validates and atomically persists `checkpoint` to disk with restrictive Unix permissions.
    ///
    /// On Unix systems, the checkpoints root directory is created/set to mode `0o700` and
    /// checkpoint files are created/set to mode `0o600` via a unique same-directory temporary
    /// file followed by atomic rename.
    pub fn save_checkpoint(&self, checkpoint: &HandCheckpoint) -> SahasraResult<PathBuf> {
        validate_schema_version(checkpoint.schema_version)?;
        let target_path = self.checkpoint_path(&checkpoint.hand_id)?;

        ensure_checkpoints_dir(&self.checkpoints_root)?;

        let payload = serde_json::to_vec_pretty(checkpoint).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to serialize checkpoint for hand `{}`: {err}",
                checkpoint.hand_id
            ))
        })?;

        let tmp_path = self.checkpoints_root.join(format!(
            ".{}.{}.checkpoint.tmp",
            checkpoint.hand_id.as_str(),
            Uuid::new_v4().simple()
        ));

        let write_result = write_temp_checkpoint(&tmp_path, &payload).and_then(|()| {
            fs::rename(&tmp_path, &target_path).map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to atomically rename checkpoint {} -> {}: {err}",
                    tmp_path.display(),
                    target_path.display()
                ))
            })
        });

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        tracing::debug!(
            hand_id = checkpoint.hand_id.as_str(),
            path = %target_path.display(),
            "persisted hand hibernation checkpoint"
        );

        Ok(target_path)
    }

    /// Loads and validates a persisted [`HandCheckpoint`] for `hand_id`.
    ///
    /// Returns [`SahasraError::HandNotFound`] if no checkpoint exists for `hand_id`.
    pub fn load_checkpoint(&self, hand_id: &HandId) -> SahasraResult<HandCheckpoint> {
        let path = self.checkpoint_path(hand_id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(SahasraError::HandNotFound(hand_id.as_str().to_owned()));
            }
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to read checkpoint {}: {err}",
                    path.display()
                )));
            }
        };

        let checkpoint: HandCheckpoint = serde_json::from_slice(&bytes).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to parse checkpoint {}: {err}",
                path.display()
            ))
        })?;

        validate_schema_version(checkpoint.schema_version)?;

        if checkpoint.hand_id != *hand_id {
            return Err(SahasraError::InvalidConfig(format!(
                "checkpoint {} hand_id mismatch: expected `{}`, found `{}`",
                path.display(),
                hand_id,
                checkpoint.hand_id
            )));
        }

        Ok(checkpoint)
    }

    /// Deletes the checkpoint file for `hand_id`, returning `Ok(true)` if a file was removed
    /// or `Ok(false)` if no checkpoint existed.
    pub fn delete_checkpoint(&self, hand_id: &HandId) -> SahasraResult<bool> {
        let path = self.checkpoint_path(hand_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(SahasraError::Internal(format!(
                "failed to delete checkpoint {}: {err}",
                path.display()
            ))),
        }
    }

    /// Returns `true` if a persisted checkpoint file currently exists for `hand_id`.
    pub fn has_checkpoint(&self, hand_id: &HandId) -> SahasraResult<bool> {
        let path = self.checkpoint_path(hand_id)?;
        match fs::metadata(&path) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(SahasraError::Internal(format!(
                "failed to stat checkpoint {}: {err}",
                path.display()
            ))),
        }
    }

    /// Loads all valid `.checkpoint.json` files in [`Self::checkpoints_root`], sorted by
    /// `hibernated_at` ascending and tie-broken by `hand_id` ascending.
    pub fn list_checkpoints(&self) -> SahasraResult<Vec<HandCheckpoint>> {
        let entries = match fs::read_dir(&self.checkpoints_root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(SahasraError::Internal(format!(
                    "failed to read checkpoints directory {}: {err}",
                    self.checkpoints_root.display()
                )));
            }
        };

        let mut checkpoints = Vec::new();
        for entry_result in entries {
            let entry = entry_result.map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to read entry in checkpoints directory {}: {err}",
                    self.checkpoints_root.display()
                ))
            })?;

            let file_type = entry.file_type().map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to inspect entry {} in checkpoints directory: {err}",
                    entry.path().display()
                ))
            })?;
            if !file_type.is_file() {
                continue;
            }

            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let Some(stem) = name_str.strip_suffix(CHECKPOINT_FILE_SUFFIX) else {
                continue;
            };

            let hand_id = HandId::new(stem);
            match self.load_checkpoint(&hand_id) {
                Ok(checkpoint) => checkpoints.push(checkpoint),
                Err(SahasraError::HandNotFound(_)) => {
                    // File was concurrently removed between directory enumeration and read.
                }
                Err(err) => return Err(err),
            }
        }

        checkpoints.sort_by(|left, right| {
            left.hibernated_at
                .cmp(&right.hibernated_at)
                .then_with(|| left.hand_id.cmp(&right.hand_id))
        });

        Ok(checkpoints)
    }
}

fn validate_checkpoint_hand_id(hand_id: &HandId) -> SahasraResult<()> {
    let raw = hand_id.as_str();
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(SahasraError::InvalidConfig(format!(
            "invalid hand_id `{raw}` for checkpoint: must be non-empty and contain only ASCII alphanumeric, `-`, or `_`"
        )));
    }
    Ok(())
}

fn validate_schema_version(schema_version: u32) -> SahasraResult<()> {
    if schema_version != CHECKPOINT_SCHEMA_VERSION {
        return Err(SahasraError::InvalidConfig(format!(
            "unsupported checkpoint schema_version {schema_version}; expected {CHECKPOINT_SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

fn ensure_checkpoints_dir(dir: &Path) -> SahasraResult<()> {
    fs::create_dir_all(dir).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create checkpoints directory {}: {err}",
            dir.display()
        ))
    })?;

    #[cfg(unix)]
    {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
            SahasraError::Internal(format!(
                "failed to set 0700 permissions on checkpoints directory {}: {err}",
                dir.display()
            ))
        })?;
    }

    Ok(())
}

fn write_temp_checkpoint(tmp_path: &Path, payload: &[u8]) -> SahasraResult<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }

    let mut file = options.open(tmp_path).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to create temporary checkpoint {}: {err}",
            tmp_path.display()
        ))
    })?;

    file.write_all(payload).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to write temporary checkpoint {}: {err}",
            tmp_path.display()
        ))
    })?;

    file.sync_all().map_err(|err| {
        SahasraError::Internal(format!(
            "failed to sync temporary checkpoint {}: {err}",
            tmp_path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| {
                SahasraError::Internal(format!(
                    "failed to set 0600 permissions on temporary checkpoint {}: {err}",
                    tmp_path.display()
                ))
            })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use sahasra_core::ErrorCode;

    fn sample_checkpoint(id: &str, hibernated_at: DateTime<Utc>) -> HandCheckpoint {
        let mut metadata = BTreeMap::new();
        metadata.insert("reason".to_owned(), "ram_pressure".to_owned());

        HandCheckpoint::new(
            HandId::new(id),
            format!("hand-{id}"),
            "default",
            EngineMode::Full,
            BrowserEngine::Chromium,
            hibernated_at,
        )
        .with_url(Some("https://app.example.com/dashboard".to_owned()))
        .with_title(Some("Dashboard".to_owned()))
        .with_snapshot_rev(7)
        .with_cookies_manifest(vec![CookieManifestEntry {
            domain: "app.example.com".to_owned(),
            name: "session_id".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: true,
            expires_at: Some(hibernated_at + Duration::hours(12)),
        }])
        .with_storage_manifest(vec![StorageOriginManifest {
            origin: "https://app.example.com".to_owned(),
            local_storage_keys: vec!["theme".to_owned(), "sidebar".to_owned()],
            session_storage_keys: vec!["draft".to_owned()],
        }])
        .with_metadata(metadata)
    }

    #[test]
    fn from_paths_uses_checkpoints_subdirectory() {
        let paths = SahasraPaths::from_home(PathBuf::from("/tmp/sahasra-test-home"));
        let manager = HibernationManager::from_paths(&paths);
        assert_eq!(
            manager.checkpoints_root(),
            Path::new("/tmp/sahasra-test-home/checkpoints")
        );
    }

    #[test]
    fn checkpoint_path_validates_hand_id() -> SahasraResult<()> {
        let manager = HibernationManager::new(PathBuf::from("/var/tmp/sahasra-checkpoints"));

        let valid = manager.checkpoint_path(&HandId::new("h_1-alpha09"))?;
        assert_eq!(
            valid,
            PathBuf::from("/var/tmp/sahasra-checkpoints/h_1-alpha09.checkpoint.json")
        );

        let invalid_ids = [
            "",
            ".",
            "..",
            "../escape",
            "a/b",
            r"a\b",
            "hand.one",
            "hand one",
            "hand\0id",
        ];
        for raw in invalid_ids {
            let Err(err) = manager.checkpoint_path(&HandId::new(raw)) else {
                panic!("expected InvalidConfig for invalid hand_id `{raw}`");
            };
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        Ok(())
    }

    #[test]
    fn save_load_overwrite_and_delete_roundtrip() -> SahasraResult<()> {
        let Ok(tmp) = tempfile::tempdir() else {
            panic!("failed to create tempdir");
        };
        let manager = HibernationManager::new(tmp.path().join("checkpoints"));
        let hand_id = HandId::new("h-101");
        let now = Utc::now();

        assert!(!manager.has_checkpoint(&hand_id)?);

        let initial = sample_checkpoint("h-101", now);
        let saved_path = manager.save_checkpoint(&initial)?;
        assert_eq!(saved_path, manager.checkpoint_path(&hand_id)?);
        assert!(manager.has_checkpoint(&hand_id)?);

        let loaded = manager.load_checkpoint(&hand_id)?;
        assert_eq!(loaded, initial);

        #[cfg(unix)]
        {
            let Ok(dir_meta) = fs::metadata(manager.checkpoints_root()) else {
                panic!("failed to stat checkpoints root");
            };
            assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);

            let Ok(file_meta) = fs::metadata(&saved_path) else {
                panic!("failed to stat checkpoint file");
            };
            assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
        }

        // Atomic overwrite updates checkpoint and leaves no temp files behind
        let updated = sample_checkpoint("h-101", now + Duration::seconds(30))
            .with_snapshot_rev(12)
            .with_url(Some("https://app.example.com/settings".to_owned()));
        manager.save_checkpoint(&updated)?;
        assert_eq!(manager.load_checkpoint(&hand_id)?, updated);

        let Ok(dir_entries) = fs::read_dir(manager.checkpoints_root()) else {
            panic!("failed to read checkpoints root");
        };
        let file_count = dir_entries.count();
        assert_eq!(file_count, 1);

        assert!(manager.delete_checkpoint(&hand_id)?);
        assert!(!manager.delete_checkpoint(&hand_id)?);
        assert!(!manager.has_checkpoint(&hand_id)?);

        let Err(missing_err) = manager.load_checkpoint(&hand_id) else {
            panic!("expected HandNotFound after delete");
        };
        assert_eq!(missing_err.code(), ErrorCode::HandNotFound);

        Ok(())
    }

    #[test]
    fn rejects_bad_schema_version_and_mismatched_hand_id() -> SahasraResult<()> {
        let Ok(tmp) = tempfile::tempdir() else {
            panic!("failed to create tempdir");
        };
        let manager = HibernationManager::new(tmp.path().join("checkpoints"));
        let now = Utc::now();

        let mut bad_version = sample_checkpoint("h-bad-ver", now);
        bad_version.schema_version = CHECKPOINT_SCHEMA_VERSION + 1;
        let Err(save_err) = manager.save_checkpoint(&bad_version) else {
            panic!("expected InvalidConfig on save with unsupported schema_version");
        };
        assert_eq!(save_err.code(), ErrorCode::InvalidConfig);

        // Persist a valid checkpoint, then corrupt its schema_version on disk
        let valid = sample_checkpoint("h-disk-ver", now);
        let path = manager.save_checkpoint(&valid)?;
        let mut wrong_ver = valid;
        wrong_ver.schema_version = 99;
        let Ok(raw_wrong_ver) = serde_json::to_vec(&wrong_ver) else {
            panic!("failed to serialize modified checkpoint");
        };
        if let Err(err) = fs::write(&path, raw_wrong_ver) {
            panic!("failed to overwrite checkpoint file: {err}");
        }
        let Err(load_ver_err) = manager.load_checkpoint(&HandId::new("h-disk-ver")) else {
            panic!("expected InvalidConfig on load with unsupported schema_version");
        };
        assert_eq!(load_ver_err.code(), ErrorCode::InvalidConfig);

        // Write a checkpoint whose internal hand_id differs from the filename
        let mismatched = sample_checkpoint("h-other", now);
        let mismatch_path = manager.checkpoint_path(&HandId::new("h-expected"))?;
        let Ok(raw_mismatch) = serde_json::to_vec(&mismatched) else {
            panic!("failed to serialize mismatched checkpoint");
        };
        if let Err(err) = fs::write(&mismatch_path, raw_mismatch) {
            panic!("failed to write mismatched checkpoint: {err}");
        }
        let Err(mismatch_err) = manager.load_checkpoint(&HandId::new("h-expected")) else {
            panic!("expected InvalidConfig on hand_id mismatch");
        };
        assert_eq!(mismatch_err.code(), ErrorCode::InvalidConfig);

        Ok(())
    }

    #[test]
    fn list_checkpoints_sorts_by_hibernated_at_then_hand_id() -> SahasraResult<()> {
        let Ok(tmp) = tempfile::tempdir() else {
            panic!("failed to create tempdir");
        };
        let manager = HibernationManager::new(tmp.path().join("checkpoints"));

        // Non-existent checkpoints directory yields an empty list
        assert!(manager.list_checkpoints()?.is_empty());

        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(10);
        let t2 = t0 + Duration::seconds(20);

        manager.save_checkpoint(&sample_checkpoint("h-late", t2))?;
        manager.save_checkpoint(&sample_checkpoint("h-tie-b", t1))?;
        manager.save_checkpoint(&sample_checkpoint("h-tie-a", t1))?;
        manager.save_checkpoint(&sample_checkpoint("h-early", t0))?;

        // Drop an unrelated temp file and subdirectory to verify they are ignored
        let noise_file = manager.checkpoints_root().join(".h-late.tmp");
        if let Err(err) = fs::write(&noise_file, b"ignored") {
            panic!("failed to write noise file: {err}");
        }
        let noise_dir = manager.checkpoints_root().join("nested.checkpoint.json");
        if let Err(err) = fs::create_dir(&noise_dir) {
            panic!("failed to create noise dir: {err}");
        }

        let listed = manager.list_checkpoints()?;
        let ids: Vec<&str> = listed.iter().map(|cp| cp.hand_id.as_str()).collect();
        assert_eq!(ids, vec!["h-early", "h-tie-a", "h-tie-b", "h-late"]);

        Ok(())
    }
}
