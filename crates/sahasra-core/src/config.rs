//! Declarative TOML schemas and pure `~/.sahasra/` path helpers.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::domain::{
    BrowserEngine, EnclavePolicyMode, EngineMode, InteractionMode, IsolationLevel,
};
use crate::error::SahasraError;
use crate::ext::OverflowMode;
use crate::protocol::ActKind;

/// Current supported TOML configuration schema version.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

const fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

fn default_enclave_name() -> String {
    "default".to_owned()
}

fn default_locale() -> String {
    "en-US".to_owned()
}

fn default_timezone() -> String {
    "UTC".to_owned()
}

const fn default_true() -> bool {
    true
}

const fn default_ram_limit_mb() -> u64 {
    1024
}

const fn default_idle_hibernate_secs() -> u64 {
    600
}

const fn default_global_max_ram_mb() -> u64 {
    2048
}

const fn default_max_concurrent_hands() -> usize {
    8
}

const fn default_swarm_concurrency() -> usize {
    4
}

const fn default_swarm_timeout_secs() -> u64 {
    300
}

const fn default_swarm_retry_max() -> u32 {
    1
}

/// Pure filesystem layout resolver for `~/.sahasra/` (performs zero disk I/O).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SahasraPaths {
    pub home_dir: PathBuf,
    pub socket_path: PathBuf,
    pub pid_path: PathBuf,
    pub db_path: PathBuf,
    pub config_path: PathBuf,
    pub license_path: PathBuf,
    pub enclaves_dir: PathBuf,
}

impl SahasraPaths {
    /// Builds all canonical paths rooted under `home_dir`.
    pub fn from_home(home_dir: PathBuf) -> Self {
        let socket_path = home_dir.join("sahasrad.sock");
        let pid_path = home_dir.join("sahasrad.pid");
        let db_path = home_dir.join("state.db");
        let config_path = home_dir.join("config.toml");
        let license_path = home_dir.join("license.key");
        let enclaves_dir = home_dir.join("enclaves");
        Self {
            home_dir,
            socket_path,
            pid_path,
            db_path,
            config_path,
            license_path,
            enclaves_dir,
        }
    }

    /// Resolves paths using `SAHASRA_HOME` when set and non-empty, otherwise `<home>/.sahasra`.
    pub fn resolve_default() -> Result<Self, SahasraError> {
        let env_home = std::env::var_os("SAHASRA_HOME");
        Self::resolve_from(env_home.as_deref(), dirs::home_dir())
    }

    fn resolve_from(
        env_home: Option<&OsStr>,
        user_home: Option<PathBuf>,
    ) -> Result<Self, SahasraError> {
        if let Some(raw) = env_home {
            let trimmed = raw.to_string_lossy();
            if !trimmed.trim().is_empty() {
                return Ok(Self::from_home(PathBuf::from(raw)));
            }
        }

        let base = user_home.ok_or_else(|| {
            SahasraError::InvalidConfig(
                "unable to resolve user home directory; set SAHASRA_HOME".to_owned(),
            )
        })?;
        Ok(Self::from_home(base.join(".sahasra")))
    }

    /// Returns the directory for a named Enclave (`<home>/enclaves/<name>`).
    pub fn enclave_dir(&self, name: &str) -> PathBuf {
        self.enclaves_dir.join(name)
    }

    /// Returns the isolated browser profile directory for a named Enclave.
    pub fn enclave_profile_dir(&self, name: &str) -> PathBuf {
        self.enclave_dir(name).join("profile")
    }

    /// Returns the `enclave.toml` path for a named Enclave.
    pub fn enclave_config_path(&self, name: &str) -> PathBuf {
        self.enclave_dir(name).join("enclave.toml")
    }
}

