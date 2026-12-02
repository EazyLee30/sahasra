//! Secret reference parsing (`vault://<scope>/<key>`), pluggable [`SecretStore`] backends,
//! and leak-safe `{{slot}}` template substitution.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use sahasra_core::{SahasraError, SahasraResult};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::sync::RwLock;
use tracing::debug;

/// URI scheme prefix required for all declarative secret references in Sahasra TOML files.
pub const VAULT_URI_SCHEME: &str = "vault://";

/// Default environment variable prefix used by [`EnvSecretStore`].
pub const DEFAULT_ENV_SECRET_PREFIX: &str = "SAHASRA_SECRET_";

/// Vault scope reserved for per-enclave secrets (`vault://enclaves/<enclave>/<key>`).
pub const ENCLAVES_SECRET_SCOPE: &str = "enclaves";

const MAX_SEGMENT_LEN: usize = 63;

/// Validated `vault://<scope>/<key>` secret reference.
///
/// Supports both flat keys (`vault://proxy/eu`) and hierarchical keys within a scope
/// (`vault://enclaves/staging-qa-01/email`), while rejecting plaintext credentials,
/// empty segments, path traversal (`..`), and control/whitespace characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VaultRef {
    scope: String,
    key: String,
}

impl VaultRef {
    /// Constructs a validated [`VaultRef`] from `scope` and `key`.
    pub fn new(scope: impl Into<String>, key: impl Into<String>) -> SahasraResult<Self> {
        let scope = scope.into();
        let key = key.into();
        validate_segment("vault scope", &scope)?;
        validate_key(&key)?;
        Ok(Self { scope, key })
    }

    /// Parses and validates a `vault://<scope>/<key>` URI string.
    pub fn parse(raw: &str) -> SahasraResult<Self> {
        let Some(rest) = raw.strip_prefix(VAULT_URI_SCHEME) else {
            return Err(SahasraError::InvalidConfig(
                "secret reference must start with `vault://` (plaintext secrets are forbidden)"
                    .to_owned(),
            ));
        };

        let Some((scope, key)) = rest.split_once('/') else {
            return Err(SahasraError::InvalidConfig(
                "vault reference must have the form `vault://<scope>/<key>`".to_owned(),
            ));
        };

        Self::new(scope, key)
    }

    /// Returns the top-level scope/namespace (e.g. `"proxy"`, `"proxies"`, `"enclaves"`).
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Returns the key within the scope (e.g. `"eu"`, `"staging-qa-01/email"`).
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the canonical `vault://<scope>/<key>` URI.
    pub fn uri(&self) -> String {
        format!("{VAULT_URI_SCHEME}{}/{}", self.scope, self.key)
    }

    /// Maps this reference to an uppercase environment variable name under `prefix`.
    ///
    /// Example: `vault://proxy/eu` with prefix `"SAHASRA_SECRET_"` -> `"SAHASRA_SECRET_PROXY_EU"`.
    pub fn env_var_name(&self, prefix: &str) -> String {
        let normalized_prefix = normalize_env_prefix(prefix);
        let scope_part = normalize_env_token(&self.scope);
        let key_part = normalize_env_token(&self.key);
        format!("{normalized_prefix}{scope_part}_{key_part}")
    }
}

impl fmt::Display for VaultRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{VAULT_URI_SCHEME}{}/{}", self.scope, self.key)
    }
}

impl FromStr for VaultRef {
    type Err = SahasraError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for VaultRef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.uri())
    }
}

impl<'de> Deserialize<'de> for VaultRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Pluggable asynchronous secret storage abstraction for `vault://` references.
#[async_trait]
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// Retrieves the secret value for `reference`, or `Ok(None)` if absent.
    async fn get(&self, reference: &VaultRef) -> SahasraResult<Option<String>>;

    /// Stores or overwrites the secret value for `reference`.
    async fn set(&self, reference: &VaultRef, value: &str) -> SahasraResult<()>;

    /// Deletes the secret value for `reference`, returning `true` if one existed.
    async fn delete(&self, reference: &VaultRef) -> SahasraResult<bool>;

    /// Lists sorted key names stored under `scope`.
    async fn list_keys(&self, scope: &str) -> SahasraResult<Vec<String>>;

    /// Resolves the requested secret `keys` scoped to `enclave` under [`ENCLAVES_SECRET_SCOPE`]
    /// (`vault://enclaves/<enclave>/<key>`).
    ///
    /// Returns a deterministic key-to-value map suitable for hydrating Phase 6 Semantic
    /// Multi-Cursor slots (such as `"email"`, `"totp"`, `"password"`, or nested keys like
    /// `"oauth/token"`). Secret values are never interpolated into error messages or logs.
    async fn resolve_enclave_templates(
        &self,
        enclave: &str,
        keys: &[&str],
    ) -> SahasraResult<BTreeMap<String, String>> {
        validate_segment("enclave name", enclave)?;
        let mut resolved = BTreeMap::new();

        for &key in keys {
            validate_key(key)?;
            if resolved.contains_key(key) {
                continue;
            }

            let vault_ref = VaultRef::new(ENCLAVES_SECRET_SCOPE, format!("{enclave}/{key}"))?;
            let Some(value) = self.get(&vault_ref).await? else {
                return Err(SahasraError::VaultError(format!(
                    "missing enclave secret key `{key}` for enclave `{enclave}` (`{vault_ref}`)"
                )));
            };

            debug!(
                enclave = %enclave,
                key = %key,
                vault_ref = %vault_ref,
                "resolved enclave secret template key"
            );
            resolved.insert(key.to_owned(), value);
        }

        Ok(resolved)
    }

    /// Lists sorted, deduplicated secret key names stored for `enclave` under
    /// [`ENCLAVES_SECRET_SCOPE`], stripped of the `<enclave>/` prefix.
    ///
    /// Returns metadata key names only — never secret values.
    async fn list_enclave_secret_keys(&self, enclave: &str) -> SahasraResult<Vec<String>> {
        validate_segment("enclave name", enclave)?;
        let enclave_prefix = format!("{enclave}/");
        let mut keys = BTreeSet::new();

        for key in self.list_keys(ENCLAVES_SECRET_SCOPE).await? {
            if let Some(stripped) = key.strip_prefix(&enclave_prefix)
                && !stripped.is_empty()
            {
                keys.insert(stripped.to_owned());
            }
        }

        Ok(keys.into_iter().collect())
    }
}

