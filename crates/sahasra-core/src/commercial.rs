//! 4-tier Open-Core commercialization model and offline Ed25519 entitlement engine.
//!
//! Community features are always granted (zero-crippled Community Edition).
//! Higher tiers (`Pro`, `Team`, `CloudHybrid`) are unlocked offline via Ed25519-signed
//! `SAHASRA-LIC-V1` license keys with zero network phone-home requirement.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::error::SahasraError;

/// Prefix for Sahasra's compact single-line portable license key format.
pub const LICENSE_TEXT_PREFIX: &str = "SAHASRA-LIC-V1";

/// Maximum permitted encoded payload length (24 KiB) to guard against oversized license DoS.
pub const MAX_LICENSE_PAYLOAD_B64_LEN: usize = 24_576;

/// Default built-in key identifier for official Sahasra offline license verification.
pub const DEFAULT_LICENSE_KEY_ID: &str = "sahasra-prod-2026-v1";

/// Built-in default Ed25519 verifying key (32-byte compressed Edwards25519 public point).
///
/// Only the public verifying key is embedded in production builds; the corresponding
/// signing key is never stored in the repository or distributed with binaries.
pub const DEFAULT_LICENSE_VERIFYING_KEY_BYTES: [u8; 32] = [
    0x2e, 0x02, 0x43, 0x74, 0xa4, 0x35, 0xe7, 0x17, 0x98, 0x1c, 0x73, 0xfc, 0x10, 0xe3, 0xca, 0x6e,
    0xfe, 0x4a, 0xf6, 0xf9, 0xe9, 0x15, 0x4b, 0x09, 0xd5, 0xdc, 0xd7, 0x91, 0x42, 0xc3, 0x97, 0x05,
];

/// Maximum permitted license file size (64 KiB) to guard against oversized file DoS in [`load_license_file`].
pub const MAX_LICENSE_FILE_BYTES: u64 = 65_536;

/// 4-tier Open-Core edition ladder (`Community < Pro < Team < CloudHybrid`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    /// Free, Apache-2.0 open-source local runtime, CLI, TUI, MCP, and local Swarm.
    #[default]
    Community,
    /// Personal buy-once tier ($49-$99): advanced Control Deck, multi-window sync, replay, vault backup.
    Pro,
    /// Team subscription tier ($19-$39/seat/mo): policy governance, compliance sinks, RBAC.
    Team,
    /// Usage-based hybrid tier: cloud hand pool overflow and remote live takeover.
    CloudHybrid,
}

impl Edition {
    /// Returns the canonical `snake_case` identifier of this edition.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Pro => "pro",
            Self::Team => "team",
            Self::CloudHybrid => "cloud_hybrid",
        }
    }

    /// Returns a human-friendly label for UI and CLI output.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Community => "Community",
            Self::Pro => "Pro",
            Self::Team => "Team",
            Self::CloudHybrid => "Cloud Hybrid",
        }
    }
}

impl fmt::Display for Edition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

impl FromStr for Edition {
    type Err = SahasraError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "community" => Ok(Self::Community),
            "pro" => Ok(Self::Pro),
            "team" => Ok(Self::Team),
            "cloud_hybrid" | "cloud-hybrid" | "cloud hybrid" => Ok(Self::CloudHybrid),
            other => Err(SahasraError::InvalidConfig(format!(
                "unknown edition `{other}`; expected one of community, pro, team, cloud_hybrid"
            ))),
        }
    }
}

/// Complete catalog of Open-Core capabilities across all four Sahasra editions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommercialFeature {
    // Community (always granted)
    CoreRuntime,
    CliAndTui,
    LocalEnclaveAndSwarm,
    StandardMcp,
    OpenSourceDrivers,

    // Pro ($49-$99 buy-once)
    DeskAdvancedSwarmGrid,
    SemanticMultiWindowSyncPro,
    NetworkAuditReplay,
    VaultEncryptedBackupAndTemplates,

    // Team ($19-$39/seat/mo)
    TeamPolicyTemplatesAndApprovals,
    CentralComplianceAuditSink,
    RbacIsolation,
    StrictPolicyEnforcement,

    // CloudHybrid (usage-based)
    CloudHandPoolOverflow,
    RemoteLiveTakeover,
}

impl CommercialFeature {
    /// Complete static list of all defined [`CommercialFeature`] variants.
    pub const ALL: [Self; 15] = [
        Self::CoreRuntime,
        Self::CliAndTui,
        Self::LocalEnclaveAndSwarm,
        Self::StandardMcp,
        Self::OpenSourceDrivers,
        Self::DeskAdvancedSwarmGrid,
        Self::SemanticMultiWindowSyncPro,
        Self::NetworkAuditReplay,
        Self::VaultEncryptedBackupAndTemplates,
        Self::TeamPolicyTemplatesAndApprovals,
        Self::CentralComplianceAuditSink,
        Self::RbacIsolation,
        Self::StrictPolicyEnforcement,
        Self::CloudHandPoolOverflow,
        Self::RemoteLiveTakeover,
    ];