/// Global daemon configuration stored in `~/.sahasra/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlobalConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_global_max_ram_mb")]
    pub max_ram_mb: u64,
    #[serde(default = "default_max_concurrent_hands")]
    pub max_concurrent_hands: usize,
    pub chromium_bin: Option<String>,
    #[serde(default = "default_enclave_name")]
    pub default_enclave: String,
    pub overflow_mode: OverflowMode,
    /// Explicitly permits real OS desktop GUI mutations via `DesktopHand` (`use_mock = false`).
    #[serde(default)]
    pub allow_live_desktop_mutations: bool,
    /// Enforces bearer-token RBAC on `/v1/*` routes even without an `Authorization` header.
    #[serde(default)]
    pub require_rbac: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            max_ram_mb: default_global_max_ram_mb(),
            max_concurrent_hands: default_max_concurrent_hands(),
            chromium_bin: None,
            default_enclave: default_enclave_name(),
            overflow_mode: OverflowMode::LocalOnly,
            allow_live_desktop_mutations: false,
            require_rbac: false,
        }
    }
}

impl GlobalConfig {
    /// Parses and validates a [`GlobalConfig`] from TOML text.
    pub fn from_toml_str(raw: &str) -> Result<Self, SahasraError> {
        let cfg: Self = toml::from_str(raw).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to parse config.toml: {err}"))
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serializes this [`GlobalConfig`] to pretty TOML.
    pub fn to_toml_string(&self) -> Result<String, SahasraError> {
        toml::to_string_pretty(self).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to serialize config.toml: {err}"))
        })
    }

    /// Validates configuration invariants.
    pub fn validate(&self) -> Result<(), SahasraError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported schema_version {}; expected {CURRENT_SCHEMA_VERSION}",
                self.schema_version
            )));
        }
        if self.max_ram_mb < 128 {
            return Err(SahasraError::InvalidConfig(format!(
                "max_ram_mb must be at least 128 MiB (got {})",
                self.max_ram_mb
            )));
        }
        if self.max_concurrent_hands == 0 {
            return Err(SahasraError::InvalidConfig(
                "max_concurrent_hands must be at least 1".to_owned(),
            ));
        }
        validate_enclave_name(&self.default_enclave)?;
        Ok(())
    }
}

/// Cross-engine migration behavior when moving between `eco` and `full` engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationPolicy {
    /// Best-effort migration of URL, Cookies, and `localStorage` with an explicit report.
    #[default]
    AllowBestEffort,
    /// Require a `full` engine from launch to avoid any cross-engine state loss.
    RequireFullFromStart,
    /// Reject any automatic or manual cross-engine migration.
    Forbid,
}

/// Enclave outbound network routing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingMode {
    /// Route traffic directly without an upstream proxy.
    #[default]
    Direct,
    /// Route traffic through an upstream proxy referenced via `vault://...`.
    Proxy,
}

/// Network audit logging verbosity (never performs HTTPS MITM payload capture by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditLogLevel {
    Off,
    #[default]
    Metadata,
}

/// Declarative Enclave configuration stored in `~/.sahasra/enclaves/<name>/enclave.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnclaveConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub enclave: EnclaveSection,
    #[serde(alias = "runtime")]
    pub engine: EngineSection,
    pub network: NetworkSection,
    pub policy: PolicySection,
}

impl Default for EnclaveConfig {
    fn default() -> Self {
        Self::default_for("default")
    }
}