/// Thread-safe in-memory [`SecretStore`] that redacts secret values in [`fmt::Debug`].
#[derive(Default)]
pub struct MemorySecretStore {
    entries: RwLock<BTreeMap<VaultRef, String>>,
}

impl MemorySecretStore {
    /// Creates an empty [`MemorySecretStore`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut dbg = f.debug_struct("MemorySecretStore");
        if let Ok(guard) = self.entries.try_read() {
            let keys: Vec<String> = guard.keys().map(ToString::to_string).collect();
            dbg.field("count", &guard.len())
                .field("keys", &keys)
                .field("values", &"<redacted>");
        } else {
            dbg.field("entries", &"<locked>");
        }
        dbg.finish()
    }
}

#[async_trait]
impl SecretStore for MemorySecretStore {
    async fn get(&self, reference: &VaultRef) -> SahasraResult<Option<String>> {
        Ok(self.entries.read().await.get(reference).cloned())
    }

    async fn set(&self, reference: &VaultRef, value: &str) -> SahasraResult<()> {
        self.entries
            .write()
            .await
            .insert(reference.clone(), value.to_owned());
        Ok(())
    }

    async fn delete(&self, reference: &VaultRef) -> SahasraResult<bool> {
        Ok(self.entries.write().await.remove(reference).is_some())
    }

    async fn list_keys(&self, scope: &str) -> SahasraResult<Vec<String>> {
        validate_segment("vault scope", scope)?;
        let guard = self.entries.read().await;
        let keys = guard
            .keys()
            .filter(|entry| entry.scope() == scope)
            .map(|entry| entry.key().to_owned())
            .collect();
        Ok(keys)
    }
}

#[derive(Clone)]
enum EnvSource {
    ProcessEnv,
    Static(BTreeMap<String, String>),
}

/// Read-only [`SecretStore`] backed by environment variables.
///
/// Maps `vault://<scope>/<key>` to `<PREFIX><SCOPE>_<KEY>`, e.g.:
/// `vault://proxy/eu` -> `SAHASRA_SECRET_PROXY_EU`.
#[derive(Clone)]
pub struct EnvSecretStore {
    prefix: String,
    source: EnvSource,
}

impl Default for EnvSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvSecretStore {
    /// Creates an [`EnvSecretStore`] reading live process environment variables
    /// with the default [`DEFAULT_ENV_SECRET_PREFIX`] (`"SAHASRA_SECRET_"`).
    pub fn new() -> Self {
        Self::with_prefix(DEFAULT_ENV_SECRET_PREFIX)
    }

    /// Creates an [`EnvSecretStore`] reading live process environment variables
    /// with a custom prefix (automatically normalized to uppercase with trailing `_`).
    pub fn with_prefix(prefix: impl AsRef<str>) -> Self {
        Self {
            prefix: normalize_env_prefix(prefix.as_ref()),
            source: EnvSource::ProcessEnv,
        }
    }

    /// Creates an [`EnvSecretStore`] backed by an immutable key/value snapshot
    /// (ideal for deterministic unit tests and injected container environments).
    pub fn from_map(entries: BTreeMap<String, String>) -> Self {
        Self::with_prefix_and_map(DEFAULT_ENV_SECRET_PREFIX, entries)
    }

    /// Creates an [`EnvSecretStore`] backed by a custom prefix and immutable map.
    pub fn with_prefix_and_map(prefix: impl AsRef<str>, entries: BTreeMap<String, String>) -> Self {
        Self {
            prefix: normalize_env_prefix(prefix.as_ref()),
            source: EnvSource::Static(entries),
        }
    }

    /// Returns the normalized environment variable prefix used by this store.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Returns the exact environment variable name queried for `reference`.
    pub fn env_var_for(&self, reference: &VaultRef) -> String {
        reference.env_var_name(&self.prefix)
    }

    fn list_keys_with_prefix(&self, var_prefix: &str) -> Vec<String> {
        let mut keys = BTreeSet::new();

        match &self.source {
            EnvSource::ProcessEnv => {
                for (name, _) in std::env::vars_os() {
                    if let Some(name) = name.to_str()
                        && let Some(rest) = name.strip_prefix(var_prefix)
                        && !rest.is_empty()
                    {
                        keys.insert(rest.to_ascii_lowercase());
                    }
                }
            }
            EnvSource::Static(map) => {
                for name in map.keys() {
                    if let Some(rest) = name.strip_prefix(var_prefix)
                        && !rest.is_empty()
                    {
                        keys.insert(rest.to_ascii_lowercase());
                    }
                }
            }
        }

        keys.into_iter().collect()
    }
}