    /// Returns the canonical `snake_case` identifier of this feature.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::CoreRuntime => "core_runtime",
            Self::CliAndTui => "cli_and_tui",
            Self::LocalEnclaveAndSwarm => "local_enclave_and_swarm",
            Self::StandardMcp => "standard_mcp",
            Self::OpenSourceDrivers => "open_source_drivers",
            Self::DeskAdvancedSwarmGrid => "desk_advanced_swarm_grid",
            Self::SemanticMultiWindowSyncPro => "semantic_multi_window_sync_pro",
            Self::NetworkAuditReplay => "network_audit_replay",
            Self::VaultEncryptedBackupAndTemplates => "vault_encrypted_backup_and_templates",
            Self::TeamPolicyTemplatesAndApprovals => "team_policy_templates_and_approvals",
            Self::CentralComplianceAuditSink => "central_compliance_audit_sink",
            Self::RbacIsolation => "rbac_isolation",
            Self::StrictPolicyEnforcement => "strict_policy_enforcement",
            Self::CloudHandPoolOverflow => "cloud_hand_pool_overflow",
            Self::RemoteLiveTakeover => "remote_live_takeover",
        }
    }

    /// Returns the minimum [`Edition`] required to use this feature.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn minimum_edition(&self) -> Edition {
        match self {
            Self::CoreRuntime
            | Self::CliAndTui
            | Self::LocalEnclaveAndSwarm
            | Self::StandardMcp
            | Self::OpenSourceDrivers => Edition::Community,
            Self::DeskAdvancedSwarmGrid
            | Self::SemanticMultiWindowSyncPro
            | Self::NetworkAuditReplay
            | Self::VaultEncryptedBackupAndTemplates => Edition::Pro,
            Self::TeamPolicyTemplatesAndApprovals
            | Self::CentralComplianceAuditSink
            | Self::RbacIsolation
            | Self::StrictPolicyEnforcement => Edition::Team,
            Self::CloudHandPoolOverflow | Self::RemoteLiveTakeover => Edition::CloudHybrid,
        }
    }

    /// Returns a concise human-readable description of this feature.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn description(&self) -> &'static str {
        match self {
            Self::CoreRuntime => {
                "Local sahasrad Runtime Supervisor, RAM Governor, and Hand lifecycle engine"
            }
            Self::CliAndTui => {
                "Single-binary sahasra CLI and Ratatui terminal dashboard (sahasra top)"
            }
            Self::LocalEnclaveAndSwarm => {
                "Local isolated Enclaves, CoW profile cloning, and local Swarm concurrency"
            }
            Self::StandardMcp => {
                "Agent-agnostic MCP server (stdio & local HTTP) with Enclave safety boundaries"
            }
            Self::OpenSourceDrivers => {
                "Pluggable BrowserDriver support for Chromium and BYOB open-source engines"
            }
            Self::DeskAdvancedSwarmGrid => {
                "Advanced Control Deck multi-pane Swarm Grid layouts, filters, and presets"
            }
            Self::SemanticMultiWindowSyncPro => {
                "Pro semantic Human Multi-Cursor broadcast workflows with vault templates and jitter"
            }
            Self::NetworkAuditReplay => {
                "Offline network metadata audit timeline inspection and session replay"
            }
            Self::VaultEncryptedBackupAndTemplates => {
                "AEAD-encrypted Enclave backup bundles and reusable workspace templates"
            }
            Self::TeamPolicyTemplatesAndApprovals => {
                "Organization-wide Enclave policy templates and multi-reviewer approval workflows"
            }
            Self::CentralComplianceAuditSink => {
                "Centralized compliance audit log export (SIEM / OTLP / immutable archive)"
            }
            Self::RbacIsolation => {
                "Role-based access control across shared team Enclaves and agent principals"
            }
            Self::StrictPolicyEnforcement => {
                "Mandatory non-overridable enterprise policy enforcement across managed nodes"
            }
            Self::CloudHandPoolOverflow => {
                "Elastic overflow of burst Swarm Hands onto usage-billed cloud worker pools"
            }
            Self::RemoteLiveTakeover => {
                "Low-latency authenticated remote Zero-restart Takeover for cloud-hosted Hands"
            }
        }
    }
}

impl fmt::Display for CommercialFeature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Verified payload embedded inside an offline Ed25519-signed Sahasra license.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseClaims {
    pub license_id: String,
    pub edition: Edition,
    pub holder: String,
    pub seats: u32,
    pub issued_at: DateTime<Utc>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    /// Optional explicit allowlist of non-Community features granted by this license.
    /// When empty, all features up to `edition` are granted.
    #[serde(default)]
    pub allowed_features: Vec<CommercialFeature>,
    /// Optional perpetual major-version entitlement cap (used for buy-once Pro licenses).
    #[serde(default)]
    pub major_version_cap: Option<u32>,
}

/// Offline Ed25519-signed license envelope serializable as JSON or compact `SAHASRA-LIC-V1` text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedLicense {
    pub payload_b64: String,
    pub signature_b64: String,
    pub key_id: String,
}

impl SignedLicense {
    /// Signs [`LicenseClaims`] offline using an Ed25519 [`SigningKey`].
    pub fn sign_with_key(
        claims: &LicenseClaims,
        signing_key: &SigningKey,
        key_id: &str,
    ) -> Result<Self, SahasraError> {
        validate_key_id(key_id)?;
        validate_claims_structure(claims)?;

        let payload_bytes = serde_json::to_vec(claims).map_err(|err| {
            SahasraError::InvalidLicense(format!("failed to serialize license claims: {err}"))
        })?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
        let signing_input = canonical_signing_input(key_id, &payload_b64);
        let signature = signing_key.sign(signing_input.as_bytes());
        let signature_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());

