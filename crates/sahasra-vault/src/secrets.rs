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
        let mut keys = BTreeSet::new();

        match &self.source {
            EnvSource::ProcessEnv => {
                for (name, _) in std::env::vars() {
                    if let Some(rest) = name.strip_prefix(&scope_prefix)
                        && !rest.is_empty()
                    {
                        keys.insert(rest.to_ascii_lowercase());
                    }
                }
            }
            EnvSource::Static(map) => {
                for name in map.keys() {
                    if let Some(rest) = name.strip_prefix(&scope_prefix)
                        && !rest.is_empty()
                    {
                        keys.insert(rest.to_ascii_lowercase());
                    }
                }
            }
        }

        Ok(keys.into_iter().collect())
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
}