impl fmt::Debug for EnvSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut dbg = f.debug_struct("EnvSecretStore");
        dbg.field("prefix", &self.prefix);
        match &self.source {
            EnvSource::ProcessEnv => {
                dbg.field("source", &"process_env");
            }
            EnvSource::Static(map) => {
                let keys: Vec<&str> = map.keys().map(String::as_str).collect();
                dbg.field("source", &"static_map")
                    .field("count", &map.len())
                    .field("keys", &keys)
                    .field("values", &"<redacted>");
            }
        }
        dbg.finish()
    }
}

#[async_trait]
impl SecretStore for EnvSecretStore {
    async fn get(&self, reference: &VaultRef) -> SahasraResult<Option<String>> {
        let var_name = self.env_var_for(reference);
        match &self.source {
            EnvSource::ProcessEnv => match std::env::var(&var_name) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(std::env::VarError::NotUnicode(_)) => Err(SahasraError::VaultError(format!(
                    "environment secret `{var_name}` for `{reference}` is not valid UTF-8"
                ))),
            },
            EnvSource::Static(map) => Ok(map.get(&var_name).cloned()),
        }
    }

    async fn set(&self, reference: &VaultRef, _value: &str) -> SahasraResult<()> {
        Err(SahasraError::VaultError(format!(
            "EnvSecretStore is read-only and cannot set `{reference}`"
        )))
    }

    async fn delete(&self, reference: &VaultRef) -> SahasraResult<bool> {
        Err(SahasraError::VaultError(format!(
            "EnvSecretStore is read-only and cannot delete `{reference}`"
        )))
    }

    async fn list_keys(&self, scope: &str) -> SahasraResult<Vec<String>> {
        validate_segment("vault scope", scope)?;
        let scope_prefix = format!("{}{}_", self.prefix, normalize_env_token(scope));
        Ok(self.list_keys_with_prefix(&scope_prefix))
    }

    async fn list_enclave_secret_keys(&self, enclave: &str) -> SahasraResult<Vec<String>> {
        validate_segment("enclave name", enclave)?;
        let enclave_prefix = format!(
            "{}{}_{}_",
            self.prefix,
            normalize_env_token(ENCLAVES_SECRET_SCOPE),
            normalize_env_token(enclave)
        );
        Ok(self.list_keys_with_prefix(&enclave_prefix))
    }
}

#[derive(Debug, Clone)]
struct SecretLayer {
    store: Arc<dyn SecretStore>,
    writable: bool,
}

/// Composite [`SecretStore`] combining multiple backends in priority order.
///
/// Reads (`get`) traverse layers in insertion order and return the first match,
/// allowing read-only environment overrides (e.g. [`EnvSecretStore`]) to take
/// precedence over a writable backing store (e.g. [`MemorySecretStore`]).
#[derive(Debug, Clone, Default)]
pub struct LayeredSecretStore {
    layers: Vec<SecretLayer>,
}

impl LayeredSecretStore {
    /// Creates an empty [`LayeredSecretStore`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a read-only backend layer (consulted on `get` and `list_keys`, skipped on `set`/`delete`).
    pub fn with_read_only(mut self, store: Arc<dyn SecretStore>) -> Self {
        self.layers.push(SecretLayer {
            store,
            writable: false,
        });
        self
    }

    /// Appends a read/write backend layer.
    pub fn with_writable(mut self, store: Arc<dyn SecretStore>) -> Self {
        self.layers.push(SecretLayer {
            store,
            writable: true,
        });
        self
    }

    /// Convenience constructor stacking a read-only [`EnvSecretStore`] override
    /// ahead of a writable [`MemorySecretStore`].
    pub fn env_over_memory(env: EnvSecretStore, memory: MemorySecretStore) -> Self {
        Self::new()
            .with_read_only(Arc::new(env))
            .with_writable(Arc::new(memory))
    }

    /// Returns the number of configured backend layers.
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// Returns `true` if no backend layers are configured.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
}