        Ok(Self {
            payload_b64,
            signature_b64,
            key_id: key_id.to_owned(),
        })
    }

    /// Verifies the Ed25519 signature offline, decodes [`LicenseClaims`], and validates expiry against `now`.
    pub fn verify_with_key(
        &self,
        verifying_key: &VerifyingKey,
        now: DateTime<Utc>,
    ) -> Result<LicenseClaims, SahasraError> {
        validate_key_id(&self.key_id)?;

        if self.payload_b64.len() > MAX_LICENSE_PAYLOAD_B64_LEN {
            return Err(SahasraError::InvalidLicense(format!(
                "license payload exceeds maximum allowed size of {MAX_LICENSE_PAYLOAD_B64_LEN} bytes"
            )));
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(self.signature_b64.as_bytes())
            .map_err(|err| {
                SahasraError::InvalidLicense(format!("invalid base64 signature encoding: {err}"))
            })?;
        let sig_array: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            SahasraError::InvalidLicense("Ed25519 signature must be exactly 64 bytes".to_owned())
        })?;
        let signature = Signature::from_bytes(&sig_array);

        let signing_input = canonical_signing_input(&self.key_id, &self.payload_b64);
        verifying_key
            .verify_strict(signing_input.as_bytes(), &signature)
            .map_err(|_| {
                SahasraError::InvalidLicense(
                    "Ed25519 signature verification failed (payload, key_id, or signature tampered)"
                        .to_owned(),
                )
            })?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(self.payload_b64.as_bytes())
            .map_err(|err| {
                SahasraError::InvalidLicense(format!("invalid base64 payload encoding: {err}"))
            })?;
        let claims: LicenseClaims = serde_json::from_slice(&payload_bytes).map_err(|err| {
            SahasraError::InvalidLicense(format!("malformed license claims JSON: {err}"))
        })?;

        validate_claims_structure(&claims)?;

        if let Some(expires_at) = claims.expires_at
            && now >= expires_at
        {
            return Err(SahasraError::InvalidLicense(format!(
                "license `{}` expired at {expires_at}",
                claims.license_id
            )));
        }

        Ok(claims)
    }

    /// Formats this signed license as a compact single-line `SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>` token.
    pub fn to_license_text(&self) -> String {
        format!(
            "{LICENSE_TEXT_PREFIX}.{}.{}.{}",
            self.key_id, self.payload_b64, self.signature_b64
        )
    }

    /// Parses a compact `SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>` portable license string.
    /// Blank lines and `#`-prefixed comment lines (as in `.lic` files) are skipped automatically.
    pub fn parse_license_text(raw: &str) -> Result<Self, SahasraError> {
        let Some(line) = raw
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
        else {
            return Err(SahasraError::InvalidLicense(
                "empty license text".to_owned(),
            ));
        };

        let mut parts = line.split('.');
        let Some(prefix) = parts.next() else {
            return Err(SahasraError::InvalidLicense(
                "empty license text".to_owned(),
            ));
        };
        let Some(key_id) = parts.next() else {
            return Err(SahasraError::InvalidLicense(
                "license text missing key_id segment".to_owned(),
            ));
        };
        let Some(payload_b64) = parts.next() else {
            return Err(SahasraError::InvalidLicense(
                "license text missing payload segment".to_owned(),
            ));
        };
        let Some(signature_b64) = parts.next() else {
            return Err(SahasraError::InvalidLicense(
                "license text missing signature segment".to_owned(),
            ));
        };
        if parts.next().is_some() {
            return Err(SahasraError::InvalidLicense(
                "license text contains unexpected extra segments".to_owned(),
            ));
        }

        if prefix != LICENSE_TEXT_PREFIX {
            return Err(SahasraError::InvalidLicense(format!(
                "unsupported license prefix `{prefix}`; expected `{LICENSE_TEXT_PREFIX}`"
            )));
        }

        validate_key_id(key_id)?;

        if payload_b64.is_empty() || payload_b64.chars().any(char::is_whitespace) {
            return Err(SahasraError::InvalidLicense(
                "license payload segment is empty or contains whitespace".to_owned(),
            ));
        }
        if payload_b64.len() > MAX_LICENSE_PAYLOAD_B64_LEN {
            return Err(SahasraError::InvalidLicense(format!(
                "license payload exceeds maximum allowed size of {MAX_LICENSE_PAYLOAD_B64_LEN} bytes"
            )));
        }
        if signature_b64.is_empty() || signature_b64.chars().any(char::is_whitespace) {
            return Err(SahasraError::InvalidLicense(
                "license signature segment is empty or contains whitespace".to_owned(),
            ));
        }

        Ok(Self {
            payload_b64: payload_b64.to_owned(),
            signature_b64: signature_b64.to_owned(),
            key_id: key_id.to_owned(),
        })
    }
}

/// Offline Ed25519 verifying key ring supporting key rotation and multi-key verification.
///
/// Maps validated `key_id` strings to trusted [`VerifyingKey`] entries in deterministic order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LicenseKeyRing {
    keys: BTreeMap<String, VerifyingKey>,
}

impl LicenseKeyRing {
    /// Creates an empty [`LicenseKeyRing`] with no registered verifying keys.
    pub const fn new() -> Self {
        Self {
            keys: BTreeMap::new(),
        }
    }

    /// Creates a [`LicenseKeyRing`] preloaded with [`DEFAULT_LICENSE_KEY_ID`] mapped to
    /// [`DEFAULT_LICENSE_VERIFYING_KEY_BYTES`].
    pub fn with_default_key() -> Self {
        let mut ring = Self::new();
        if let Ok(vk) = VerifyingKey::from_bytes(&DEFAULT_LICENSE_VERIFYING_KEY_BYTES) {
            ring.keys.insert(DEFAULT_LICENSE_KEY_ID.to_owned(), vk);
        }
        ring
    }

    /// Validates `key_id` and inserts or replaces its trusted Ed25519 [`VerifyingKey`].
    pub fn register_key(
        &mut self,
        key_id: impl Into<String>,
        verifying_key: VerifyingKey,
    ) -> Result<(), SahasraError> {
        let key_id = key_id.into();
        validate_key_id(&key_id)?;
        self.keys.insert(key_id, verifying_key);
        Ok(())
    }

    /// Decodes a `URL_SAFE_NO_PAD` base64-encoded 32-byte Ed25519 public key and registers it under `key_id`.
    pub fn register_key_b64(
        &mut self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> Result<(), SahasraError> {
        let raw_bytes = URL_SAFE_NO_PAD
            .decode(verifying_key_b64.trim().as_bytes())
            .map_err(|err| {
                SahasraError::InvalidLicense(format!(
                    "invalid base64 verifying key encoding: {err}"
                ))
            })?;
        let key_bytes: [u8; 32] = raw_bytes.try_into().map_err(|_| {
            SahasraError::InvalidLicense(
                "Ed25519 verifying key must be exactly 32 bytes".to_owned(),
            )
        })?;
        let verifying_key = VerifyingKey::from_bytes(&key_bytes).map_err(|err| {
            SahasraError::InvalidLicense(format!("invalid Ed25519 verifying key point: {err}"))
        })?;
        self.register_key(key_id, verifying_key)
    }

    /// Looks up the registered [`VerifyingKey`] for `key_id`, if present.
    pub fn get_key(&self, key_id: &str) -> Option<&VerifyingKey> {
        self.keys.get(key_id)
    }

    /// Removes and returns the [`VerifyingKey`] associated with `key_id`, if present.
    pub fn remove_key(&mut self, key_id: &str) -> Option<VerifyingKey> {
        self.keys.remove(key_id)
    }

    /// Returns all registered key identifiers in deterministic sorted order.
    pub fn key_ids(&self) -> Vec<&str> {
        self.keys.keys().map(String::as_str).collect()
    }

    /// Returns the number of registered verifying keys.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Returns `true` if no verifying keys are registered.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Verifies a [`SignedLicense`] against the trusted key identified by `signed.key_id`
    /// and validates expiry against `now`.
    pub fn verify_signed(
        &self,
        signed: &SignedLicense,
        now: DateTime<Utc>,
    ) -> Result<LicenseClaims, SahasraError> {
        validate_key_id(&signed.key_id)?;
        let Some(verifying_key) = self.keys.get(&signed.key_id) else {
            return Err(SahasraError::InvalidLicense(format!(
                "untrusted or unknown license key_id `{}`",
                signed.key_id
            )));
        };
        signed.verify_with_key(verifying_key, now)
    }

    /// Parses a portable `SAHASRA-LIC-V1` text license and verifies it with [`Self::verify_signed`].
    pub fn verify_text(
        &self,
        raw: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseClaims, SahasraError> {
        let signed = SignedLicense::parse_license_text(raw)?;
        self.verify_signed(&signed, now)
    }
}

/// Persists a [`SignedLicense`] as a portable single-line `SAHASRA-LIC-V1` file at `path`.
///
/// Validates the formatted envelope with [`SignedLicense::parse_license_text`] before touching
/// the filesystem, creates missing parent directories automatically, and enforces `0600` file
/// permissions on Unix platforms both at creation time and when overwriting existing files.
pub fn save_license_file(path: &Path, signed: &SignedLicense) -> Result<(), SahasraError> {
    let text = signed.to_license_text();
    SignedLicense::parse_license_text(&text)?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            SahasraError::InvalidLicense(format!(
                "failed to create license directory `{}`: {err}",
                parent.display()
            ))
        })?;
    }

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }

    let mut file = options.open(path).map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "failed to open license file `{}` for writing: {err}",
            path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            SahasraError::InvalidLicense(format!(
                "failed to restrict license file `{}` permissions to 0600: {err}",
                path.display()
            ))
        })?;
    }

    let content = format!("{text}\n");
    file.write_all(content.as_bytes()).map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "failed to write license file `{}`: {err}",
            path.display()
        ))
    })?;
    file.flush().map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "failed to flush license file `{}`: {err}",
            path.display()
        ))
    })?;

    Ok(())
}