impl EnclaveConfig {
    /// Creates a valid default [`EnclaveConfig`] for the given Enclave name.
    pub fn default_for(name: impl Into<String>) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            enclave: EnclaveSection {
                name: name.into(),
                ..EnclaveSection::default()
            },
            engine: EngineSection::default(),
            network: NetworkSection::default(),
            policy: PolicySection::default(),
        }
    }

    /// Parses and validates an [`EnclaveConfig`] from TOML text.
    pub fn from_toml_str(raw: &str) -> Result<Self, SahasraError> {
        let cfg: Self = toml::from_str(raw).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to parse enclave.toml: {err}"))
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serializes this [`EnclaveConfig`] to pretty TOML.
    pub fn to_toml_string(&self) -> Result<String, SahasraError> {
        toml::to_string_pretty(self).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to serialize enclave.toml: {err}"))
        })
    }

    /// Validates all domain, engine, network, and policy safety invariants.
    pub fn validate(&self) -> Result<(), SahasraError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported schema_version {}; expected {CURRENT_SCHEMA_VERSION}",
                self.schema_version
            )));
        }

        validate_enclave_name(&self.enclave.name)?;

        if let Some(clone_from) = &self.enclave.cow_clone_from {
            validate_enclave_name(clone_from)?;
            if clone_from == &self.enclave.name {
                return Err(SahasraError::InvalidConfig(format!(
                    "enclave `{}` cannot set cow_clone_from to itself",
                    self.enclave.name
                )));
            }
        }

        if self.engine.ram_limit_mb < 128 {
            return Err(SahasraError::InvalidConfig(format!(
                "engine.ram_limit_mb must be at least 128 MiB (got {})",
                self.engine.ram_limit_mb
            )));
        }

        if self.engine.driver.engine_mode() != self.engine.engine_mode {
            return Err(SahasraError::InvalidConfig(format!(
                "engine.driver `{}` belongs to `{}` mode, conflicting with engine.engine_mode `{}`",
                self.engine.driver,
                self.engine.driver.engine_mode(),
                self.engine.engine_mode
            )));
        }

        if self.engine.engine_mode == EngineMode::Eco
            && self.engine.interaction_mode == InteractionMode::Takeover
            && self.engine.migration_policy == MigrationPolicy::Forbid
        {
            return Err(SahasraError::InvalidConfig(
                "eco engine cannot start in takeover mode when migration_policy is `forbid`"
                    .to_owned(),
            ));
        }

        match self.network.routing_mode {
            RoutingMode::Proxy => {
                let Some(proxy_ref) = &self.network.upstream_proxy_ref else {
                    return Err(SahasraError::InvalidConfig(
                        "network.upstream_proxy_ref is required when routing_mode = \"proxy\""
                            .to_owned(),
                    ));
                };
                validate_vault_ref("network.upstream_proxy_ref", proxy_ref)?;
            }
            RoutingMode::Direct => {
                if let Some(proxy_ref) = &self.network.upstream_proxy_ref {
                    validate_vault_ref("network.upstream_proxy_ref", proxy_ref)?;
                }
            }
        }

        if self.policy.mode == EnclavePolicyMode::HumanOnly && self.policy.allow_multi_cursor {
            return Err(SahasraError::InvalidConfig(
                "policy.allow_multi_cursor cannot be enabled when policy.mode = \"human_only\""
                    .to_owned(),
            ));
        }

        if self.network.strict_isolation
            && self.policy.allow_multi_cursor
            && !self.policy.allow_multi_cursor_under_strict_isolation
        {
            return Err(SahasraError::InvalidConfig(
                "network.strict_isolation = true forbids policy.allow_multi_cursor = true unless policy.allow_multi_cursor_under_strict_isolation = true"
                    .to_owned(),
            ));
        }

        for (slot, reference) in &self.policy.vault_slots {
            if slot.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "policy.vault_slots keys must not be empty".to_owned(),
                ));
            }
            validate_vault_ref(&format!("policy.vault_slots.{slot}"), reference)?;
        }

        Ok(())
    }
}

/// `[enclave]` metadata section of `enclave.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnclaveSection {
    #[serde(default = "default_enclave_name")]
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    pub cow_clone_from: Option<String>,
}

impl Default for EnclaveSection {
    fn default() -> Self {
        Self {
            name: default_enclave_name(),
            description: String::new(),
            tags: Vec::new(),
            locale: default_locale(),
            timezone: default_timezone(),
            cow_clone_from: None,
        }
    }
}

/// `[engine]` (aliased as `[runtime]`) section of `enclave.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineSection {
    pub engine_mode: EngineMode,
    pub driver: BrowserEngine,
    pub interaction_mode: InteractionMode,
    pub migration_policy: MigrationPolicy,
    #[serde(default = "default_ram_limit_mb")]
    pub ram_limit_mb: u64,
    #[serde(default = "default_idle_hibernate_secs")]
    pub idle_hibernate_secs: u64,
    pub pin: bool,
}