#[async_trait]
impl SecretStore for LayeredSecretStore {
    async fn get(&self, reference: &VaultRef) -> SahasraResult<Option<String>> {
        for layer in &self.layers {
            if let Some(value) = layer.store.get(reference).await? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    async fn set(&self, reference: &VaultRef, value: &str) -> SahasraResult<()> {
        let Some(target) = self.layers.iter().find(|layer| layer.writable) else {
            return Err(SahasraError::VaultError(format!(
                "LayeredSecretStore has no writable backend for `{reference}`"
            )));
        };

        target.store.set(reference, value).await
    }

    async fn delete(&self, reference: &VaultRef) -> SahasraResult<bool> {
        let mut had_writable = false;
        let mut deleted_any = false;

        for layer in &self.layers {
            if layer.writable {
                had_writable = true;
                if layer.store.delete(reference).await? {
                    deleted_any = true;
                }
            }
        }

        if !had_writable {
            return Err(SahasraError::VaultError(format!(
                "LayeredSecretStore has no writable backend to delete `{reference}`"
            )));
        }

        Ok(deleted_any)
    }

    async fn list_keys(&self, scope: &str) -> SahasraResult<Vec<String>> {
        validate_segment("vault scope", scope)?;
        let mut merged = BTreeSet::new();
        for layer in &self.layers {
            for key in layer.store.list_keys(scope).await? {
                merged.insert(key);
            }
        }
        Ok(merged.into_iter().collect())
    }

    async fn list_enclave_secret_keys(&self, enclave: &str) -> SahasraResult<Vec<String>> {
        validate_segment("enclave name", enclave)?;
        let mut merged = BTreeSet::new();
        for layer in &self.layers {
            for key in layer.store.list_enclave_secret_keys(enclave).await? {
                merged.insert(key);
            }
        }
        Ok(merged.into_iter().collect())
    }
}

/// Resolves `{{slot}}` placeholders in `template` using `vault_slots` mappings
/// (e.g. `EnclaveConfig.policy.vault_slots`) backed by `store`.
///
/// Secret values are never interpolated into error messages or logs, and resolved
/// values are appended verbatim without recursive re-expansion.
pub async fn resolve_template_slots<S: SecretStore + ?Sized>(
    template: &str,
    vault_slots: &BTreeMap<String, String>,
    store: &S,
) -> SahasraResult<String> {
    let mut output = String::with_capacity(template.len());
    let mut cache: HashMap<&str, String> = HashMap::new();
    let mut rest = template;

    while let Some(open_idx) = rest.find("{{") {
        output.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 2..];

        let Some(close_idx) = after_open.find("}}") else {
            return Err(SahasraError::InvalidConfig(
                "unclosed `{{` template slot placeholder".to_owned(),
            ));
        };

        let raw_slot = &after_open[..close_idx];
        let slot_name = raw_slot.trim();
        if slot_name.is_empty() || slot_name.contains('{') || slot_name.contains('}') {
            return Err(SahasraError::InvalidConfig(
                "invalid template slot placeholder syntax".to_owned(),
            ));
        }

        if let Some(cached) = cache.get(slot_name) {
            output.push_str(cached);
        } else {
            let Some(raw_ref) = vault_slots.get(slot_name) else {
                return Err(SahasraError::VaultError(format!(
                    "unknown vault template slot `{{{{{slot_name}}}}}`"
                )));
            };

            let vault_ref = VaultRef::parse(raw_ref)?;
            let Some(secret_value) = store.get(&vault_ref).await? else {
                return Err(SahasraError::VaultError(format!(
                    "missing secret for vault slot `{slot_name}` (`{vault_ref}`)"
                )));
            };

            debug!(slot = %slot_name, vault_ref = %vault_ref, "resolved vault template slot");
            output.push_str(&secret_value);
            cache.insert(slot_name, secret_value);
        }

        rest = &after_open[close_idx + 2..];
    }

    output.push_str(rest);
    Ok(output)
}

fn validate_key(key: &str) -> SahasraResult<()> {
    if key.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "vault key must not be empty".to_owned(),
        ));
    }

    for segment in key.split('/') {
        validate_segment("vault key segment", segment)?;
    }

    Ok(())
}

fn validate_segment(label: &str, segment: &str) -> SahasraResult<()> {
    if segment.is_empty() || segment.len() > MAX_SEGMENT_LEN {
        return Err(SahasraError::InvalidConfig(format!(
            "{label} must be 1..={MAX_SEGMENT_LEN} characters"
        )));
    }

    let mut bytes = segment.bytes();
    let Some(first) = bytes.next() else {
        return Err(SahasraError::InvalidConfig(format!(
            "{label} must not be empty"
        )));
    };

    if !first.is_ascii_alphanumeric()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SahasraError::InvalidConfig(format!(
            "{label} `{segment}` must start with an ASCII alphanumeric character and contain only ASCII alphanumeric, `-`, or `_`"
        )));
    }

    Ok(())
}

fn normalize_env_prefix(prefix: &str) -> String {
    let mut normalized = normalize_env_token(prefix);
    if !normalized.is_empty() && !normalized.ends_with('_') {
        normalized.push('_');
    }
    normalized
}

