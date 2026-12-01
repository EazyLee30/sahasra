//! Daemon runtime configuration loading, loopback validation, bearer token generation,
//! and offline Ed25519 entitlement bootstrapping for `sahasrad`.

use std::fmt;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use chrono::Utc;
use ed25519_dalek::VerifyingKey;
use sahasra_core::{
    EnclaveConfig, EntitlementGate, GlobalConfig, SahasraError, SahasraPaths, SahasraResult,
    SignedLicense,
};
use sahasra_swarm::SwarmExecutionConfig;
use tracing::{debug, warn};
use uuid::Uuid;

/// Environment variable enabling the optional loopback debug HTTP listener (`127.0.0.1:<port>`).
pub const SAHASRA_DEBUG_HTTP_ENV: &str = "SAHASRA_DEBUG_HTTP";

/// Environment variable providing an explicit bearer token for the optional loopback debug HTTP listener.
pub const SAHASRA_DEBUG_TOKEN_ENV: &str = "SAHASRA_DEBUG_TOKEN";

/// Complete runtime configuration for spinning up a [`crate::server::DaemonServer`].
#[derive(Clone)]
pub struct DaemonConfig {
    /// Filesystem paths (`home_dir`, `socket_path`, `pid_path`, `db_path`, `license_path`, `enclaves_dir`).
    pub paths: SahasraPaths,
    /// Validated global daemon settings (`max_ram_mb`, `max_concurrent_hands`, `chromium_bin`, etc.).
    pub global: GlobalConfig,
    /// Optional loopback-only debug HTTP bind address (`127.0.0.1:<port>` or `[::1]:<port>`).
    /// Non-loopback addresses are rejected before binding.
    pub debug_http_addr: Option<SocketAddr>,
    /// Optional explicit bearer token protecting `debug_http_addr`.
    /// When `debug_http_addr` is `Some(_)` and this is `None`, a fresh >=256-bit random token is generated.
    pub debug_bearer_token: Option<String>,
    /// Execution configuration for the embedded [`sahasra_swarm::SwarmScheduler`].
    pub swarm: SwarmExecutionConfig,
    /// Whether `EngineMode::Eco` is allowed (disabled by default in MVP).
    pub allow_eco_engine: bool,
    /// Optional trusted Ed25519 verifying key used to validate `paths.license_path` offline.
    pub license_verifying_key: Option<VerifyingKey>,
}

impl fmt::Debug for DaemonConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonConfig")
            .field("paths", &self.paths)
            .field("global", &self.global)
            .field("debug_http_addr", &self.debug_http_addr)
            .field(
                "debug_bearer_token",
                &self.debug_bearer_token.as_ref().map(|_| "<redacted>"),
            )
            .field("swarm", &self.swarm)
            .field("allow_eco_engine", &self.allow_eco_engine)
            .field(
                "license_verifying_key",
                &self.license_verifying_key.as_ref().map(|_| "<present>"),
            )
            .finish()
    }
}

impl DaemonConfig {
    /// Creates a new [`DaemonConfig`] with secure Community defaults (UDS-only, no TCP listener).
    pub fn new(paths: SahasraPaths, global: GlobalConfig) -> Self {
        Self {
            paths,
            global,
            debug_http_addr: None,
            debug_bearer_token: None,
            swarm: SwarmExecutionConfig::default(),
            allow_eco_engine: false,
            license_verifying_key: None,
        }
    }

    /// Enables the optional loopback debug HTTP listener at `addr`.
    pub const fn with_debug_http(mut self, addr: SocketAddr) -> Self {
        self.debug_http_addr = Some(addr);
        self
    }

    /// Configures an explicit bearer token for the optional loopback debug HTTP listener.
    pub fn with_debug_bearer_token(mut self, token: impl Into<String>) -> Self {
        let trimmed = token.into().trim().to_owned();
        if !trimmed.is_empty() {
            self.debug_bearer_token = Some(trimmed);
        }
        self
    }

    /// Overrides the embedded [`SwarmExecutionConfig`].
    pub const fn with_swarm_config(mut self, swarm: SwarmExecutionConfig) -> Self {
        self.swarm = swarm;
        self
    }

