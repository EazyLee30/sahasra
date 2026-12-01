//! 4-tier Open-Core commercialization model and offline Ed25519 entitlement engine.
//!
//! Community features are always granted (zero-crippled Community Edition).
//! Higher tiers (`Pro`, `Team`, `CloudHybrid`) are unlocked offline via Ed25519-signed
//! `SAHASRA-LIC-V1` license keys with zero network phone-home requirement.

use std::fmt;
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
}