impl Default for EngineSection {
    fn default() -> Self {
        Self {
            engine_mode: EngineMode::Full,
            driver: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Headless,
            migration_policy: MigrationPolicy::AllowBestEffort,
            ram_limit_mb: default_ram_limit_mb(),
            idle_hibernate_secs: default_idle_hibernate_secs(),
            pin: false,
        }
    }
}

/// `[network]` isolation and proxy policy section of `enclave.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct NetworkSection {
    pub isolation_level: IsolationLevel,
    pub routing_mode: RoutingMode,
    pub upstream_proxy_ref: Option<String>,
    pub strict_isolation: bool,
    pub shared_asset_cache: bool,
    #[serde(default = "default_true")]
    pub disable_non_proxied_udp: bool,
    pub preflight_check: bool,
    pub allow_domains: Vec<String>,
    pub deny_domains: Vec<String>,
    pub audit_log: AuditLogLevel,
}

impl Default for NetworkSection {
    fn default() -> Self {
        Self {
            isolation_level: IsolationLevel::L1,
            routing_mode: RoutingMode::Direct,
            upstream_proxy_ref: None,
            strict_isolation: false,
            shared_asset_cache: false,
            disable_non_proxied_udp: true,
            preflight_check: false,
            allow_domains: Vec::new(),
            deny_domains: Vec::new(),
            audit_log: AuditLogLevel::Metadata,
        }
    }
}

impl NetworkSection {
    /// Returns whether shared public static asset caching is effectively permitted.
    /// `strict_isolation = true` unconditionally disables shared caching.
    pub const fn effective_shared_asset_cache(&self) -> bool {
        !self.strict_isolation && self.shared_asset_cache
    }
}

/// `[policy]` authority and multi-cursor lock section of `enclave.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicySection {
    pub mode: EnclavePolicyMode,
    pub pause_on_urls: Vec<String>,
    pub pause_on_actions: Vec<String>,
    pub allow_multi_cursor: bool,
    /// Explicit override allowing `allow_multi_cursor` when `network.strict_isolation = true`.
    pub allow_multi_cursor_under_strict_isolation: bool,
    pub vault_slots: BTreeMap<String, String>,
}

impl Default for PolicySection {
    fn default() -> Self {
        Self {
            mode: EnclavePolicyMode::Autonomous,
            pause_on_urls: Vec::new(),
            pause_on_actions: Vec::new(),
            allow_multi_cursor: false,
            allow_multi_cursor_under_strict_isolation: false,
            vault_slots: BTreeMap::new(),
        }
    }
}

/// Declarative task manifest parsed by `sahasra swarm --task tasks.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmTaskFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub swarm: SwarmMeta,
    pub tasks: Vec<SwarmTaskSpec>,
}

impl SwarmTaskFile {
    /// Parses and validates a [`SwarmTaskFile`] from TOML text.
    pub fn from_toml_str(raw: &str) -> Result<Self, SahasraError> {
        let manifest: Self = toml::from_str(raw).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to parse swarm tasks.toml: {err}"))
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Serializes this [`SwarmTaskFile`] to pretty TOML.
    pub fn to_toml_string(&self) -> Result<String, SahasraError> {
        toml::to_string_pretty(self).map_err(|err| {
            SahasraError::InvalidConfig(format!("failed to serialize swarm tasks.toml: {err}"))
        })
    }

    /// Validates manifest schema version, metadata, and per-task uniqueness & constraints.
    pub fn validate(&self) -> Result<(), SahasraError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported schema_version {}; expected {CURRENT_SCHEMA_VERSION}",
                self.schema_version
            )));
        }
        if self.swarm.name.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "swarm.name must not be empty".to_owned(),
            ));
        }
        validate_enclave_name(&self.swarm.default_enclave)?;
        if self.swarm.concurrency == 0 {
            return Err(SahasraError::InvalidConfig(
                "swarm.concurrency must be at least 1".to_owned(),
            ));
        }
        if self.tasks.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "swarm manifest must define at least one task".to_owned(),
            ));
        }

        let mut seen_ids = HashSet::with_capacity(self.tasks.len());
        for task in &self.tasks {
            if task.id.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(
                    "swarm task id must not be empty".to_owned(),
                ));
            }
            if !seen_ids.insert(task.id.as_str()) {
                return Err(SahasraError::InvalidConfig(format!(
                    "duplicate swarm task id `{}`",
                    task.id
                )));
            }
            if task.url.trim().is_empty() {
                return Err(SahasraError::InvalidConfig(format!(
                    "swarm task `{}` must specify a non-empty url",
                    task.id
                )));
            }
            if let Some(enclave) = &task.enclave {
                validate_enclave_name(enclave)?;
            }
        }
        Ok(())
    }
}