/// Loads and parses a [`SignedLicense`] from an offline license file at `path`.
///
/// Inspects file metadata first and rejects files exceeding [`MAX_LICENSE_FILE_BYTES`] with
/// [`SahasraError::InvalidLicense`] before reading UTF-8 contents and parsing with
/// [`SignedLicense::parse_license_text`].
pub fn load_license_file(path: &Path) -> Result<SignedLicense, SahasraError> {
    let metadata = fs::metadata(path).map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "failed to read metadata for license file `{}`: {err}",
            path.display()
        ))
    })?;
    if metadata.len() > MAX_LICENSE_FILE_BYTES {
        return Err(SahasraError::InvalidLicense(format!(
            "license file `{}` exceeds maximum allowed size of {MAX_LICENSE_FILE_BYTES} bytes ({} bytes)",
            path.display(),
            metadata.len()
        )));
    }

    let file = fs::File::open(path).map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "failed to open license file `{}`: {err}",
            path.display()
        ))
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_LICENSE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| {
            SahasraError::InvalidLicense(format!(
                "failed to read license file `{}`: {err}",
                path.display()
            ))
        })?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_LICENSE_FILE_BYTES {
        return Err(SahasraError::InvalidLicense(format!(
            "license file `{}` exceeds maximum allowed size of {MAX_LICENSE_FILE_BYTES} bytes",
            path.display()
        )));
    }

    let raw = String::from_utf8(bytes).map_err(|err| {
        SahasraError::InvalidLicense(format!(
            "license file `{}` does not contain valid UTF-8: {err}",
            path.display()
        ))
    })?;
    SignedLicense::parse_license_text(&raw)
}

/// Structured result of an entitlement evaluation for a single [`CommercialFeature`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntitlementDecision {
    pub allowed: bool,
    pub feature: CommercialFeature,
    pub current_edition: Edition,
    pub required_edition: Edition,
    pub upgrade_hint: String,
}

/// Runtime entitlement evaluator built either from Community defaults or verified [`LicenseClaims`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementGate {
    edition: Edition,
    claims: Option<LicenseClaims>,
}

impl Default for EntitlementGate {
    fn default() -> Self {
        Self::community()
    }
}

impl EntitlementGate {
    /// Constructs a Community Edition entitlement gate (all Community features enabled).
    pub const fn community() -> Self {
        Self {
            edition: Edition::Community,
            claims: None,
        }
    }

    /// Constructs an entitlement gate from offline-verified [`LicenseClaims`].
    pub const fn from_verified_claims(claims: LicenseClaims) -> Self {
        let edition = claims.edition;
        Self {
            edition,
            claims: Some(claims),
        }
    }

    /// Returns the active [`Edition`].
    pub const fn edition(&self) -> Edition {
        self.edition
    }

    /// Returns the underlying verified [`LicenseClaims`], if a paid license is active.
    pub const fn claims(&self) -> Option<&LicenseClaims> {
        self.claims.as_ref()
    }

    /// Evaluates whether `feature` is entitled under the current edition and license claims.
    pub fn check(&self, feature: CommercialFeature) -> EntitlementDecision {
        let required_edition = feature.minimum_edition();
        let allowed = if required_edition == Edition::Community {
            true
        } else if let Some(claims) = &self.claims {
            if claims.allowed_features.is_empty() {
                claims.edition >= required_edition
            } else {
                claims.allowed_features.contains(&feature)
            }
        } else {
            false
        };

        let upgrade_hint = if allowed {
            String::new()
        } else {
            upgrade_hint_for(required_edition, feature)
        };

        EntitlementDecision {
            allowed,
            feature,
            current_edition: self.edition,
            required_edition,
            upgrade_hint,
        }
    }

    /// Enforces entitlement for `feature`, returning [`SahasraError::LicenseRequired`] if denied.
    pub fn require(&self, feature: CommercialFeature) -> Result<(), SahasraError> {
        let decision = self.check(feature);
        if decision.allowed {
            Ok(())
        } else {
            Err(SahasraError::LicenseRequired {
                feature: decision.feature,
                required_edition: decision.required_edition,
                current_edition: decision.current_edition,
                hint: decision.upgrade_hint,
            })
        }
    }

    /// Returns all [`CommercialFeature`]s currently granted by this gate.
    pub fn enabled_features(&self) -> Vec<CommercialFeature> {
        CommercialFeature::ALL
            .into_iter()
            .filter(|feature| self.check(*feature).allowed)
            .collect()
    }