    /// Explicitly enables or disables `EngineMode::Eco`.
    pub const fn with_eco_engine_enabled(mut self, enabled: bool) -> Self {
        self.allow_eco_engine = enabled;
        self
    }

    /// Supplies a trusted Ed25519 [`VerifyingKey`] for offline license verification.
    pub const fn with_license_verifying_key(mut self, key: VerifyingKey) -> Self {
        self.license_verifying_key = Some(key);
        self
    }

    /// Validates all configuration invariants prior to touching filesystem or network sockets.
    pub fn validate(&self) -> SahasraResult<()> {
        self.global.validate()?;
        if let Some(addr) = self.debug_http_addr {
            validate_debug_http_addr(addr)?;
        }
        if let Some(token) = &self.debug_bearer_token
            && token.trim().is_empty()
        {
            return Err(SahasraError::InvalidConfig(
                "debug_bearer_token must not be blank".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Loads and validates [`GlobalConfig`] from `path`, returning [`GlobalConfig::default`]
/// if the file does not exist.
pub fn load_global_config(path: &Path) -> SahasraResult<GlobalConfig> {
    match std::fs::read_to_string(path) {
        Ok(raw) => GlobalConfig::from_toml_str(&raw),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(GlobalConfig::default()),
        Err(err) => Err(SahasraError::InvalidConfig(format!(
            "failed to read config `{}`: {err}",
            path.display()
        ))),
    }
}

/// Parses a RAM budget CLI value in MiB (accepts plain integers like `2048` or suffixed units
/// such as `2048MiB`, `2048MB`, `4GiB`, `4GB`, `4G`). Enforces the `128 MiB` minimum.
pub fn parse_ram_budget_mb(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ram budget must not be empty".to_owned());
    }

    let lower = trimmed.to_ascii_lowercase();
    let (num_str, multiplier) = if let Some(v) = lower.strip_suffix("gib") {
        (v.trim(), 1024_u64)
    } else if let Some(v) = lower.strip_suffix("gb") {
        (v.trim(), 1024_u64)
    } else if let Some(v) = lower.strip_suffix('g') {
        (v.trim(), 1024_u64)
    } else if let Some(v) = lower.strip_suffix("mib") {
        (v.trim(), 1_u64)
    } else if let Some(v) = lower.strip_suffix("mb") {
        (v.trim(), 1_u64)
    } else if let Some(v) = lower.strip_suffix('m') {
        (v.trim(), 1_u64)
    } else {
        (lower.as_str(), 1_u64)
    };

    let base: u64 = num_str.parse().map_err(|_| {
        format!("invalid ram budget `{raw}`; expected e.g. `2048`, `2048MiB`, `4GiB`")
    })?;
    let mib = base
        .checked_mul(multiplier)
        .ok_or_else(|| format!("ram budget `{raw}` overflows u64"))?;
    if mib < 128 {
        return Err(format!(
            "ram budget must be at least 128 MiB (got `{raw}` = {mib} MiB)"
        ));
    }
    Ok(mib)
}

/// Validates that an optional debug HTTP bind address targets a loopback interface strictly
/// (`127.0.0.1` or `::1`), rejecting `0.0.0.0`, `::`, or any non-loopback address.
pub fn validate_debug_http_addr(addr: SocketAddr) -> SahasraResult<SocketAddr> {
    if !addr.ip().is_loopback() {
        return Err(SahasraError::InvalidConfig(format!(
            "debug HTTP listener must bind strictly to a loopback address (127.0.0.1 or ::1); refusing non-loopback address `{addr}`"
        )));
    }
    Ok(addr)
}

/// Parses and validates a loopback-only debug HTTP [`SocketAddr`] from a string (e.g. `127.0.0.1:18420`).
pub fn parse_debug_http_addr(raw: &str) -> SahasraResult<SocketAddr> {
    let trimmed = raw.trim();
    let addr: SocketAddr = trimmed.parse().map_err(|err| {
        SahasraError::InvalidConfig(format!(
            "invalid debug HTTP address `{trimmed}` (expected `127.0.0.1:<port>`): {err}"
        ))
    })?;
    validate_debug_http_addr(addr)
}

/// Resolves an optional debug HTTP address from `SAHASRA_DEBUG_HTTP`.
pub fn resolve_debug_http_from_env() -> SahasraResult<Option<SocketAddr>> {
    match std::env::var(SAHASRA_DEBUG_HTTP_ENV) {
        Ok(raw) if !raw.trim().is_empty() => parse_debug_http_addr(&raw).map(Some),
        Ok(_) | Err(_) => Ok(None),
    }
}

/// Generates a cryptographically random bearer token (>256 bits of CSPRNG entropy)
/// for the optional loopback debug HTTP listener.
pub fn generate_bearer_token() -> String {
    // Each UUIDv4 carries 122 bits of OS CSPRNG entropy; three yield 366 random bits.
    let a = Uuid::new_v4().simple();
    let b = Uuid::new_v4().simple();
    let c = Uuid::new_v4().simple();
    format!("shd_{a}{b}{c}")
}

/// Loads an optional offline license file at `paths.license_path` (or sibling `license.lic`)
/// into an [`EntitlementGate`].
///
/// Always fails closed to [`EntitlementGate::community()`] when no license exists, no trusted
/// verifying key is configured, or signature/expiry validation fails.
pub fn load_entitlement_gate(
    paths: &SahasraPaths,
    verifying_key: Option<&VerifyingKey>,
) -> (EntitlementGate, Option<String>) {
    let candidate = resolve_license_file_path(paths);
    let Some(path) = candidate else {
        return (EntitlementGate::community(), None);
    };

    let Ok(raw) = std::fs::read_to_string(&path) else {
        warn!(
            path = %path.display(),
            "failed reading license file; defaulting to Community Edition"
        );
        return (EntitlementGate::community(), None);
    };

    let trimmed = raw.trim();
    let signed_res = if trimmed.starts_with('{') {
        serde_json::from_str::<SignedLicense>(trimmed).map_err(|err| {
            SahasraError::InvalidLicense(format!("malformed SignedLicense JSON: {err}"))
        })
    } else {
        SignedLicense::parse_license_text(&raw)
    };

    let signed = match signed_res {
        Ok(signed) => signed,
        Err(err) => {
            warn!(
                path = %path.display(),
                error = %err,
                "invalid license file format; failing closed to Community Edition"
            );
            return (EntitlementGate::community(), None);
        }
    };

    let Some(vk) = verifying_key else {
        warn!(
            path = %path.display(),
            key_id = %signed.key_id,
            "license file present but no trusted Ed25519 verifying key is configured; failing closed to Community Edition"
        );
        return (EntitlementGate::community(), None);
    };

    match signed.verify_with_key(vk, Utc::now()) {
        Ok(claims) => {
            let source = path.display().to_string();
            debug!(
                path = %source,
                edition = %claims.edition,
                license_id = %claims.license_id,
                "loaded offline-verified Sahasra license"
            );
            (EntitlementGate::from_verified_claims(claims), Some(source))
        }
        Err(err) => {
            warn!(
                path = %path.display(),
                error = %err,
                "offline Ed25519 license verification failed; failing closed to Community Edition"
            );
            (EntitlementGate::community(), None)
        }
    }
}

fn resolve_license_file_path(paths: &SahasraPaths) -> Option<PathBuf> {
    if paths.license_path.is_file() {
        return Some(paths.license_path.clone());
    }
    let alt = paths.home_dir.join("license.lic");
    if alt.is_file() {
        return Some(alt);
    }
    None
}

/// Discovers and parses any valid `enclave.toml` manifests present under `<enclaves_dir>/*/enclave.toml`.
pub fn discover_enclave_configs(enclaves_dir: &Path) -> Vec<EnclaveConfig> {
    let Ok(entries) = std::fs::read_dir(enclaves_dir) else {
        return Vec::new();
    };

    let mut configs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path().join("enclave.toml");
        if !path.is_file() {
            continue;
        }
        match std::fs::read_to_string(&path)
            .map_err(|err| SahasraError::InvalidConfig(err.to_string()))
            .and_then(|raw| EnclaveConfig::from_toml_str(&raw))
        {
            Ok(cfg) => configs.push(cfg),
            Err(err) => {
                warn!(
                    path = %path.display(),
                    error = %err,
                    "skipping invalid enclave.toml during daemon bootstrap"
                );
            }
        }
    }
    configs
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Duration;
    use ed25519_dalek::SigningKey;
    use sahasra_core::{Edition, ErrorCode, LicenseClaims};
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn parses_ram_budget_values_and_rejects_below_minimum() {
        assert_eq!(parse_ram_budget_mb("2048").unwrap(), 2048);
        assert_eq!(parse_ram_budget_mb("512MiB").unwrap(), 512);
        assert_eq!(parse_ram_budget_mb("4GiB").unwrap(), 4096);
        assert_eq!(parse_ram_budget_mb("2gb").unwrap(), 2048);
        assert!(parse_ram_budget_mb("64").is_err());
        assert!(parse_ram_budget_mb("").is_err());
        assert!(parse_ram_budget_mb("invalid").is_err());
    }

    #[test]
    fn debug_http_addr_allows_loopback_and_rejects_non_loopback() {
        assert!(parse_debug_http_addr("127.0.0.1:0").is_ok());
        assert!(parse_debug_http_addr("127.0.0.1:18420").is_ok());
        assert!(parse_debug_http_addr("[::1]:18420").is_ok());

        for bad in ["0.0.0.0:8080", "192.168.1.10:8080", "[::]:8080"] {
            let err = parse_debug_http_addr(bad).unwrap_err();
            assert_eq!(
                err.code(),
                ErrorCode::InvalidConfig,
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn generated_bearer_token_is_high_entropy_and_redacted_in_debug() {
        let t1 = generate_bearer_token();
        let t2 = generate_bearer_token();
        assert_ne!(t1, t2);
        assert!(t1.starts_with("shd_"));
        assert!(t1.len() >= 100);

        let cfg = DaemonConfig::new(
            SahasraPaths::from_home(PathBuf::from("/tmp/sahasra-cfg-test")),
            GlobalConfig::default(),
        )
        .with_debug_bearer_token(&t1);
        let debug_str = format!("{cfg:?}");
        assert!(!debug_str.contains(&t1));
        assert!(debug_str.contains("<redacted>"));
    }

    #[test]
    fn load_entitlement_gate_verifies_valid_license_and_fails_closed_otherwise() {
        let tmp = TempDir::new().unwrap();
        let paths = SahasraPaths::from_home(tmp.path().to_path_buf());

        // Missing license file -> Community
        let (gate, path_opt) = load_entitlement_gate(&paths, None);
        assert_eq!(gate.edition(), Edition::Community);
        assert!(path_opt.is_none());

        // Signed Pro license verified when matching key provided
        let sk = SigningKey::from_bytes(&[42_u8; 32]);
        let vk = sk.verifying_key();
        let claims = LicenseClaims {
            license_id: "lic_test_pro".to_owned(),
            edition: Edition::Pro,
            holder: "dev@example.com".to_owned(),
            seats: 1,
            issued_at: Utc::now() - Duration::minutes(1),
            expires_at: Some(Utc::now() + Duration::days(30)),
            allowed_features: Vec::new(),
            major_version_cap: Some(1),
        };
        let signed = SignedLicense::sign_with_key(&claims, &sk, "k-test").unwrap();
        std::fs::write(&paths.license_path, signed.to_license_text()).unwrap();

        let (verified_gate, verified_path) = load_entitlement_gate(&paths, Some(&vk));
        assert_eq!(verified_gate.edition(), Edition::Pro);
        assert!(verified_path.is_some());

        // Without verifying key -> fails closed to Community
        let (untrusted_gate, untrusted_path) = load_entitlement_gate(&paths, None);
        assert_eq!(untrusted_gate.edition(), Edition::Community);
        assert!(untrusted_path.is_none());

        // With wrong key -> fails closed to Community
        let wrong_vk = SigningKey::from_bytes(&[99_u8; 32]).verifying_key();
        let (wrong_gate, wrong_path) = load_entitlement_gate(&paths, Some(&wrong_vk));
        assert_eq!(wrong_gate.edition(), Edition::Community);
        assert!(wrong_path.is_none());
    }
}