fn normalize_env_token(raw: &str) -> String {
    raw.chars()
        .map(|ch| match ch {
            '-' | '/' => '_',
            other => other.to_ascii_uppercase(),
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use sahasra_core::ErrorCode;

    use super::*;

    #[test]
    fn vault_ref_parses_valid_and_rejects_invalid_references() {
        let simple = VaultRef::parse("vault://proxy/eu").unwrap();
        assert_eq!(simple.scope(), "proxy");
        assert_eq!(simple.key(), "eu");
        assert_eq!(simple.to_string(), "vault://proxy/eu");
        assert_eq!(
            simple.env_var_name(DEFAULT_ENV_SECRET_PREFIX),
            "SAHASRA_SECRET_PROXY_EU"
        );

        let nested = VaultRef::parse("vault://enclaves/staging-qa-01/email").unwrap();
        assert_eq!(nested.scope(), "enclaves");
        assert_eq!(nested.key(), "staging-qa-01/email");
        assert_eq!(
            nested.env_var_name(DEFAULT_ENV_SECRET_PREFIX),
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_01_EMAIL"
        );

        // JSON serde roundtrip
        let json = serde_json::to_string(&nested).unwrap();
        assert_eq!(json, "\"vault://enclaves/staging-qa-01/email\"");
        let parsed: VaultRef = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, nested);

        let invalid_cases = [
            "",
            "hunter2",
            "http://user:pass@proxy:8080",
            "vault://",
            "vault://proxy",
            "vault://proxy/",
            "vault:///eu",
            "vault://proxy//eu",
            "vault://enclaves/qa/",
            "vault://../proxy",
            "vault://proxy/../secret",
            "vault://-bad/key",
            "vault://proxy/-bad",
            "vault://proxy/has space",
            "vault://proxy/eu?x=1",
            "vault://proxy/eu#frag",
        ];

        for bad in invalid_cases {
            let err = VaultRef::parse(bad).unwrap_err();
            assert_eq!(
                err.code(),
                ErrorCode::InvalidConfig,
                "expected InvalidConfig for `{bad}`"
            );
        }
    }

    #[tokio::test]
    async fn memory_secret_store_crud_and_debug_redaction() {
        let store = MemorySecretStore::new();
        let eu = VaultRef::parse("vault://proxy/eu").unwrap();
        let us = VaultRef::parse("vault://proxy/us").unwrap();
        let email = VaultRef::parse("vault://enclaves/qa/email").unwrap();

        assert_eq!(store.get(&eu).await.unwrap(), None);

        store
            .set(&eu, "socks5://user:top-secret-pw@eu.proxy:1080")
            .await
            .unwrap();
        store
            .set(&us, "socks5://user:other-secret@us.proxy:1080")
            .await
            .unwrap();
        store.set(&email, "qa-bot@example.com").await.unwrap();

        assert_eq!(
            store.get(&eu).await.unwrap().as_deref(),
            Some("socks5://user:top-secret-pw@eu.proxy:1080")
        );
        assert_eq!(
            store.list_keys("proxy").await.unwrap(),
            vec!["eu".to_owned(), "us".to_owned()]
        );
        assert_eq!(
            store.list_keys("enclaves").await.unwrap(),
            vec!["qa/email".to_owned()]
        );

        // Verify Debug output NEVER leaks plaintext secret values
        let debug_text = format!("{store:?}");
        assert!(!debug_text.contains("top-secret-pw"));
        assert!(!debug_text.contains("other-secret"));
        assert!(!debug_text.contains("qa-bot@example.com"));
        assert!(debug_text.contains("<redacted>"));
        assert!(debug_text.contains("vault://proxy/eu"));

        assert!(store.delete(&eu).await.unwrap());
        assert!(!store.delete(&eu).await.unwrap());
        assert_eq!(store.get(&eu).await.unwrap(), None);
        assert_eq!(
            store.list_keys("proxy").await.unwrap(),
            vec!["us".to_owned()]
        );
    }

    #[tokio::test]
    async fn env_secret_store_maps_refs_lists_keys_and_forbids_writes() {
        let mut entries = BTreeMap::new();
        entries.insert(
            "SAHASRA_SECRET_PROXY_EU".to_owned(),
            "socks5://eu:env-secret@proxy:1080".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_PROXY_AP_EAST".to_owned(),
            "socks5://ap:env-secret-2@proxy:1080".to_owned(),
        );
        entries.insert("UNRELATED_ENV".to_owned(), "ignored".to_owned());

        let env_store = EnvSecretStore::from_map(entries);
        let eu = VaultRef::parse("vault://proxy/eu").unwrap();
        let missing = VaultRef::parse("vault://proxy/missing").unwrap();

        assert_eq!(env_store.env_var_for(&eu), "SAHASRA_SECRET_PROXY_EU");
        assert_eq!(
            env_store.get(&eu).await.unwrap().as_deref(),
            Some("socks5://eu:env-secret@proxy:1080")
        );
        assert_eq!(env_store.get(&missing).await.unwrap(), None);
        assert_eq!(
            env_store.list_keys("proxy").await.unwrap(),
            vec!["ap_east".to_owned(), "eu".to_owned()]
        );

        // Debug redacts values
        let dbg = format!("{env_store:?}");
        assert!(!dbg.contains("env-secret"));
        assert!(dbg.contains("<redacted>"));

        // Read-only writes/deletes return VaultError without echoing value
        let set_err = env_store.set(&eu, "new-super-secret").await.unwrap_err();
        assert_eq!(set_err.code(), ErrorCode::VaultError);
        assert!(!set_err.to_string().contains("new-super-secret"));

        let del_err = env_store.delete(&eu).await.unwrap_err();
        assert_eq!(del_err.code(), ErrorCode::VaultError);

        // Live process env store safely returns None for an absent key
        let live_env = EnvSecretStore::new();
        let absent = VaultRef::parse("vault://proxy/definitely_absent_key_99999").unwrap();
        assert_eq!(live_env.get(&absent).await.unwrap(), None);
    }

    #[tokio::test]
    async fn layered_secret_store_prioritizes_env_and_routes_writes_to_memory() {
        let mut env_map = BTreeMap::new();
        env_map.insert(
            "SAHASRA_SECRET_PROXY_EU".to_owned(),
            "socks5://env-override@eu:1080".to_owned(),
        );
        let env = EnvSecretStore::from_map(env_map);
        let mem = MemorySecretStore::new();

        let eu = VaultRef::parse("vault://proxy/eu").unwrap();
        let us = VaultRef::parse("vault://proxy/us").unwrap();
        mem.set(&eu, "socks5://mem-fallback@eu:1080").await.unwrap();

        let layered = LayeredSecretStore::env_over_memory(env, mem);
        assert_eq!(layered.len(), 2);
        assert!(!layered.is_empty());

        // Env overrides memory for proxy/eu
        assert_eq!(
            layered.get(&eu).await.unwrap().as_deref(),
            Some("socks5://env-override@eu:1080")
        );

        // Writes route to writable memory backend
        layered.set(&us, "socks5://mem-us@us:1080").await.unwrap();
        assert_eq!(
            layered.get(&us).await.unwrap().as_deref(),
            Some("socks5://mem-us@us:1080")
        );

        // list_keys merges & deduplicates across all layers
        assert_eq!(
            layered.list_keys("proxy").await.unwrap(),
            vec!["eu".to_owned(), "us".to_owned()]
        );

        // Deleting removes from writable layer
        assert!(layered.delete(&us).await.unwrap());
        assert_eq!(layered.get(&us).await.unwrap(), None);

        // Read-only layered store rejects set/delete cleanly
        let ro_only = LayeredSecretStore::new().with_read_only(Arc::new(EnvSecretStore::new()));
        assert_eq!(
            ro_only.set(&us, "secret").await.unwrap_err().code(),
            ErrorCode::VaultError
        );
        assert_eq!(
            ro_only.delete(&us).await.unwrap_err().code(),
            ErrorCode::VaultError
        );
    }

    #[tokio::test]
    async fn resolve_template_slots_substitutes_safely_without_leaking_values() {
        let store = MemorySecretStore::new();
        store
            .set(
                &VaultRef::parse("vault://enclaves/qa/email").unwrap(),
                "alice@example.com",
            )
            .await
            .unwrap();
        store
            .set(
                &VaultRef::parse("vault://enclaves/qa/token").unwrap(),
                "tok-{{do_not_expand}}",
            )
            .await
            .unwrap();

        let mut slots = BTreeMap::new();
        slots.insert("email".to_owned(), "vault://enclaves/qa/email".to_owned());
        slots.insert("token".to_owned(), "vault://enclaves/qa/token".to_owned());
        slots.insert(
            "missing".to_owned(),
            "vault://enclaves/qa/missing".to_owned(),
        );

        // Resolves multiple and repeated slots without recursively expanding secret values
        let rendered = resolve_template_slots(
            "login={{email}}&token={{ token }}&repeat={{email}}",
            &slots,
            &store,
        )
        .await
        .unwrap();
        assert_eq!(
            rendered,
            "login=alice@example.com&token=tok-{{do_not_expand}}&repeat=alice@example.com"
        );

        // Missing slot error mentions slot name and URI, never secret values
        let missing_err = resolve_template_slots("{{email}}:{{missing}}", &slots, &store)
            .await
            .unwrap_err();
        assert_eq!(missing_err.code(), ErrorCode::VaultError);
        assert!(missing_err.to_string().contains("missing"));
        assert!(
            missing_err
                .to_string()
                .contains("vault://enclaves/qa/missing")
        );
        assert!(!missing_err.to_string().contains("alice@example.com"));

        // Unknown slot rejected
        let unknown_err = resolve_template_slots("{{unknown_slot}}", &slots, &store)
            .await
            .unwrap_err();
        assert_eq!(unknown_err.code(), ErrorCode::VaultError);

        // Unclosed placeholder rejected without leaking resolved prefix
        let unclosed_err = resolve_template_slots("{{email}}-{{oops", &slots, &store)
            .await
            .unwrap_err();
        assert_eq!(unclosed_err.code(), ErrorCode::InvalidConfig);
        assert!(!unclosed_err.to_string().contains("alice@example.com"));

        // Plaintext and JSON braces without `{{` pass through untouched
        let plain = resolve_template_slots(r#"{"ok":true,"n":1}"#, &slots, &store)
            .await
            .unwrap();
        assert_eq!(plain, r#"{"ok":true,"n":1}"#);

        // Empty or nested slot syntax rejected
        for bad_tpl in ["{{}}", "{{   }}", "{{a{{b}}}}"] {
            let err = resolve_template_slots(bad_tpl, &slots, &store)
                .await
                .unwrap_err();
            assert_eq!(err.code(), ErrorCode::InvalidConfig);
        }

        // Plaintext value accidentally placed in vault_slots is rejected without leaking it
        let mut bad_slots = BTreeMap::new();
        bad_slots.insert("pw".to_owned(), "super-plain-password-123".to_owned());
        let plain_err = resolve_template_slots("{{pw}}", &bad_slots, &store)
            .await
            .unwrap_err();
        assert_eq!(plain_err.code(), ErrorCode::InvalidConfig);
        assert!(!plain_err.to_string().contains("super-plain-password-123"));

        // Works dynamically through `&dyn SecretStore` and `LayeredSecretStore`
        let mut env_entries = BTreeMap::new();
        env_entries.insert(
            "CUSTOM_ENCLAVES_QA_EMAIL".to_owned(),
            "override@example.com".to_owned(),
        );
        let custom_env = EnvSecretStore::with_prefix_and_map("custom", env_entries);
        assert_eq!(custom_env.prefix(), "CUSTOM_");

        let layered = LayeredSecretStore::env_over_memory(custom_env, store);
        let dyn_store: &dyn SecretStore = &layered;
        let overridden = resolve_template_slots("{{email}}", &slots, dyn_store)
            .await
            .unwrap();
        assert_eq!(overridden, "override@example.com");
    }

    #[tokio::test]
    async fn memory_store_enclave_templates_and_strict_isolation() {
        let store = MemorySecretStore::new();
        let entries = [
            ("vault://enclaves/qa/email", "qa-user@example.com"),
            ("vault://enclaves/qa/totp", "654321"),
            ("vault://enclaves/qa/password", "qa-super-secret-pass"),
            ("vault://enclaves/qa/oauth/token", "oauth-bearer-val"),
            ("vault://enclaves/qa-2/email", "qa2-user@example.com"),
            ("vault://enclaves/qa_extra/email", "qa-extra@example.com"),
            ("vault://enclaves/beta/beta_only", "beta-secret-val"),
            ("vault://proxy/qa/email", "proxy-not-enclave-secret"),
        ];
        for (raw_ref, value) in entries {
            store
                .set(&VaultRef::parse(raw_ref).unwrap(), value)
                .await
                .unwrap();
        }

        // Strict isolation: qa-2, qa_extra, beta, and proxy scope MUST NOT bleed into qa.
        let qa_keys = store.list_enclave_secret_keys("qa").await.unwrap();
        assert_eq!(
            qa_keys,
            vec![
                "email".to_owned(),
                "oauth/token".to_owned(),
                "password".to_owned(),
                "totp".to_owned(),
            ]
        );
        for secret_val in entries.iter().map(|(_, v)| *v) {
            assert!(!qa_keys.iter().any(|k| k.contains(secret_val)));
        }

        assert!(
            store
                .list_enclave_secret_keys("empty-enclave")
                .await
                .unwrap()
                .is_empty()
        );

        // Resolve semantic slots, nested keys, and duplicate key requests.
        let resolved = store
            .resolve_enclave_templates("qa", &["email", "totp", "password", "oauth/token", "email"])
            .await
            .unwrap();
        assert_eq!(resolved.len(), 4);
        assert_eq!(
            resolved.get("email").map(String::as_str),
            Some("qa-user@example.com")
        );
        assert_eq!(resolved.get("totp").map(String::as_str), Some("654321"));
        assert_eq!(
            resolved.get("password").map(String::as_str),
            Some("qa-super-secret-pass")
        );
        assert_eq!(
            resolved.get("oauth/token").map(String::as_str),
            Some("oauth-bearer-val")
        );

        // Empty keys slice returns an empty map for a valid enclave.
        assert!(
            store
                .resolve_enclave_templates("qa", &[])
                .await
                .unwrap()
                .is_empty()
        );

        // Cross-enclave lookup fails cleanly.
        let err = store
            .resolve_enclave_templates("qa", &["beta_only"])
            .await
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::VaultError);
        assert!(!err.to_string().contains("beta-secret-val"));
    }

    #[tokio::test]
    async fn env_store_enclave_templates_and_key_listing() {
        let mut entries = BTreeMap::new();
        entries.insert(
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_01_EMAIL".to_owned(),
            "staging01@example.com".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_01_TOTP".to_owned(),
            "112233".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_01_OAUTH_TOKEN".to_owned(),
            "env-oauth-secret".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_01_".to_owned(),
            "empty-suffix-ignored".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_ENCLAVES_STAGING_QA_02_EMAIL".to_owned(),
            "staging02@example.com".to_owned(),
        );
        entries.insert(
            "SAHASRA_SECRET_PROXY_EU".to_owned(),
            "proxy-secret".to_owned(),
        );

        let env_store = EnvSecretStore::from_map(entries);
        let keys = env_store
            .list_enclave_secret_keys("staging-qa-01")
            .await
            .unwrap();
        assert_eq!(
            keys,
            vec![
                "email".to_owned(),
                "oauth_token".to_owned(),
                "totp".to_owned(),
            ]
        );
        for forbidden in [
            "staging01@example.com",
            "112233",
            "env-oauth-secret",
            "staging02@example.com",
        ] {
            assert!(!keys.iter().any(|k| k.contains(forbidden)));
        }

        let resolved = env_store
            .resolve_enclave_templates("staging-qa-01", &["email", "totp", "oauth/token"])
            .await
            .unwrap();
        assert_eq!(
            resolved.get("email").map(String::as_str),
            Some("staging01@example.com")
        );
        assert_eq!(resolved.get("totp").map(String::as_str), Some("112233"));
        assert_eq!(
            resolved.get("oauth/token").map(String::as_str),
            Some("env-oauth-secret")
        );

        // Custom prefix also strips properly.
        let mut custom_entries = BTreeMap::new();
        custom_entries.insert(
            "CUSTOM_ENCLAVES_ALPHA_PASSWORD".to_owned(),
            "custom-env-pw".to_owned(),
        );
        let custom_env = EnvSecretStore::with_prefix_and_map("custom", custom_entries);
        assert_eq!(
            custom_env.list_enclave_secret_keys("alpha").await.unwrap(),
            vec!["password".to_owned()]
        );

        // Live process env store returns cleanly for an absent synthetic enclave.
        let live_env = EnvSecretStore::new();
        assert!(
            live_env
                .list_enclave_secret_keys("definitely-unused-enclave-99999")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn layered_and_dyn_secret_store_enclave_templates_and_keys() {
        let mut env_entries = BTreeMap::new();
        env_entries.insert(
            "SAHASRA_SECRET_ENCLAVES_ALPHA_EMAIL".to_owned(),
            "env-alpha@example.com".to_owned(),
        );
        env_entries.insert(
            "SAHASRA_SECRET_ENCLAVES_ALPHA_API_KEY".to_owned(),
            "env-alpha-api-key".to_owned(),
        );
        env_entries.insert(
            "SAHASRA_SECRET_ENCLAVES_BETA_EMAIL".to_owned(),
            "env-beta@example.com".to_owned(),
        );
        let env = EnvSecretStore::from_map(env_entries);

        let mem = MemorySecretStore::new();
        mem.set(
            &VaultRef::parse("vault://enclaves/alpha/email").unwrap(),
            "mem-alpha-fallback@example.com",
        )
        .await
        .unwrap();
        mem.set(
            &VaultRef::parse("vault://enclaves/alpha/totp").unwrap(),
            "987654",
        )
        .await
        .unwrap();
        mem.set(
            &VaultRef::parse("vault://enclaves/alpha/password").unwrap(),
            "mem-alpha-pw",
        )
        .await
        .unwrap();
        mem.set(
            &VaultRef::parse("vault://enclaves/beta/totp").unwrap(),
            "000111",
        )
        .await
        .unwrap();

        let layered = LayeredSecretStore::env_over_memory(env, mem);

        // Verify via both `&dyn SecretStore` and `Arc<dyn SecretStore>`.
        let dyn_ref: &dyn SecretStore = &layered;
        let merged_keys = dyn_ref.list_enclave_secret_keys("alpha").await.unwrap();
        assert_eq!(
            merged_keys,
            vec![
                "api_key".to_owned(),
                "email".to_owned(),
                "password".to_owned(),
                "totp".to_owned(),
            ]
        );
        for secret in [
            "env-alpha@example.com",
            "env-alpha-api-key",
            "mem-alpha-fallback@example.com",
            "987654",
            "mem-alpha-pw",
            "env-beta@example.com",
            "000111",
        ] {
            assert!(!merged_keys.iter().any(|k| k.contains(secret)));
        }

        let dyn_arc: Arc<dyn SecretStore> = Arc::new(layered);
        let resolved = dyn_arc
            .resolve_enclave_templates("alpha", &["email", "totp", "password", "api_key"])
            .await
            .unwrap();
        assert_eq!(
            resolved.get("email").map(String::as_str),
            Some("env-alpha@example.com")
        );
        assert_eq!(resolved.get("totp").map(String::as_str), Some("987654"));
        assert_eq!(
            resolved.get("password").map(String::as_str),
            Some("mem-alpha-pw")
        );
        assert_eq!(
            resolved.get("api_key").map(String::as_str),
            Some("env-alpha-api-key")
        );
    }

    #[tokio::test]
    async fn enclave_secret_apis_reject_missing_and_invalid_without_leaking_values() {
        let canary_email = "canary-email-secret-998877";
        let canary_pw = "canary-pw-secret-445566";

        let mem = MemorySecretStore::new();
        mem.set(
            &VaultRef::parse("vault://enclaves/qa/email").unwrap(),
            canary_email,
        )
        .await
        .unwrap();

        let mut env_entries = BTreeMap::new();
        env_entries.insert(
            "SAHASRA_SECRET_ENCLAVES_QA_PASSWORD".to_owned(),
            canary_pw.to_owned(),
        );
        let env = EnvSecretStore::from_map(env_entries);
        let layered = LayeredSecretStore::env_over_memory(env.clone(), mem);

        // Missing key error mentions metadata only, never already-resolved secret values.
        let missing_err = layered
            .resolve_enclave_templates("qa", &["email", "password", "missing_slot"])
            .await
            .unwrap_err();
        assert_eq!(missing_err.code(), ErrorCode::VaultError);
        let missing_msg = missing_err.to_string();
        assert!(missing_msg.contains("missing_slot"));
        assert!(missing_msg.contains("qa"));
        assert!(missing_msg.contains("vault://enclaves/qa/missing_slot"));
        assert!(!missing_msg.contains(canary_email));
        assert!(!missing_msg.contains(canary_pw));

        // Invalid key after resolved key fails with InvalidConfig and never leaks values.
        let bad_key_err = layered
            .resolve_enclave_templates("qa", &["email", "../escape"])
            .await
            .unwrap_err();
        assert_eq!(bad_key_err.code(), ErrorCode::InvalidConfig);
        assert!(!bad_key_err.to_string().contains(canary_email));
        assert!(!bad_key_err.to_string().contains(canary_pw));

        // Invalid enclave names rejected on both APIs (even with empty keys slice).
        for bad_enclave in ["", "../other", "qa/sub", "-bad", "has space"] {
            for store in [&layered as &dyn SecretStore, &env as &dyn SecretStore] {
                assert_eq!(
                    store
                        .resolve_enclave_templates(bad_enclave, &[])
                        .await
                        .unwrap_err()
                        .code(),
                    ErrorCode::InvalidConfig
                );
                assert_eq!(
                    store
                        .list_enclave_secret_keys(bad_enclave)
                        .await
                        .unwrap_err()
                        .code(),
                    ErrorCode::InvalidConfig
                );
            }
        }

        // Invalid key names rejected with InvalidConfig.
        for bad_key in [
            "",
            "..",
            "../secret",
            "a/../b",
            "email/",
            "/email",
            "a//b",
            "-bad",
            "has space",
        ] {
            assert_eq!(
                layered
                    .resolve_enclave_templates("qa", &[bad_key])
                    .await
                    .unwrap_err()
                    .code(),
                ErrorCode::InvalidConfig
            );
        }

        // Debug representations never leak secret values.
        let layered_dbg = format!("{layered:?}");
        let env_dbg = format!("{env:?}");
        assert!(!layered_dbg.contains(canary_email));
        assert!(!layered_dbg.contains(canary_pw));
        assert!(!env_dbg.contains(canary_pw));
    }
}