    /// Returns `true` if the active license covers `current_major` (always `true` when uncapped or Community).
    pub fn supports_major_version(&self, current_major: u32) -> bool {
        self.claims
            .as_ref()
            .and_then(|claims| claims.major_version_cap)
            .is_none_or(|cap| current_major <= cap)
    }

    /// Produces a [`LicenseStatusResponse`] DTO for `GET /v1/license` and `sahasra license status`.
    pub fn status(&self, license_path: Option<String>) -> LicenseStatusResponse {
        match &self.claims {
            Some(claims) => LicenseStatusResponse {
                edition: claims.edition,
                valid: true,
                license_id: Some(claims.license_id.clone()),
                holder: Some(claims.holder.clone()),
                seats: claims.seats,
                issued_at: Some(claims.issued_at),
                expires_at: claims.expires_at,
                major_version_cap: claims.major_version_cap,
                enabled_features: self.enabled_features(),
                license_path,
            },
            None => LicenseStatusResponse {
                edition: Edition::Community,
                valid: true,
                license_id: None,
                holder: None,
                seats: 1,
                issued_at: None,
                expires_at: None,
                major_version_cap: None,
                enabled_features: self.enabled_features(),
                license_path,
            },
        }
    }
}

/// DTO returned by `GET /v1/license` and `sahasra license status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseStatusResponse {
    pub edition: Edition,
    pub valid: bool,
    pub license_id: Option<String>,
    pub holder: Option<String>,
    pub seats: u32,
    pub issued_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub major_version_cap: Option<u32>,
    pub enabled_features: Vec<CommercialFeature>,
    pub license_path: Option<String>,
}

fn canonical_signing_input(key_id: &str, payload_b64: &str) -> String {
    format!("{LICENSE_TEXT_PREFIX}.{key_id}.{payload_b64}")
}

fn validate_key_id(key_id: &str) -> Result<(), SahasraError> {
    if key_id.is_empty()
        || key_id.len() > 64
        || !key_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SahasraError::InvalidLicense(format!(
            "invalid license key_id `{key_id}`; must be 1..=64 ASCII alphanumeric, `-`, or `_` characters"
        )));
    }
    Ok(())
}

fn validate_claims_structure(claims: &LicenseClaims) -> Result<(), SahasraError> {
    if claims.license_id.trim().is_empty() {
        return Err(SahasraError::InvalidLicense(
            "license_id must not be empty".to_owned(),
        ));
    }
    if claims.holder.trim().is_empty() {
        return Err(SahasraError::InvalidLicense(
            "license holder must not be empty".to_owned(),
        ));
    }
    if claims.seats == 0 {
        return Err(SahasraError::InvalidLicense(
            "license seats must be at least 1".to_owned(),
        ));
    }
    Ok(())
}