/// `[swarm]` metadata section in a [`SwarmTaskFile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SwarmMeta {
    pub name: String,
    pub description: String,
    #[serde(default = "default_enclave_name")]
    pub default_enclave: String,
    #[serde(default = "default_swarm_concurrency")]
    pub concurrency: usize,
    #[serde(alias = "engine")]
    pub engine_mode: EngineMode,
    #[serde(alias = "interaction")]
    pub interaction_mode: InteractionMode,
    pub policy: EnclavePolicyMode,
    pub max_ram_budget_mb: Option<u64>,
    #[serde(default = "default_swarm_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_swarm_retry_max")]
    pub retry_max: u32,
}

impl Default for SwarmMeta {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            default_enclave: default_enclave_name(),
            concurrency: default_swarm_concurrency(),
            engine_mode: EngineMode::Full,
            interaction_mode: InteractionMode::Headless,
            policy: EnclavePolicyMode::Autonomous,
            max_ram_budget_mb: None,
            timeout_secs: default_swarm_timeout_secs(),
            retry_max: default_swarm_retry_max(),
        }
    }
}

/// Single task entry in a [`SwarmTaskFile`] or [`crate::protocol::SwarmRunRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmTaskSpec {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub enclave: Option<String>,
    pub url: String,
    #[serde(default)]
    pub actions: Vec<ActKind>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// Validates that an enclave name is safe for filesystem paths, URLs, and isolation labels.