fn upgrade_hint_for(required_edition: Edition, feature: CommercialFeature) -> String {
    match required_edition {
        Edition::Community => String::new(),
        Edition::Pro => format!(
            "`{feature}` requires Sahasra Pro ($49-$99 buy-once). Activate a license key with `sahasra license activate <key>`."
        ),
        Edition::Team => format!(
            "`{feature}` requires Sahasra Team ($19-$39/seat/mo). Activate a team license with `sahasra license activate <key>`."
        ),
        Edition::CloudHybrid => format!(
            "`{feature}` requires Sahasra Cloud Hybrid (usage-based). Enable Cloud Hybrid with `sahasra license activate <key>`."
        ),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::error::ErrorCode;

    fn test_signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn sample_claims(edition: Edition, expires_at: Option<DateTime<Utc>>) -> LicenseClaims {
        LicenseClaims {
            license_id: "lic_01JEV8TEST".to_owned(),
            edition,
            holder: "dev@example.com".to_owned(),
            seats: 1,
            issued_at: Utc::now() - Duration::minutes(5),
            expires_at,
            allowed_features: Vec::new(),
            major_version_cap: Some(1),
        }
    }

    #[test]
    fn edition_ordering_and_parsing() {
        assert!(Edition::Community < Edition::Pro);
        assert!(Edition::Pro < Edition::Team);
        assert!(Edition::Team < Edition::CloudHybrid);

        assert_eq!(Edition::from_str("community").unwrap(), Edition::Community);
        assert_eq!(Edition::from_str("Pro").unwrap(), Edition::Pro);
        assert_eq!(Edition::from_str("TEAM").unwrap(), Edition::Team);
        assert_eq!(
            Edition::from_str("cloud_hybrid").unwrap(),
            Edition::CloudHybrid
        );
        assert_eq!(
            Edition::from_str("cloud-hybrid").unwrap(),
            Edition::CloudHybrid
        );
        assert!(Edition::from_str("enterprise").is_err());
    }

    #[test]
    fn ed25519_license_sign_verify_and_text_roundtrip() {
        let sk = test_signing_key(7);
        let vk = sk.verifying_key();
        let now = Utc::now();
        let claims = sample_claims(Edition::Pro, Some(now + Duration::days(365)));

        let signed = SignedLicense::sign_with_key(&claims, &sk, "prod-2026-v1").unwrap();
        let text = signed.to_license_text();
        assert!(text.starts_with("SAHASRA-LIC-V1.prod-2026-v1."));

        let parsed = SignedLicense::parse_license_text(&text).unwrap();
        assert_eq!(parsed, signed);

        let verified = parsed.verify_with_key(&vk, now).unwrap();
        assert_eq!(verified, claims);
    }

    #[test]
    fn ed25519_rejects_tampered_payload_signature_key_id_and_wrong_key() {
        let sk = test_signing_key(11);
        let vk = sk.verifying_key();
        let wrong_vk = test_signing_key(99).verifying_key();
        let now = Utc::now();
        let claims = sample_claims(Edition::Team, None);
        let signed = SignedLicense::sign_with_key(&claims, &sk, "k1").unwrap();

        // Wrong verifying key
        let err = signed.verify_with_key(&wrong_vk, now).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidLicense);

        // Tampered payload (upgrade edition to CloudHybrid without re-signing)
        let mut forged_claims = claims.clone();
        forged_claims.edition = Edition::CloudHybrid;
        let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged_claims).unwrap());
        let tampered_payload = SignedLicense {
            payload_b64: forged_payload,
            ..signed.clone()
        };
        let err = tampered_payload.verify_with_key(&vk, now).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidLicense);

        // Tampered key_id (must fail because key_id is covered by canonical signing input)
        let tampered_key_id = SignedLicense {
            key_id: "k2".to_owned(),
            ..signed.clone()
        };
        let err = tampered_key_id.verify_with_key(&vk, now).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidLicense);

        // Tampered signature byte
        let mut sig_bytes = URL_SAFE_NO_PAD
            .decode(signed.signature_b64.as_bytes())
            .unwrap();
        sig_bytes[0] ^= 0xFF;
        let tampered_sig = SignedLicense {
            signature_b64: URL_SAFE_NO_PAD.encode(sig_bytes),
            ..signed
        };
        let err = tampered_sig.verify_with_key(&vk, now).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidLicense);
    }

    #[test]
    fn ed25519_rejects_expired_license() {
        let sk = test_signing_key(23);
        let vk = sk.verifying_key();
        let now = Utc::now();
        let expired_claims = sample_claims(Edition::Team, Some(now - Duration::seconds(1)));
        let signed = SignedLicense::sign_with_key(&expired_claims, &sk, "k-exp").unwrap();

        let err = signed.verify_with_key(&vk, now).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidLicense);
        assert!(err.to_string().contains("expired"));
    }

    #[test]
    fn parse_license_text_rejects_malformed_formats() {
        assert_eq!(
            SignedLicense::parse_license_text("WRONG.k1.abc.def")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            SignedLicense::parse_license_text("SAHASRA-LIC-V1.k1.onlythree")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            SignedLicense::parse_license_text("SAHASRA-LIC-V1.k1.a.b.extra")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            SignedLicense::parse_license_text("SAHASRA-LIC-V1..payload.sig")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
    }

    #[test]
    fn four_tier_entitlement_boundaries_are_exact() {
        let community_gate = EntitlementGate::community();
        let pro_gate = EntitlementGate::from_verified_claims(sample_claims(Edition::Pro, None));
        let team_gate = EntitlementGate::from_verified_claims(sample_claims(Edition::Team, None));
        let cloud_gate =
            EntitlementGate::from_verified_claims(sample_claims(Edition::CloudHybrid, None));

        for feature in CommercialFeature::ALL {
            let min = feature.minimum_edition();
            assert!(!feature.description().is_empty());

            let c = community_gate.check(feature);
            assert_eq!(c.allowed, min <= Edition::Community);
            assert_eq!(community_gate.require(feature).is_ok(), c.allowed);
            if !c.allowed {
                assert!(!c.upgrade_hint.is_empty());
                assert_eq!(
                    community_gate.require(feature).unwrap_err().code(),
                    ErrorCode::LicenseRequired
                );
            }

            assert_eq!(pro_gate.check(feature).allowed, min <= Edition::Pro);
            assert_eq!(team_gate.check(feature).allowed, min <= Edition::Team);
            assert!(cloud_gate.check(feature).allowed);
        }

        // Exact feature counts per tier: 5 Community, 9 Pro, 13 Team, 15 CloudHybrid
        assert_eq!(community_gate.enabled_features().len(), 5);
        assert_eq!(pro_gate.enabled_features().len(), 9);
        assert_eq!(team_gate.enabled_features().len(), 13);
        assert_eq!(cloud_gate.enabled_features().len(), 15);
    }

    #[test]
    fn explicit_allowed_features_list_still_grants_community() {
        let mut claims = sample_claims(Edition::Pro, None);
        claims.allowed_features = vec![CommercialFeature::DeskAdvancedSwarmGrid];
        let gate = EntitlementGate::from_verified_claims(claims);

        assert!(gate.check(CommercialFeature::CoreRuntime).allowed);
        assert!(gate.check(CommercialFeature::StandardMcp).allowed);
        assert!(gate.check(CommercialFeature::DeskAdvancedSwarmGrid).allowed);
        assert!(!gate.check(CommercialFeature::NetworkAuditReplay).allowed);
        assert!(!gate.check(CommercialFeature::RbacIsolation).allowed);

        let status = gate.status(Some("/Users/dev/.sahasra/license.key".to_owned()));
        assert_eq!(status.edition, Edition::Pro);
        assert!(status.valid);
        assert_eq!(status.enabled_features.len(), 6);
        assert!(gate.supports_major_version(1));
        assert!(!gate.supports_major_version(2));

        let status_json = serde_json::to_string(&status).unwrap();
        let status_parsed: LicenseStatusResponse = serde_json::from_str(&status_json).unwrap();
        assert_eq!(status_parsed, status);
    }

    #[test]
    fn license_edge_cases_boundary_expiry_whitespace_and_invalid_claims() {
        let sk = test_signing_key(41);
        let vk = sk.verifying_key();
        let now = Utc::now();

        // Exact expiry timestamp is treated as expired
        let exact_exp = sample_claims(Edition::Pro, Some(now));
        let signed = SignedLicense::sign_with_key(&exact_exp, &sk, "k-edge").unwrap();
        assert_eq!(
            signed.verify_with_key(&vk, now).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        // 1 second before expiry is still valid
        assert!(
            signed
                .verify_with_key(&vk, now - Duration::seconds(1))
                .is_ok()
        );

        // Leading/trailing whitespace, blank lines, and `#` comment headers tolerated
        let padded = format!(
            "\n# Sahasra License File\n# Edition: pro\n\n  {}\n",
            signed.to_license_text()
        );
        assert_eq!(SignedLicense::parse_license_text(&padded).unwrap(), signed);

        // Oversized payload rejected before crypto/JSON decode
        let oversized = format!(
            "{LICENSE_TEXT_PREFIX}.k-edge.{}.{}",
            "A".repeat(MAX_LICENSE_PAYLOAD_B64_LEN + 1),
            signed.signature_b64
        );
        assert_eq!(
            SignedLicense::parse_license_text(&oversized)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // SignedLicense JSON roundtrip
        let json = serde_json::to_string(&signed).unwrap();
        let from_json: SignedLicense = serde_json::from_str(&json).unwrap();
        assert_eq!(from_json, signed);

        // Short signature bytes rejected
        let bad_sig_len = SignedLicense {
            signature_b64: URL_SAFE_NO_PAD.encode([1u8; 32]),
            ..signed
        };
        assert_eq!(
            bad_sig_len.verify_with_key(&vk, now).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );

        // Zero seats rejected at sign time
        let mut zero_seats = sample_claims(Edition::Team, None);
        zero_seats.seats = 0;
        assert_eq!(
            SignedLicense::sign_with_key(&zero_seats, &sk, "k-edge")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Default EntitlementGate is Community with uncapped major version
        let default_gate = EntitlementGate::default();
        assert_eq!(default_gate.edition(), Edition::Community);
        assert!(default_gate.claims().is_none());
        assert!(default_gate.supports_major_version(99));
    }

    struct TempTestDir {
        path: std::path::PathBuf,
    }

    impl TempTestDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("sahasra-lic-test-{}", uuid::Uuid::new_v4()));
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn default_license_key_ring_loads_valid_key_and_rejects_forged_and_untrusted() {
        let default_vk = VerifyingKey::from_bytes(&DEFAULT_LICENSE_VERIFYING_KEY_BYTES)
            .expect("DEFAULT_LICENSE_VERIFYING_KEY_BYTES must decode to a valid Ed25519 point");
        assert!(!default_vk.is_weak());

        let empty_ring = LicenseKeyRing::new();
        assert!(empty_ring.is_empty());
        assert_eq!(empty_ring.len(), 0);
        assert!(empty_ring.key_ids().is_empty());
        assert_eq!(LicenseKeyRing::default(), empty_ring);

        let ring = LicenseKeyRing::with_default_key();
        assert!(!ring.is_empty());
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.key_ids(), vec![DEFAULT_LICENSE_KEY_ID]);
        assert_eq!(ring.get_key(DEFAULT_LICENSE_KEY_ID), Some(&default_vk));

        let now = Utc::now();
        let claims = sample_claims(Edition::Pro, Some(now + Duration::days(30)));
        let attacker_sk = test_signing_key(77);

        // Forged license claiming DEFAULT_LICENSE_KEY_ID must fail signature verification
        let forged_default =
            SignedLicense::sign_with_key(&claims, &attacker_sk, DEFAULT_LICENSE_KEY_ID).unwrap();
        let forged_err = ring.verify_signed(&forged_default, now).unwrap_err();
        assert_eq!(forged_err.code(), ErrorCode::InvalidLicense);
        assert_eq!(
            ring.verify_text(&forged_default.to_license_text(), now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // License signed with an untrusted key_id must fail lookup
        let untrusted = SignedLicense::sign_with_key(&claims, &attacker_sk, "rogue-key").unwrap();
        let untrusted_err = ring.verify_signed(&untrusted, now).unwrap_err();
        assert_eq!(untrusted_err.code(), ErrorCode::InvalidLicense);
        assert!(untrusted_err.to_string().contains("rogue-key"));
    }

    #[test]
    fn key_ring_multi_key_rotation_verification_and_removal() {
        let sk_2026 = test_signing_key(101);
        let vk_2026 = sk_2026.verifying_key();
        let sk_2027 = test_signing_key(202);
        let vk_2027 = sk_2027.verifying_key();
        let sk_unknown = test_signing_key(203);

        let mut ring = LicenseKeyRing::new();
        ring.register_key("k-2027", vk_2027).unwrap();
        ring.register_key("k-2026", vk_2026).unwrap();

        assert_eq!(ring.len(), 2);
        assert!(!ring.is_empty());
        // BTreeMap yields deterministic sorted key_id order
        assert_eq!(ring.key_ids(), vec!["k-2026", "k-2027"]);
        assert_eq!(ring.get_key("k-2026"), Some(&vk_2026));
        assert_eq!(ring.get_key("k-2027"), Some(&vk_2027));
        assert_eq!(ring.get_key("k-2028"), None);

        let now = Utc::now();
        let claims_2026 = sample_claims(Edition::Pro, Some(now + Duration::days(180)));
        let mut claims_2027 = sample_claims(Edition::Team, Some(now + Duration::days(365)));
        claims_2027.license_id = "lic_01JEV8ROTATED".to_owned();
        claims_2027.seats = 10;

        let lic_2026 = SignedLicense::sign_with_key(&claims_2026, &sk_2026, "k-2026").unwrap();
        let lic_2027 = SignedLicense::sign_with_key(&claims_2027, &sk_2027, "k-2027").unwrap();

        assert_eq!(ring.verify_signed(&lic_2026, now).unwrap(), claims_2026);
        assert_eq!(
            ring.verify_text(&lic_2026.to_license_text(), now).unwrap(),
            claims_2026
        );
        assert_eq!(ring.verify_signed(&lic_2027, now).unwrap(), claims_2027);
        assert_eq!(
            ring.verify_text(&lic_2027.to_license_text(), now).unwrap(),
            claims_2027
        );

        // Reject unknown key_id
        let lic_unknown =
            SignedLicense::sign_with_key(&claims_2026, &sk_unknown, "k-2028").unwrap();
        assert_eq!(
            ring.verify_signed(&lic_unknown, now).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            ring.verify_text(&lic_unknown.to_license_text(), now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Reject tampered key_id mismatch (signed with k-2026 claiming k-2027)
        let tampered_key_id = SignedLicense {
            key_id: "k-2027".to_owned(),
            ..lic_2026.clone()
        };
        assert_eq!(
            ring.verify_signed(&tampered_key_id, now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            ring.verify_text(&tampered_key_id.to_license_text(), now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Reject invalid key_id syntax
        assert_eq!(
            ring.register_key("bad.key", vk_2026).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        let bad_key_id_signed = SignedLicense {
            key_id: String::new(),
            ..lic_2026.clone()
        };
        assert_eq!(
            ring.verify_signed(&bad_key_id_signed, now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Reject expired license
        let expired_claims = sample_claims(Edition::Pro, Some(now - Duration::seconds(5)));
        let expired_lic =
            SignedLicense::sign_with_key(&expired_claims, &sk_2026, "k-2026").unwrap();
        let exp_err = ring.verify_signed(&expired_lic, now).unwrap_err();
        assert_eq!(exp_err.code(), ErrorCode::InvalidLicense);
        assert!(exp_err.to_string().contains("expired"));
        assert_eq!(
            ring.verify_text(&expired_lic.to_license_text(), now)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Removing k-2026 invalidates its licenses while keeping k-2027 active
        assert_eq!(ring.remove_key("k-2026"), Some(vk_2026));
        assert_eq!(ring.remove_key("k-2026"), None);
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.key_ids(), vec!["k-2027"]);
        assert_eq!(
            ring.verify_signed(&lic_2026, now).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(ring.verify_signed(&lic_2027, now).unwrap(), claims_2027);
    }

    #[test]
    fn key_ring_register_key_b64_valid_replacement_and_invalid_inputs() {
        let sk1 = test_signing_key(31);
        let vk1 = sk1.verifying_key();
        let vk1_b64 = URL_SAFE_NO_PAD.encode(vk1.to_bytes());

        let sk2 = test_signing_key(32);
        let vk2 = sk2.verifying_key();
        let vk2_b64 = URL_SAFE_NO_PAD.encode(vk2.to_bytes());

        let mut ring = LicenseKeyRing::new();
        ring.register_key_b64("k-b64", &vk1_b64).unwrap();
        assert_eq!(ring.get_key("k-b64"), Some(&vk1));

        let now = Utc::now();
        let claims = sample_claims(Edition::CloudHybrid, None);
        let lic1 = SignedLicense::sign_with_key(&claims, &sk1, "k-b64").unwrap();
        assert_eq!(ring.verify_signed(&lic1, now).unwrap(), claims);

        // Re-registering the same key_id replaces the verifying key
        ring.register_key_b64("k-b64", &vk2_b64).unwrap();
        assert_eq!(ring.get_key("k-b64"), Some(&vk2));
        assert_eq!(
            ring.verify_signed(&lic1, now).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        let lic2 = SignedLicense::sign_with_key(&claims, &sk2, "k-b64").unwrap();
        assert_eq!(ring.verify_signed(&lic2, now).unwrap(), claims);

        // Invalid base64 syntax
        assert_eq!(
            ring.register_key_b64("k-bad-b64", "not!valid!base64")
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Empty / wrong-length byte payloads
        assert_eq!(
            ring.register_key_b64("k-empty", "").unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            ring.register_key_b64("k-short", &URL_SAFE_NO_PAD.encode([7u8; 16]))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert_eq!(
            ring.register_key_b64("k-long", &URL_SAFE_NO_PAD.encode([7u8; 33]))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Invalid compressed Edwards25519 point (32 bytes that do not decompress to a curve point)
        let mut invalid_point = None;
        for byte in 0u8..=u8::MAX {
            let mut candidate = [0u8; 32];
            candidate[0] = byte;
            if VerifyingKey::from_bytes(&candidate).is_err() {
                invalid_point = Some(candidate);
                break;
            }
        }
        let invalid_point = invalid_point.expect("non-curve 32-byte value must exist");
        assert_eq!(
            ring.register_key_b64("k-nonpoint", &URL_SAFE_NO_PAD.encode(invalid_point))
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Valid key bytes with invalid key_id
        assert_eq!(
            ring.register_key_b64("bad/id", &vk1_b64)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
    }

    #[test]
    fn save_and_load_license_file_roundtrip_permissions_and_tightening() {
        let temp_dir = TempTestDir::new();
        let license_path = temp_dir
            .path()
            .join("nested")
            .join("config")
            .join("license.key");

        let sk = test_signing_key(55);
        let vk = sk.verifying_key();
        let now = Utc::now();
        let claims = sample_claims(Edition::Pro, Some(now + Duration::days(365)));
        let signed = SignedLicense::sign_with_key(&claims, &sk, "k-file").unwrap();

        let mut ring = LicenseKeyRing::new();
        ring.register_key("k-file", vk).unwrap();

        // Save into non-existent nested directory
        save_license_file(&license_path, &signed).unwrap();
        assert!(license_path.exists());

        let raw = fs::read_to_string(&license_path).unwrap();
        assert!(raw.starts_with("SAHASRA-LIC-V1.k-file."));
        assert!(raw.ends_with('\n'));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&license_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Load back and verify with LicenseKeyRing
        let loaded = load_license_file(&license_path).unwrap();
        assert_eq!(loaded, signed);
        assert_eq!(ring.verify_signed(&loaded, now).unwrap(), claims);

        // Overwriting an existing looser-permission (0o644) file tightens it back to 0o600
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let loose_path = temp_dir.path().join("existing-loose.key");
            fs::write(&loose_path, "stale-placeholder\n").unwrap();
            fs::set_permissions(&loose_path, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                fs::metadata(&loose_path).unwrap().permissions().mode() & 0o777,
                0o644
            );

            save_license_file(&loose_path, &signed).unwrap();
            let tightened_mode = fs::metadata(&loose_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(tightened_mode, 0o600);
            assert_eq!(load_license_file(&loose_path).unwrap(), signed);
        }
    }

    #[test]
    fn license_file_rejects_missing_oversized_corrupted_and_invalid_envelope() {
        let temp_dir = TempTestDir::new();
        fs::create_dir_all(temp_dir.path()).unwrap();

        // Missing file
        let missing = temp_dir.path().join("does-not-exist.key");
        assert_eq!(
            load_license_file(&missing).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );

        // Oversized file (> MAX_LICENSE_FILE_BYTES)
        let oversized = temp_dir.path().join("oversized.key");
        let oversized_len = usize::try_from(MAX_LICENSE_FILE_BYTES).unwrap() + 1;
        fs::write(&oversized, vec![b'A'; oversized_len]).unwrap();
        let oversized_err = load_license_file(&oversized).unwrap_err();
        assert_eq!(oversized_err.code(), ErrorCode::InvalidLicense);
        assert!(
            oversized_err
                .to_string()
                .contains("exceeds maximum allowed size")
        );

        // Corrupted UTF-8 text content
        let corrupted = temp_dir.path().join("corrupted.key");
        fs::write(&corrupted, "CORRUPTED-CONTENT-WITHOUT-PREFIX\n").unwrap();
        assert_eq!(
            load_license_file(&corrupted).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );

        // Non-UTF-8 binary content
        let binary = temp_dir.path().join("binary.key");
        fs::write(&binary, [0xFFu8, 0xFE, 0x00, 0x80]).unwrap();
        assert_eq!(
            load_license_file(&binary).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );

        // Saving an invalid SignedLicense envelope fails before creating the file
        let bad_path = temp_dir.path().join("should-not-exist.key");
        let bad_signed = SignedLicense {
            payload_b64: "abc".to_owned(),
            signature_b64: "def".to_owned(),
            key_id: "invalid.key.id".to_owned(),
        };
        assert_eq!(
            save_license_file(&bad_path, &bad_signed)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );
        assert!(!bad_path.exists());
    }
}