pub fn validate_enclave_name(name: &str) -> Result<(), SahasraError> {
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

fn validate_vault_ref(field: &str, reference: &str) -> Result<(), SahasraError> {
    if !reference.starts_with("vault://") || reference.len() <= "vault://".len() {
        return Err(SahasraError::InvalidConfig(format!(
            "{field} must be a `vault://...` reference (plaintext secrets are forbidden in TOML)"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn sahasra_paths_layout_and_env_precedence() {
        let custom = PathBuf::from("/var/lib/sahasra-custom");
        let paths = SahasraPaths::from_home(custom.clone());
        assert_eq!(paths.home_dir, custom);
        assert_eq!(paths.socket_path, custom.join("sahasrad.sock"));
        assert_eq!(paths.pid_path, custom.join("sahasrad.pid"));
        assert_eq!(paths.db_path, custom.join("state.db"));
        assert_eq!(paths.config_path, custom.join("config.toml"));
        assert_eq!(paths.license_path, custom.join("license.key"));
        assert_eq!(paths.enclaves_dir, custom.join("enclaves"));
        assert_eq!(paths.enclave_dir("qa"), custom.join("enclaves").join("qa"));
        assert_eq!(
            paths.enclave_profile_dir("qa"),
            custom.join("enclaves").join("qa").join("profile")
        );
        assert_eq!(
            paths.enclave_config_path("qa"),
            custom.join("enclaves").join("qa").join("enclave.toml")
        );

        // SAHASRA_HOME takes precedence over user home
        let resolved_env = SahasraPaths::resolve_from(
            Some(OsStr::new("/opt/sahasra-home")),
            Some(PathBuf::from("/Users/dev")),
        )
        .unwrap();
        assert_eq!(resolved_env.home_dir, PathBuf::from("/opt/sahasra-home"));

        // Blank SAHASRA_HOME falls back to user_home/.sahasra
        let resolved_fallback =
            SahasraPaths::resolve_from(Some(OsStr::new("   ")), Some(PathBuf::from("/Users/dev")))
                .unwrap();
        assert_eq!(
            resolved_fallback.home_dir,
            PathBuf::from("/Users/dev/.sahasra")
        );

        // Missing both returns InvalidConfig
        let err = SahasraPaths::resolve_from(None, None).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
    }

    #[test]
    fn global_config_defaults_and_toml_roundtrip() {
        let cfg = GlobalConfig::default();
        assert_eq!(cfg.schema_version, 1);
        assert_eq!(cfg.max_ram_mb, 2048);
        assert_eq!(cfg.max_concurrent_hands, 8);
        assert_eq!(cfg.chromium_bin, None);
        assert_eq!(cfg.default_enclave, "default");
        assert_eq!(cfg.overflow_mode, OverflowMode::LocalOnly);
        assert!(!cfg.allow_live_desktop_mutations);
        assert!(!cfg.require_rbac);
        cfg.validate().unwrap();

        let encoded = cfg.to_toml_string().unwrap();
        let decoded = GlobalConfig::from_toml_str(&encoded).unwrap();
        assert_eq!(decoded, cfg);

        // Legacy TOML omitting newly added security flags deserializes with false defaults
        let legacy = GlobalConfig::from_toml_str(
            "schema_version = 1\nmax_ram_mb = 1024\nmax_concurrent_hands = 4\ndefault_enclave = \"default\"\noverflow_mode = \"local_only\"\n",
        )
        .unwrap();
        assert!(!legacy.allow_live_desktop_mutations);
        assert!(!legacy.require_rbac);

        // Explicit opt-in security flags roundtrip cleanly
        let opted_in = GlobalConfig::from_toml_str(
            "allow_live_desktop_mutations = true\nrequire_rbac = true\n",
        )
        .unwrap();
        assert!(opted_in.allow_live_desktop_mutations);
        assert!(opted_in.require_rbac);

        // Unknown fields are rejected
        let bad = GlobalConfig::from_toml_str("unknown_key = 123\n");
        assert_eq!(bad.unwrap_err().code(), ErrorCode::InvalidConfig);
    }

    #[test]
    fn enclave_config_roundtrip_and_validation_rules() {
        let cfg = EnclaveConfig::default_for("staging-qa-01");
        cfg.validate().unwrap();
        let toml_text = cfg.to_toml_string().unwrap();
        let parsed = EnclaveConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(parsed, cfg);

        // Empty name rejected
        let empty = EnclaveConfig::default_for("");
        assert_eq!(
            empty.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Path traversal name rejected
        let traversal = EnclaveConfig::default_for("../escape");
        assert_eq!(
            traversal.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // strict_isolation + allow_multi_cursor rejected unless explicitly allowed
        let mut strict_mc = EnclaveConfig::default_for("prod-vault");
        strict_mc.network.strict_isolation = true;
        strict_mc.policy.allow_multi_cursor = true;
        assert_eq!(
            strict_mc.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
        assert!(!strict_mc.network.effective_shared_asset_cache());

        // Explicit override permits strict_isolation + allow_multi_cursor (when not human_only)
        strict_mc.policy.allow_multi_cursor_under_strict_isolation = true;
        strict_mc.validate().unwrap();

        // human_only NEVER allows allow_multi_cursor even with explicit override
        strict_mc.policy.mode = EnclavePolicyMode::HumanOnly;
        assert_eq!(
            strict_mc.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Mismatched engine_mode and driver rejected
        let mut mismatch = EnclaveConfig::default_for("eco-bad");
        mismatch.engine.engine_mode = EngineMode::Eco;
        mismatch.engine.driver = BrowserEngine::Chromium;
        assert_eq!(
            mismatch.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Proxy mode requires vault:// reference (plaintext rejected)
        let mut proxy_bad = EnclaveConfig::default_for("net-test");
        proxy_bad.network.routing_mode = RoutingMode::Proxy;
        proxy_bad.network.upstream_proxy_ref = Some("http://user:pass@proxy:8080".to_owned());
        assert_eq!(
            proxy_bad.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
        proxy_bad.network.upstream_proxy_ref = Some("vault://proxies/corp".to_owned());
        proxy_bad.validate().unwrap();
    }

    #[test]
    fn swarm_task_file_roundtrip_and_validation() {
        let manifest = SwarmTaskFile {
            schema_version: 1,
            swarm: SwarmMeta {
                name: "pricing-scan".to_owned(),
                description: "Compare vendor pricing pages".to_owned(),
                default_enclave: "research".to_owned(),
                concurrency: 4,
                ..SwarmMeta::default()
            },
            tasks: vec![
                SwarmTaskSpec {
                    id: "t1".to_owned(),
                    name: Some("vendor-a".to_owned()),
                    enclave: None,
                    url: "https://vendor-a.example.com".to_owned(),
                    actions: vec![
                        ActKind::WaitMs { ms: 500 },
                        ActKind::Click {
                            handle: "@h1:e3".to_owned(),
                        },
                    ],
                    timeout_secs: Some(60),
                },
                SwarmTaskSpec {
                    id: "t2".to_owned(),
                    name: Some("vendor-b".to_owned()),
                    enclave: Some("staging".to_owned()),
                    url: "https://vendor-b.example.com".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: None,
                },
            ],
        };

        manifest.validate().unwrap();
        let raw = manifest.to_toml_string().unwrap();
        let reparsed = SwarmTaskFile::from_toml_str(&raw).unwrap();
        assert_eq!(reparsed, manifest);

        // Duplicate task IDs rejected
        let mut dup = manifest.clone();
        dup.tasks[1].id = "t1".to_owned();
        assert_eq!(dup.validate().unwrap_err().code(), ErrorCode::InvalidConfig);

        // Empty tasks rejected
        let mut empty_tasks = manifest.clone();
        empty_tasks.tasks.clear();
        assert_eq!(
            empty_tasks.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Zero concurrency rejected
        let mut zero_conc = manifest;
        zero_conc.swarm.concurrency = 0;
        assert_eq!(
            zero_conc.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
    }

    #[test]
    fn enclave_config_runtime_alias_and_extra_invariants() {
        let raw = r#"
schema_version = 1

[enclave]
name = "alias-qa"
cow_clone_from = "base-qa"

[runtime]
engine_mode = "eco"
driver = "obscura"
interaction_mode = "headless"
migration_policy = "forbid"
ram_limit_mb = 256

[network]
isolation_level = "l2"
routing_mode = "direct"

[policy]
mode = "supervised"
pause_on_urls = ["*/billing*"]

[policy.vault_slots]
email = "vault://enclaves/alias-qa/email"
"#;
        let parsed = EnclaveConfig::from_toml_str(raw).unwrap();
        assert_eq!(parsed.enclave.name, "alias-qa");
        assert_eq!(parsed.engine.driver, BrowserEngine::Obscura);

        // Eco + Takeover + Forbid rejected
        let mut eco_takeover = parsed.clone();
        eco_takeover.engine.interaction_mode = InteractionMode::Takeover;
        assert_eq!(
            eco_takeover.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Self cow_clone_from rejected
        let mut self_clone = parsed.clone();
        self_clone.enclave.cow_clone_from = Some("alias-qa".to_owned());
        assert_eq!(
            self_clone.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );

        // Plaintext secret in vault_slots rejected
        let mut plain_slot = parsed;
        plain_slot
            .policy
            .vault_slots
            .insert("password".to_owned(), "hunter2".to_owned());
        assert_eq!(
            plain_slot.validate().unwrap_err().code(),
            ErrorCode::InvalidConfig
        );
    }
}
