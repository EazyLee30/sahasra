//! Control-plane integration adapters connecting `sahasrad` to real Wave 1+2+3 crates:
//! - [`VaultPersistence`] & [`VaultBackedAuditSink`] (`sahasra-vault` SQLite WAL persistence)
//! - [`NetPolicyGuard`] (`sahasra-net` L1/L2 enclave network policy evaluation & metadata audit)
//! - [`DaemonHandTaskExecutor`] & [`SwarmRunnerBridge`] (`sahasra-swarm` bounded-concurrency scheduler)

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock as StdRwLock};
use std::time::Duration;

use sahasra_core::{
    ActKind, ApiTokenRecord, AuditRecord, AuditSink, AuthContext, AuthProvider, CallerSource,
    CloudNodeSpec, DaemonEvent, Edition, EnclaveConfig, EntitlementGate, HandId, HandSummary,
    PolicyAction, PolicyDecision, PolicyEnforcementHook, RoutingMode, SahasraError, SahasraResult,
    SwarmRunRequest, SwarmRunStatus,
};
use sahasra_net::{
    EnvProxyConfig, NetworkAuditEvent, NetworkAuditLog, NetworkDecision, NetworkPolicyEvaluator,
};
use sahasra_swarm::{
    BoxFuture, HandTaskExecutor, HandTaskInput, HandTaskOutput, SwarmError, SwarmResult,
    SwarmScheduler, SwarmSchedulerConfig,
};
use sahasra_vault::{SessionCheckpoint, SignedAuditEntry, SqliteAuditSink, VaultStore};
use tokio::sync::{RwLock, broadcast};

const NETWORK_AUDIT_METHOD: &str = "NAVIGATE";
const MAX_SWARM_WAIT_ACTION_MS: u64 = 2_000;

/// SQLite WAL-backed [`AuditSink`] persisted inside [`VaultStore`].
pub type VaultBackedAuditSink = SqliteAuditSink;

// -----------------------------------------------------------------------------
// 1. SQLite WAL Vault Persistence Adapter
// -----------------------------------------------------------------------------

/// Thin async persistence adapter wrapping [`VaultStore`] for `sahasrad`.
#[derive(Debug, Clone)]
pub struct VaultPersistence {
    store: VaultStore,
}

impl VaultPersistence {
    /// Opens or initializes a file-backed SQLite WAL vault at `path`.
    pub async fn open(path: &Path) -> SahasraResult<Self> {
        let store = VaultStore::open(path).await?;
        Ok(Self::from_store(store))
    }

    /// Opens an isolated in-memory SQLite vault for fast tests and ephemeral daemons.
    pub async fn open_in_memory() -> SahasraResult<Self> {
        let store = VaultStore::open_in_memory().await?;
        Ok(Self::from_store(store))
    }

    /// Wraps an already opened [`VaultStore`].
    pub const fn from_store(store: VaultStore) -> Self {
        Self { store }
    }

    /// Returns a reference to the underlying [`VaultStore`].
    pub const fn store(&self) -> &VaultStore {
        &self.store
    }

    /// Returns a dynamically dispatched [`AuditSink`] backed by SQLite WAL storage.
    pub fn audit_sink(&self) -> Arc<dyn AuditSink> {
        Arc::new(self.store.audit_sink())
    }

    /// Queries the active SQLite `PRAGMA journal_mode` (e.g. `"wal"` for file-backed vaults).
    pub async fn journal_mode(&self) -> SahasraResult<String> {
        self.store.journal_mode().await
    }

    /// Validates and persists an [`EnclaveConfig`].
    pub async fn persist_enclave(&self, config: &EnclaveConfig) -> SahasraResult<()> {
        self.store.upsert_enclave(config).await
    }

    /// Loads a persisted [`EnclaveConfig`] by enclave name.
    pub async fn get_enclave(&self, name: &str) -> SahasraResult<Option<EnclaveConfig>> {
        self.store.get_enclave(name).await
    }

    /// Lists all persisted [`EnclaveConfig`] records ordered alphabetically by name.
    pub async fn list_enclaves(&self) -> SahasraResult<Vec<EnclaveConfig>> {
        self.store.list_enclaves().await
    }

    /// Inserts or updates a [`HandSummary`] row.
    pub async fn persist_hand(&self, summary: &HandSummary) -> SahasraResult<()> {
        self.store.upsert_hand(summary).await
    }

    /// Loads a persisted [`HandSummary`] by [`HandId`].
    pub async fn get_hand(&self, hand_id: &HandId) -> SahasraResult<Option<HandSummary>> {
        self.store.get_hand(hand_id).await
    }

    /// Saves a Session Resume [`SessionCheckpoint`] for a Hand.
    pub async fn save_hand_checkpoint(
        &self,
        hand_id: &HandId,
        enclave: &str,
        url: &str,
        metadata: serde_json::Value,
    ) -> SahasraResult<()> {
        let checkpoint = SessionCheckpoint::new(
            hand_id.clone(),
            enclave,
            url,
            serde_json::json!([]),
            serde_json::json!({}),
            metadata,
        );
        self.store.save_checkpoint(&checkpoint).await
    }

    /// Loads a persisted [`SessionCheckpoint`] by [`HandId`].
    pub async fn load_hand_checkpoint(
        &self,
        hand_id: &HandId,
    ) -> SahasraResult<Option<SessionCheckpoint>> {
        self.store.load_checkpoint(hand_id).await
    }

    /// Inserts or updates a persisted [`SwarmRunStatus`] snapshot.
    pub async fn persist_swarm_status(&self, status: &SwarmRunStatus) -> SahasraResult<()> {
        self.store.upsert_swarm_status(status).await
    }

    /// Loads a persisted [`SwarmRunStatus`] by `swarm_id`.
    pub async fn get_swarm_status(&self, swarm_id: &str) -> SahasraResult<Option<SwarmRunStatus>> {
        self.store.get_swarm_status(swarm_id).await
    }

    /// Lists up to `limit` most recently updated [`SwarmRunStatus`] snapshots.
    pub async fn list_swarm_statuses(&self, limit: usize) -> SahasraResult<Vec<SwarmRunStatus>> {
        self.store.list_swarm_statuses(limit).await
    }

    /// Queries up to `limit` most recent [`AuditRecord`] rows, optionally filtered by `enclave`.
    pub async fn list_audit_records(
        &self,
        enclave: Option<&str>,
        limit: usize,
    ) -> SahasraResult<Vec<AuditRecord>> {
        self.store.list_audit_records(enclave, limit).await
    }

    /// Loads all persisted [`SignedAuditEntry`] records ordered by persisted hash-chain sequence.
    pub async fn list_signed_audit_entries(&self) -> SahasraResult<Vec<SignedAuditEntry>> {
        self.store.list_signed_audit_entries().await
    }

    /// Inserts or updates a hashed RBAC [`ApiTokenRecord`] (never stores plaintext secrets).
    pub async fn upsert_rbac_token(&self, record: &ApiTokenRecord) -> SahasraResult<()> {
        self.store.upsert_rbac_token(record).await
    }

    /// Lists all persisted RBAC [`ApiTokenRecord`] entries.
    pub async fn list_rbac_tokens(&self) -> SahasraResult<Vec<ApiTokenRecord>> {
        self.store.list_rbac_tokens().await
    }

    /// Marks an RBAC token `token_id` as revoked in SQLite storage.
    pub async fn revoke_rbac_token(&self, token_id: &str) -> SahasraResult<bool> {
        self.store.revoke_rbac_token(token_id).await
    }

    /// Inserts or updates a Cloud Hybrid [`CloudNodeSpec`] in SQLite storage.
    pub async fn upsert_fleet_node(&self, node: &CloudNodeSpec) -> SahasraResult<()> {
        self.store.upsert_fleet_node(node).await
    }

    /// Lists all persisted Cloud Hybrid [`CloudNodeSpec`] records.
    pub async fn list_fleet_nodes(&self) -> SahasraResult<Vec<CloudNodeSpec>> {
        self.store.list_fleet_nodes().await
    }

    /// Deletes a persisted Cloud Hybrid fleet node by `node_id`.
    pub async fn delete_fleet_node(&self, node_id: &str) -> SahasraResult<bool> {
        self.store.delete_fleet_node(node_id).await
    }
}

// -----------------------------------------------------------------------------
// 2. Enclave Network Policy Guard & Metadata-Only Audit Adapter
// -----------------------------------------------------------------------------

/// Thread-safe registry of Enclave network policies enforcing [`NetworkPolicyEvaluator`]
/// gates and emitting metadata-only [`NetworkAuditEvent`] / [`AuditRecord`] telemetry.
#[derive(Debug)]
pub struct NetPolicyGuard {
    enclaves: RwLock<BTreeMap<String, EnclaveConfig>>,
    upstream_states: RwLock<BTreeMap<String, (bool, bool)>>,
    audit_log: NetworkAuditLog,
}

impl Default for NetPolicyGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl NetPolicyGuard {
    /// Creates an empty [`NetPolicyGuard`] with a default bounded metadata audit log.
    pub fn new() -> Self {
        Self {
            enclaves: RwLock::new(BTreeMap::new()),
            upstream_states: RwLock::new(BTreeMap::new()),
            audit_log: NetworkAuditLog::default(),
        }
    }

    /// Creates a [`NetPolicyGuard`] pre-populated with validated [`EnclaveConfig`] entries.
    pub fn with_enclaves(enclaves: impl IntoIterator<Item = EnclaveConfig>) -> SahasraResult<Self> {
        let mut map = BTreeMap::new();
        for config in enclaves {
            config.validate()?;
            map.insert(config.enclave.name.clone(), config);
        }
        Ok(Self {
            enclaves: RwLock::new(map),
            upstream_states: RwLock::new(BTreeMap::new()),
            audit_log: NetworkAuditLog::default(),
        })
    }

    /// Validates and registers (or updates) an [`EnclaveConfig`] by its enclave name.
    pub async fn register_enclave(&self, config: EnclaveConfig) -> SahasraResult<()> {
        config.validate()?;
        let mut enclaves = self.enclaves.write().await;
        enclaves.insert(config.enclave.name.clone(), config);
        Ok(())
    }

    /// Registers an [`EnclaveConfig`] in-memory without running static config validation.
    ///
    /// Intended for runtime scenarios and tests exercising Fail-Closed [`RoutingMode::Proxy`]
    /// enforcement when `upstream_proxy_ref` is missing (`None`).
    pub async fn insert_enclave_unchecked(&self, config: EnclaveConfig) {
        let mut enclaves = self.enclaves.write().await;
        enclaves.insert(config.enclave.name.clone(), config);
    }

    /// Overrides runtime upstream proxy availability and health for `enclave`.
    ///
    /// Allows Fail-Closed enforcement when a validated `routing_mode = "proxy"` enclave
    /// loses upstream proxy connectivity at runtime.
    pub async fn set_upstream_state(
        &self,
        enclave: impl Into<String>,
        configured: bool,
        healthy: bool,
    ) {
        let mut states = self.upstream_states.write().await;
        states.insert(enclave.into(), (configured, healthy));
    }

    /// Clears any explicit runtime upstream state override for `enclave`.
    pub async fn clear_upstream_state(&self, enclave: &str) {
        let mut states = self.upstream_states.write().await;
        states.remove(enclave);
    }

    /// Resolves the registered [`EnclaveConfig`] for `name`, falling back to
    /// [`EnclaveConfig::default_for`] when `name` has not been explicitly registered.
    pub async fn resolve_enclave(&self, name: &str) -> EnclaveConfig {
        let enclaves = self.enclaves.read().await;
        enclaves
            .get(name)
            .cloned()
            .unwrap_or_else(|| EnclaveConfig::default_for(name))
    }

    /// Lists all registered [`EnclaveConfig`] entries in deterministic alphabetical order.
    pub async fn list_enclaves(&self) -> Vec<EnclaveConfig> {
        let enclaves = self.enclaves.read().await;
        enclaves.values().cloned().collect()
    }

    /// Returns a reference to the bounded in-memory [`NetworkAuditLog`].
    pub const fn audit_log(&self) -> &NetworkAuditLog {
        &self.audit_log
    }

    /// Parses a network URL (`http://`, `https://`, `ws://`, `wss://`) into `(host, port)`.
    ///
    /// Strips any `user:pass@` userinfo, `/path`, `?query`, and `#fragment` so sensitive
    /// URL components are never propagated into metadata-only audit records. Supports
    /// bracketed IPv6 literals (`[::1]:8080`) and scheme default ports (`80` / `443`).
    pub fn parse_url_host_port(url: &str) -> Option<(String, u16)> {
        let trimmed = url.trim();
        let (scheme_raw, after_scheme) = trimmed.split_once("://")?;

        let default_port = if scheme_raw.eq_ignore_ascii_case("http")
            || scheme_raw.eq_ignore_ascii_case("ws")
        {
            80_u16
        } else if scheme_raw.eq_ignore_ascii_case("https") || scheme_raw.eq_ignore_ascii_case("wss")
        {
            443_u16
        } else {
            return None;
        };

        let authority_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if authority.is_empty() {
            return None;
        }

        let hostport = authority
            .rsplit_once('@')
            .map_or(authority, |(_, remainder)| remainder);
        if hostport.is_empty() {
            return None;
        }

        let (host_raw, port) = if let Some(rest) = hostport.strip_prefix('[') {
            let (ipv6_host, after_bracket) = rest.split_once(']')?;
            let port = parse_optional_port_suffix(after_bracket, default_port)?;
            (ipv6_host, port)
        } else {
            if hostport.contains('[') || hostport.contains(']') {
                return None;
            }
            match hostport.rsplit_once(':') {
                Some((host_part, port_part)) => {
                    if host_part.contains(':') {
                        return None;
                    }
                    let port = if port_part.is_empty() {
                        default_port
                    } else {
                        parse_nonzero_port(port_part)?
                    };
                    (host_part, port)
                }
                None => (hostport, default_port),
            }
        };

        if host_raw.is_empty()
            || host_raw
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return None;
        }

        let normalized_host = host_raw.trim_end_matches('.').to_ascii_lowercase();
        if normalized_host.is_empty() {
            return None;
        }

        Some((normalized_host, port))
    }

    /// Evaluates whether `enclave` permits navigating to `url`, records a metadata-only
    /// [`NetworkAuditEvent`], and returns either `Ok((decision, audit_record))` or
    /// `Err((SahasraError::NetworkBlocked(..), audit_record))`.
    pub async fn check_url(
        &self,
        enclave: &str,
        url: &str,
        hand_id: Option<HandId>,
        actor: &str,
    ) -> Result<(NetworkDecision, AuditRecord), (SahasraError, AuditRecord)> {
        let trimmed = url.trim();
        if is_internal_non_network_url(trimmed) {
            let event = NetworkAuditEvent::allowed(
                enclave,
                NETWORK_AUDIT_METHOD,
                "about:blank",
                0,
                Some("internal_non_network_url".to_owned()),
                0,
                0,
                0,
            );
            let record = self.record_network_event(event, hand_id, actor);
            return Ok((
                NetworkDecision::Allow {
                    routing: RoutingMode::Direct,
                    effective_cache: false,
                },
                record,
            ));
        }

        let Some((host, port)) = Self::parse_url_host_port(trimmed) else {
            let reason = "invalid_url: unable to parse network host and port";
            let event = NetworkAuditEvent::blocked(
                enclave,
                NETWORK_AUDIT_METHOD,
                "<invalid-url>",
                0,
                reason,
                0,
            );
            let record = self.record_network_event(event, hand_id, actor);
            return Err((
                SahasraError::NetworkBlocked(format!(
                    "enclave `{enclave}` blocked unparseable URL ({reason})"
                )),
                record,
            ));
        };

        let cfg = self.resolve_enclave(enclave).await;
        let decision = self.evaluate_target(enclave, cfg, &host, port).await;
        let routing_override = resolve_audit_routing_label(trimmed, &EnvProxyConfig::from_env());
        match self.finalize_decision(
            enclave,
            &host,
            port,
            hand_id,
            actor,
            decision,
            routing_override,
        ) {
            CheckedUrlOutcome::Allowed(allowed, record) => Ok((allowed, record)),
            CheckedUrlOutcome::Blocked(err, record) => Err((err, record)),
        }
    }

    async fn evaluate_target(
        &self,
        enclave: &str,
        cfg: EnclaveConfig,
        host: &str,
        port: u16,
    ) -> NetworkDecision {
        let upstream_override = self.upstream_states.read().await.get(enclave).copied();
        let evaluator = match upstream_override {
            Some((configured, healthy)) => {
                NetworkPolicyEvaluator::with_upstream_state(cfg.network, configured, healthy)
            }
            None => NetworkPolicyEvaluator::new(cfg.network),
        };
        evaluator.evaluate(host, port)
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_decision(
        &self,
        enclave: &str,
        host: &str,
        port: u16,
        hand_id: Option<HandId>,
        actor: &str,
        decision: NetworkDecision,
        env_routing_label: Option<&'static str>,
    ) -> CheckedUrlOutcome {
        match decision {
            NetworkDecision::Allow {
                routing,
                effective_cache,
            } => {
                let routing_label = match routing {
                    RoutingMode::Proxy => "proxy",
                    RoutingMode::Direct => env_routing_label.unwrap_or("direct"),
                };
                let event = NetworkAuditEvent::allowed(
                    enclave,
                    NETWORK_AUDIT_METHOD,
                    host,
                    port,
                    Some(format!("routing={routing_label};cache={effective_cache}")),
                    0,
                    0,
                    0,
                );
                let record = self.record_network_event(event, hand_id, actor);
                CheckedUrlOutcome::Allowed(
                    NetworkDecision::Allow {
                        routing,
                        effective_cache,
                    },
                    record,
                )
            }
            NetworkDecision::Block { reason, rule } => {
                let event = NetworkAuditEvent::blocked(
                    enclave,
                    NETWORK_AUDIT_METHOD,
                    host,
                    port,
                    format!("{rule}: {reason}"),
                    0,
                );
                let record = self.record_network_event(event, hand_id, actor);
                CheckedUrlOutcome::Blocked(
                    SahasraError::NetworkBlocked(format!(
                        "enclave `{enclave}` blocked `{host}:{port}` ({rule}): {reason}"
                    )),
                    record,
                )
            }
        }
    }

    fn record_network_event(
        &self,
        event: NetworkAuditEvent,
        hand_id: Option<HandId>,
        actor: &str,
    ) -> AuditRecord {
        let record = event.to_audit_record(hand_id, actor);
        self.audit_log.record(event);
        record
    }
}

fn resolve_audit_routing_label(raw_url: &str, env_cfg: &EnvProxyConfig) -> Option<&'static str> {
    let uri: hyper::Uri = raw_url.parse().ok()?;
    match env_cfg.resolve_proxy_for(&uri) {
        Ok(Some(_)) => Some("env_proxy"),
        _ => None,
    }
}

enum CheckedUrlOutcome {
    Allowed(NetworkDecision, AuditRecord),
    Blocked(SahasraError, AuditRecord),
}

fn is_internal_non_network_url(url: &str) -> bool {
    url.eq_ignore_ascii_case("about:blank")
        || url
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("about:"))
        || url
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

fn parse_optional_port_suffix(after_bracket: &str, default_port: u16) -> Option<u16> {
    if after_bracket.is_empty() {
        return Some(default_port);
    }
    let port_str = after_bracket.strip_prefix(':')?;
    if port_str.is_empty() {
        Some(default_port)
    } else {
        parse_nonzero_port(port_str)
    }
}

fn parse_nonzero_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port = raw.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

// -----------------------------------------------------------------------------
// 3. Swarm Scheduler Bridge & Daemon Hand Task Executor
// -----------------------------------------------------------------------------

type CallerScopeKey = (String, String);
type CallerScopeEntry = (u64, AuthContext, CallerSource);

/// [`HandTaskExecutor`] implementation wiring `sahasra-swarm` task execution through
/// `sahasrad`'s authentication, [`PolicyEnforcementHook`], [`NetPolicyGuard`], and [`AuditSink`].
pub struct DaemonHandTaskExecutor {
    policy_hook: Arc<dyn PolicyEnforcementHook>,
    net_guard: Arc<NetPolicyGuard>,
    auth_provider: Arc<dyn AuthProvider>,
    audit_sink: Arc<dyn AuditSink>,
    next_hand_seq: AtomicU64,
    next_scope_seq: AtomicU64,
    caller_scopes: StdRwLock<HashMap<CallerScopeKey, Vec<CallerScopeEntry>>>,
}

impl fmt::Debug for DaemonHandTaskExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonHandTaskExecutor")
            .field("net_guard", &self.net_guard)
            .field("next_hand_seq", &self.next_hand_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

struct SwarmCallerScopeGuard {
    executor: Arc<DaemonHandTaskExecutor>,
    scope_id: u64,
    keys: Vec<CallerScopeKey>,
}

impl Drop for SwarmCallerScopeGuard {
    fn drop(&mut self) {
        let mut scopes = self
            .executor
            .caller_scopes
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for key in &self.keys {
            if let Some(entries) = scopes.get_mut(key) {
                entries.retain(|(id, _, _)| *id != self.scope_id);
                if entries.is_empty() {
                    scopes.remove(key);
                }
            }
        }
    }
}

impl DaemonHandTaskExecutor {
    /// Creates a new [`DaemonHandTaskExecutor`] backed by daemon policy, network, auth, and audit hooks.
    pub fn new(
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        net_guard: Arc<NetPolicyGuard>,
        auth_provider: Arc<dyn AuthProvider>,
        audit_sink: Arc<dyn AuditSink>,
    ) -> Self {
        Self {
            policy_hook,
            net_guard,
            auth_provider,
            audit_sink,
            next_hand_seq: AtomicU64::new(0),
            next_scope_seq: AtomicU64::new(0),
            caller_scopes: StdRwLock::new(HashMap::new()),
        }
    }

    fn register_caller_scope(
        self: &Arc<Self>,
        req: &SwarmRunRequest,
        auth: &AuthContext,
        caller_source: CallerSource,
    ) -> SwarmCallerScopeGuard {
        let scope_id = self
            .next_scope_seq
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let default_enclave = req.enclave.trim();
        let default_enclave = if default_enclave.is_empty() {
            "default"
        } else {
            default_enclave
        };
        let mut keys = Vec::with_capacity(req.tasks.len());
        let mut scopes = self
            .caller_scopes
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for task in &req.tasks {
            let enclave = task
                .enclave
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(default_enclave)
                .to_owned();
            let key = (task.id.clone(), enclave);
            scopes
                .entry(key.clone())
                .or_default()
                .push((scope_id, auth.clone(), caller_source));
            keys.push(key);
        }
        SwarmCallerScopeGuard {
            executor: Arc::clone(self),
            scope_id,
            keys,
        }
    }

    fn lookup_caller_scope(
        &self,
        task_id: &str,
        enclave: &str,
    ) -> Option<(AuthContext, CallerSource)> {
        let scopes = self
            .caller_scopes
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        scopes
            .get(&(task_id.to_owned(), enclave.to_owned()))
            .and_then(|entries| entries.last())
            .map(|(_, auth, source)| (auth.clone(), *source))
    }

    async fn enforce_policy(
        &self,
        auth: &AuthContext,
        caller_source: CallerSource,
        enclave_cfg: &EnclaveConfig,
        action: &PolicyAction,
    ) -> SwarmResult<()> {
        match self
            .policy_hook
            .enforce(auth, caller_source, enclave_cfg, action)
            .await
            .map_err(SwarmError::Core)?
        {
            PolicyDecision::Allow => Ok(()),
            PolicyDecision::Deny { reason } | PolicyDecision::RequireApproval { reason } => {
                Err(SwarmError::Core(SahasraError::PolicyDenied(reason)))
            }
        }
    }

    async fn execute_inner(&self, input: HandTaskInput) -> SwarmResult<HandTaskOutput> {
        let (auth, caller_source) = match self.lookup_caller_scope(&input.task_id, &input.enclave) {
            Some(scoped) => scoped,
            None => (
                self.auth_provider
                    .authenticate(None)
                    .await
                    .map_err(SwarmError::Core)?,
                CallerSource::HumanLocal,
            ),
        };
        let enclave_cfg = self.net_guard.resolve_enclave(&input.enclave).await;

        self.enforce_policy(
            &auth,
            caller_source,
            &enclave_cfg,
            &PolicyAction::CreateHand,
        )
        .await?;

        let seq = self
            .next_hand_seq
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let hand_id = HandId::new(format!("sw-h{seq}"));
        let ctx = TaskExecContext {
            auth: &auth,
            caller_source,
            enclave_cfg: &enclave_cfg,
            enclave: &input.enclave,
            hand_id: &hand_id,
        };

        let mut final_url = "about:blank".to_owned();
        let mut snapshot_rev = 1_u64;

        if let Some(raw_url) = input.url {
            let trimmed = raw_url.trim();
            if !trimmed.is_empty() {
                self.enforce_navigation(&ctx, trimmed).await?;
                trimmed.clone_into(&mut final_url);
            }
        }

        for action in &input.actions {
            self.apply_action(&ctx, action, &mut final_url, &mut snapshot_rev)
                .await?;
        }

        Ok(HandTaskOutput {
            hand_id,
            url: Some(final_url.clone()),
            snapshot_rev: Some(snapshot_rev),
            output: Some(format!("ok: {final_url}")),
            artifacts: BTreeMap::new(),
        })
    }

    async fn enforce_navigation(&self, ctx: &TaskExecContext<'_>, url: &str) -> SwarmResult<()> {
        self.enforce_policy(
            ctx.auth,
            ctx.caller_source,
            ctx.enclave_cfg,
            &PolicyAction::Navigate {
                url: url.to_owned(),
            },
        )
        .await?;

        match self
            .net_guard
            .check_url(
                ctx.enclave,
                url,
                Some(ctx.hand_id.clone()),
                &ctx.auth.principal,
            )
            .await
        {
            Ok((_, audit)) => {
                self.audit_sink
                    .record(&audit)
                    .await
                    .map_err(SwarmError::Core)?;
                Ok(())
            }
            Err((blocked_err, audit)) => {
                if let Err(audit_err) = self.audit_sink.record(&audit).await {
                    tracing::warn!(
                        hand_id = %ctx.hand_id,
                        enclave = %ctx.enclave,
                        error = %audit_err,
                        "failed to persist blocked network audit record for swarm task"
                    );
                }
                Err(SwarmError::Core(blocked_err))
            }
        }
    }

    async fn enforce_execute_action(
        &self,
        ctx: &TaskExecContext<'_>,
        action_name: &str,
        current_url: &str,
    ) -> SwarmResult<()> {
        self.enforce_policy(
            ctx.auth,
            ctx.caller_source,
            ctx.enclave_cfg,
            &PolicyAction::ExecuteAction {
                action_name: action_name.to_owned(),
                url: Some(current_url.to_owned()),
            },
        )
        .await
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one exhaustive arm per protocol action"
    )]
    async fn apply_action(
        &self,
        ctx: &TaskExecContext<'_>,
        action: &ActKind,
        final_url: &mut String,
        snapshot_rev: &mut u64,
    ) -> SwarmResult<()> {
        match action {
            ActKind::Drag { .. } => Err(SwarmError::Core(SahasraError::ProtocolError(
                "drag is not supported by the simulated Swarm browser engine".to_owned(),
            ))),
            ActKind::PointerClick { .. }
            | ActKind::FillDigits { .. }
            | ActKind::WaitForValue { .. }
            | ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Focus { .. }
            | ActKind::DoubleClick { .. } => Err(SwarmError::Core(SahasraError::ProtocolError(
                "native form actions are not supported by the simulated Swarm browser engine"
                    .to_owned(),
            ))),
            ActKind::Navigate { url } => {
                let target = url.trim();
                if target.is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "navigate action requires a non-empty url".to_owned(),
                    )));
                }
                self.enforce_navigation(ctx, target).await?;
                target.clone_into(final_url);
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitMs { ms } => {
                self.enforce_execute_action(ctx, "wait_ms", final_url)
                    .await?;
                if *ms > 0 {
                    tokio::time::sleep(Duration::from_millis((*ms).min(MAX_SWARM_WAIT_ACTION_MS)))
                        .await;
                }
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Click { .. } => {
                self.enforce_execute_action(ctx, "click", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Type { .. } => {
                self.enforce_execute_action(ctx, "type", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Key { key } => {
                if key.trim().is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "key action requires a non-empty key name".to_owned(),
                    )));
                }
                self.enforce_execute_action(ctx, "key", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Eval { expression } => {
                if expression.trim().is_empty() {
                    return Err(SwarmError::Core(SahasraError::InvalidConfig(
                        "eval action requires a non-empty expression".to_owned(),
                    )));
                }
                self.enforce_execute_action(ctx, "eval", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Hover { .. } => {
                self.enforce_execute_action(ctx, "hover", final_url).await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Select { .. } => {
                self.enforce_execute_action(ctx, "select", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Scroll { .. } => {
                self.enforce_execute_action(ctx, "scroll", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForText { .. } => {
                self.enforce_execute_action(ctx, "wait_for_text", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForUrl { .. } => {
                self.enforce_execute_action(ctx, "wait_for_url", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::WaitForSelector { .. } => {
                self.enforce_execute_action(ctx, "wait_for_selector", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
            ActKind::Upload { .. } => {
                self.enforce_execute_action(ctx, "upload", final_url)
                    .await?;
                *snapshot_rev = snapshot_rev.saturating_add(1);
                Ok(())
            }
        }
    }
}

impl HandTaskExecutor for DaemonHandTaskExecutor {
    fn execute(&self, input: HandTaskInput) -> BoxFuture<'_, SwarmResult<HandTaskOutput>> {
        Box::pin(self.execute_inner(input))
    }
}

struct TaskExecContext<'a> {
    auth: &'a AuthContext,
    caller_source: CallerSource,
    enclave_cfg: &'a EnclaveConfig,
    enclave: &'a str,
    hand_id: &'a HandId,
}

/// Control-plane bridge delegating Swarm fan-out execution to [`SwarmScheduler`].
#[derive(Debug, Clone)]
pub struct SwarmRunnerBridge {
    scheduler: SwarmScheduler,
    executor: Arc<DaemonHandTaskExecutor>,
}

impl SwarmRunnerBridge {
    /// Creates a new [`SwarmRunnerBridge`] connected to the daemon's shared [`DaemonEvent`] bus,
    /// policy hook, network guard, authentication provider, and audit sink.
    pub fn new(
        entitlement_gate: EntitlementGate,
        config: SwarmSchedulerConfig,
        event_tx: broadcast::Sender<DaemonEvent>,
        policy_hook: Arc<dyn PolicyEnforcementHook>,
        net_guard: Arc<NetPolicyGuard>,
        auth_provider: Arc<dyn AuthProvider>,
        audit_sink: Arc<dyn AuditSink>,
    ) -> Self {
        let executor = Arc::new(DaemonHandTaskExecutor::new(
            policy_hook,
            net_guard,
            auth_provider,
            audit_sink,
        ));
        let dyn_executor: Arc<dyn HandTaskExecutor> =
            Arc::clone(&executor) as Arc<dyn HandTaskExecutor>;
        let scheduler =
            SwarmScheduler::with_event_sender(dyn_executor, entitlement_gate, config, event_tx);
        Self {
            scheduler,
            executor,
        }
    }

    /// Executes a [`SwarmRunRequest`] to completion via [`SwarmScheduler`].
    pub async fn run(&self, req: SwarmRunRequest) -> SahasraResult<SwarmRunStatus> {
        self.scheduler.run(req).await.map_err(map_swarm_error)
    }

    /// Executes a [`SwarmRunRequest`] under the authenticated caller's [`AuthContext`] and
    /// [`CallerSource`], propagating both into spawned swarm task policy checks and audit logs.
    pub async fn run_with_caller(
        &self,
        req: SwarmRunRequest,
        auth: AuthContext,
        caller_source: CallerSource,
    ) -> SahasraResult<SwarmRunStatus> {
        let _guard = self
            .executor
            .register_caller_scope(&req, &auth, caller_source);
        self.scheduler.run(req).await.map_err(map_swarm_error)
    }

    /// Fetches a live point-in-time [`SwarmRunStatus`] snapshot for `swarm_id`.
    pub fn get_run(&self, swarm_id: &str) -> SahasraResult<SwarmRunStatus> {
        self.scheduler.status(swarm_id).map_err(map_swarm_error)
    }

    /// Lists deterministic point-in-time snapshots of all known Swarm runs.
    pub fn list_runs(&self) -> Vec<SwarmRunStatus> {
        self.scheduler.list_runs()
    }

    /// Cooperatively cancels an active Swarm run by `swarm_id`.
    pub fn cancel_run(&self, swarm_id: &str) -> SahasraResult<bool> {
        self.scheduler.cancel(swarm_id).map_err(map_swarm_error)
    }

    /// Returns a reference to the underlying [`SwarmScheduler`].
    pub const fn scheduler(&self) -> &SwarmScheduler {
        &self.scheduler
    }
}

/// Maps a [`SwarmError`] from `sahasra-swarm` into the canonical [`SahasraError`] taxonomy.
pub fn map_swarm_error(err: SwarmError) -> SahasraError {
    match err {
        SwarmError::Core(core_err) => core_err,
        SwarmError::InvalidConfig(message) => SahasraError::InvalidConfig(message),
        SwarmError::SwarmNotFound(id) => SahasraError::HandNotFound(format!("swarm run `{id}`")),
        SwarmError::EntitlementLimitExceeded {
            feature,
            current_edition,
            hint,
            ..
        } => SahasraError::LicenseRequired {
            feature,
            required_edition: Edition::Pro,
            current_edition,
            hint,
        },
        other => SahasraError::Internal(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use sahasra_core::{
        BrowserEngine, CommercialFeature, DefaultPolicyHook, EngineMode, ErrorCode, HandKind,
        HandState, InteractionMode, LocalUidAuthProvider, SwarmTaskResult, SwarmTaskSpec,
        SwarmTaskState,
    };
    use tempfile::TempDir;

    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn sample_hand_summary(hand_id: &HandId, enclave: &str, url: &str) -> HandSummary {
        let now = Utc::now();
        HandSummary {
            hand_id: hand_id.clone(),
            name: "research".to_owned(),
            enclave: enclave.to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Headless,
            state: HandState::Running,
            url: Some(url.to_owned()),
            title: Some("Example Docs".to_owned()),
            rss_mb: 160,
            pid: Some(4242),
            snapshot_rev: 2,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn vault_persistence_file_wal_roundtrips_hands_checkpoints_and_audit() -> TestResult {
        let dir = TempDir::new()?;
        let db_path = dir.path().join("vault.db");
        let vault = VaultPersistence::open(&db_path).await?;
        assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");

        let mut enclave = EnclaveConfig::default_for("work");
        enclave.network.deny_domains = vec!["blocked.evil.test".to_owned()];
        vault.persist_enclave(&enclave).await?;
        assert_eq!(vault.get_enclave("work").await?, Some(enclave));
        assert_eq!(vault.list_enclaves().await?.len(), 1);

        let hand_id = HandId::new("h1");
        let summary = sample_hand_summary(&hand_id, "work", "https://example.com/docs");
        vault.persist_hand(&summary).await?;
        vault
            .save_hand_checkpoint(
                &hand_id,
                "work",
                "https://example.com/docs",
                serde_json::json!({"event": "navigate", "snapshot_rev": 2}),
            )
            .await?;

        let sink: Arc<dyn AuditSink> = vault.audit_sink();
        let typed_sink: VaultBackedAuditSink = vault.store().audit_sink();
        sink.record(&AuditRecord::new(
            "work",
            Some(hand_id.clone()),
            "local-user",
            "hand.create",
            "ok",
            serde_json::json!({"source": "dyn_sink"}),
        ))
        .await?;
        typed_sink
            .record(&AuditRecord::new(
                "work",
                Some(hand_id.clone()),
                "local-user",
                "hand.navigate",
                "ok",
                serde_json::json!({"source": "typed_sink"}),
            ))
            .await?;

        // Independently re-open from disk to confirm durable WAL persistence.
        let reopened = VaultPersistence::open(&db_path).await?;
        assert_eq!(reopened.journal_mode().await?.to_ascii_lowercase(), "wal");
        let loaded_hand = reopened
            .get_hand(&hand_id)
            .await?
            .ok_or("expected persisted hand `h1`")?;
        assert_eq!(loaded_hand.url.as_deref(), Some("https://example.com/docs"));
        let checkpoint = reopened
            .load_hand_checkpoint(&hand_id)
            .await?
            .ok_or("expected persisted checkpoint")?;
        assert_eq!(checkpoint.enclave, "work");
        assert_eq!(checkpoint.metadata["event"], "navigate");

        let audits = reopened.list_audit_records(Some("work"), 20).await?;
        assert_eq!(audits.len(), 2);
        assert!(audits.iter().any(|rec| rec.action == "hand.create"));
        assert!(audits.iter().any(|rec| rec.action == "hand.navigate"));
        Ok(())
    }

    #[tokio::test]
    async fn vault_persistence_in_memory_roundtrips_swarm_status() -> TestResult {
        let vault = VaultPersistence::open_in_memory().await?;
        let status = SwarmRunStatus {
            swarm_id: "sw-mem-1".to_owned(),
            total: 1,
            completed: 1,
            failed: 0,
            running: 0,
            results: vec![SwarmTaskResult {
                task_id: "t1".to_owned(),
                hand_id: Some(HandId::new("sw-h1")),
                state: SwarmTaskState::Succeeded,
                url: Some("https://example.com".to_owned()),
                elapsed_ms: 12,
                snapshot_rev: Some(1),
                output: Some("ok: https://example.com".to_owned()),
                error: None,
            }],
        };

        vault.persist_swarm_status(&status).await?;
        assert_eq!(
            vault.get_swarm_status("sw-mem-1").await?,
            Some(status.clone())
        );
        assert_eq!(vault.list_swarm_statuses(10).await?, vec![status]);
        Ok(())
    }

    #[test]
    fn net_policy_guard_url_parser_handles_schemes_ipv6_userinfo_and_rejects_invalid() {
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("http://example.com/path?token=secret#frag"),
            Some(("example.com".to_owned(), 80))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("https://API.Example.COM./v1/items?secret=1"),
            Some(("api.example.com".to_owned(), 443))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port(
                "https://alice:topsecret@app.example.com:8443/private?key=abc#top"
            ),
            Some(("app.example.com".to_owned(), 8443))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("ws://localhost:9000/stream"),
            Some(("localhost".to_owned(), 9000))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("wss://events.example.com/socket"),
            Some(("events.example.com".to_owned(), 443))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("http://[::1]:8080/health"),
            Some(("::1".to_owned(), 8080))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("https://[2001:db8::1]/dashboard"),
            Some(("2001:db8::1".to_owned(), 443))
        );
        assert_eq!(
            NetPolicyGuard::parse_url_host_port("https://example.com?q=1"),
            Some(("example.com".to_owned(), 443))
        );

        for invalid in [
            "about:blank",
            "data:text/html,<h1>secret</h1>",
            "ftp://files.example.com/file.bin",
            "https://",
            "https:///only-path",
            "https://user:pass@/missing-host",
            "https://example.com:0/zero-port",
            "https://example.com:70000/overflow",
            "https://example.com:+443/plus-port",
            "https://example.com:abc/non-numeric",
            "http://::1/unbracketed-ipv6",
            "http://[::1]garbage/bad",
            "http://bad host.example.com/",
            "not-a-url",
        ] {
            assert_eq!(
                NetPolicyGuard::parse_url_host_port(invalid),
                None,
                "expected `{invalid}` to fail URL host:port parsing"
            );
        }
    }

    #[tokio::test]
    async fn net_policy_guard_enforces_domains_internal_urls_and_metadata_only_audit() -> TestResult
    {
        let mut strict = EnclaveConfig::default_for("strict");
        strict.network.allow_domains = vec!["*.example.com".to_owned(), "example.com".to_owned()];
        strict.network.deny_domains = vec!["blocked.example.com".to_owned()];
        let guard = NetPolicyGuard::with_enclaves([strict])?;
        assert_eq!(guard.list_enclaves().await.len(), 1);

        let (internal_dec, internal_audit) = guard
            .check_url(
                "strict",
                "about:blank",
                Some(HandId::new("h1")),
                "local-user",
            )
            .await
            .map_err(|(err, _)| err)?;
        assert_eq!(
            internal_dec,
            NetworkDecision::Allow {
                routing: RoutingMode::Direct,
                effective_cache: false,
            }
        );
        assert_eq!(internal_audit.metadata["target_host"], "about:blank");
        assert_eq!(internal_audit.metadata["target_port"], 0);

        let (_, data_audit) = guard
            .check_url("strict", "data:text/plain,super-secret", None, "local-user")
            .await
            .map_err(|(err, _)| err)?;
        assert!(!serde_json::to_string(&data_audit)?.contains("super-secret"));

        let (allow_dec, allow_audit) = guard
            .check_url(
                "strict",
                "https://user:s3cr3t@api.example.com:8443/private?token=xyz#frag",
                Some(HandId::new("h1")),
                "local-user",
            )
            .await
            .map_err(|(err, _)| err)?;
        assert!(allow_dec.is_allowed());
        assert_eq!(allow_audit.action, "network.navigate");
        assert_eq!(allow_audit.metadata["target_host"], "api.example.com");
        assert_eq!(allow_audit.metadata["target_port"], 8443);
        let allow_json = serde_json::to_string(&allow_audit)?;
        assert!(!allow_json.contains("s3cr3t"));
        assert!(!allow_json.contains("token=xyz"));

        let (deny_err, deny_audit) = guard
            .check_url(
                "strict",
                "https://blocked.example.com/exfil?secret=leak",
                Some(HandId::new("h1")),
                "local-user",
            )
            .await
            .err()
            .ok_or("expected deny_domains block")?;
        assert_eq!(deny_err.code(), ErrorCode::NetworkBlocked);
        assert_eq!(deny_audit.outcome, "block");
        assert!(!serde_json::to_string(&deny_audit)?.contains("secret=leak"));

        let (outside_err, _) = guard
            .check_url("strict", "https://unlisted.org/", None, "local-user")
            .await
            .err()
            .ok_or("expected allow_domains default deny")?;
        assert_eq!(outside_err.code(), ErrorCode::NetworkBlocked);

        let (parse_err, parse_audit) = guard
            .check_url(
                "strict",
                "ftp://user:pw@secret.test/dump",
                None,
                "local-user",
            )
            .await
            .err()
            .ok_or("expected invalid URL block")?;
        assert_eq!(parse_err.code(), ErrorCode::NetworkBlocked);
        assert_eq!(parse_audit.metadata["target_host"], "<invalid-url>");
        assert!(!serde_json::to_string(&parse_audit)?.contains("user:pw"));
        assert_eq!(guard.audit_log().len(), 6);
        Ok(())
    }

    #[tokio::test]
    async fn net_policy_guard_enforces_fail_closed_proxy_mode() -> TestResult {
        let guard = NetPolicyGuard::new();

        // Missing upstream_proxy_ref fails static validation, and fails closed when inserted unchecked.
        let mut missing_upstream = EnclaveConfig::default_for("proxy-no-upstream");
        missing_upstream.network.routing_mode = RoutingMode::Proxy;
        missing_upstream.network.upstream_proxy_ref = None;
        let validation_err = guard
            .register_enclave(missing_upstream.clone())
            .await
            .err()
            .ok_or("expected validation failure for proxy without upstream")?;
        assert_eq!(validation_err.code(), ErrorCode::InvalidConfig);

        guard.insert_enclave_unchecked(missing_upstream).await;
        let (fc_err, fc_audit) = guard
            .check_url(
                "proxy-no-upstream",
                "https://example.com/check",
                Some(HandId::new("h2")),
                "local-user",
            )
            .await
            .err()
            .ok_or("expected fail-closed block when upstream proxy is missing")?;
        assert_eq!(fc_err.code(), ErrorCode::NetworkBlocked);
        assert!(fc_err.to_string().contains("fail-closed"));
        assert!(fc_err.to_string().contains("fail_closed:upstream_missing"));
        assert_eq!(fc_audit.outcome, "block");

        // Validated proxy enclave allows traffic when healthy and fails closed when marked unhealthy.
        let mut corp_proxy = EnclaveConfig::default_for("proxy-corp");
        corp_proxy.network.routing_mode = RoutingMode::Proxy;
        corp_proxy.network.upstream_proxy_ref = Some("vault://proxies/eu-corp".to_owned());
        guard.register_enclave(corp_proxy).await?;

        let (allow_dec, _) = guard
            .check_url("proxy-corp", "https://example.com", None, "local-user")
            .await
            .map_err(|(err, _)| err)?;
        assert_eq!(
            allow_dec,
            NetworkDecision::Allow {
                routing: RoutingMode::Proxy,
                effective_cache: false,
            }
        );

        guard.set_upstream_state("proxy-corp", true, false).await;
        let (unhealthy_err, _) = guard
            .check_url("proxy-corp", "https://example.com", None, "local-user")
            .await
            .err()
            .ok_or("expected fail-closed block for unhealthy upstream")?;
        assert!(
            unhealthy_err
                .to_string()
                .contains("fail_closed:upstream_unhealthy")
        );

        guard.clear_upstream_state("proxy-corp").await;
        assert!(
            guard
                .check_url("proxy-corp", "https://example.com", None, "local-user")
                .await
                .is_ok()
        );
        Ok(())
    }

    #[tokio::test]
    async fn swarm_runner_bridge_executes_bounded_tasks_and_audits_blocked_urls_in_wal()
    -> TestResult {
        let dir = TempDir::new()?;
        let vault = VaultPersistence::open(&dir.path().join("swarm.db")).await?;
        assert_eq!(vault.journal_mode().await?.to_ascii_lowercase(), "wal");

        let mut strict = EnclaveConfig::default_for("strict-swarm");
        strict.network.deny_domains = vec!["blocked.evil.test".to_owned()];
        let net_guard = Arc::new(NetPolicyGuard::with_enclaves([strict])?);
        let (event_tx, _event_rx) = broadcast::channel(64);

        let bridge = SwarmRunnerBridge::new(
            EntitlementGate::community(),
            SwarmSchedulerConfig::default(),
            event_tx,
            Arc::new(DefaultPolicyHook),
            net_guard,
            Arc::new(LocalUidAuthProvider::community_default()),
            vault.audit_sink(),
        );

        let status = bridge
            .run(SwarmRunRequest {
                concurrency: 2,
                enclave: "strict-swarm".to_owned(),
                tasks: vec![
                    SwarmTaskSpec {
                        id: "t-ok-1".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://allowed-one.example.com/start".to_owned(),
                        actions: vec![
                            ActKind::WaitMs { ms: 1 },
                            ActKind::Click {
                                handle: "@sw-h1:e1".to_owned(),
                            },
                        ],
                        timeout_secs: Some(10),
                    },
                    SwarmTaskSpec {
                        id: "t-blocked".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://blocked.evil.test/exfil".to_owned(),
                        actions: Vec::new(),
                        timeout_secs: Some(10),
                    },
                    SwarmTaskSpec {
                        id: "t-ok-2".to_owned(),
                        name: None,
                        enclave: None,
                        url: "https://allowed-two.example.com/a".to_owned(),
                        actions: vec![
                            ActKind::Navigate {
                                url: "https://allowed-two.example.com/b".to_owned(),
                            },
                            ActKind::Eval {
                                expression: "document.title".to_owned(),
                            },
                        ],
                        timeout_secs: Some(10),
                    },
                ],
            })
            .await?;

        assert!(status.swarm_id.starts_with("sw-"));
        assert_eq!(status.total, 3);
        assert_eq!(status.completed, 2);
        assert_eq!(status.failed, 1);
        assert_eq!(status.running, 0);
        assert_eq!(bridge.get_run(&status.swarm_id)?, status);
        assert_eq!(bridge.list_runs().len(), 1);
        assert!(!bridge.cancel_run(&status.swarm_id)?);

        let blocked = status
            .results
            .iter()
            .find(|item| item.task_id == "t-blocked")
            .ok_or("missing t-blocked task result")?;
        assert_eq!(blocked.state, SwarmTaskState::Failed);
        assert!(
            blocked
                .error
                .as_deref()
                .is_some_and(|msg| msg.contains("blocked.evil.test"))
        );

        let audits = vault.list_audit_records(Some("strict-swarm"), 50).await?;
        assert!(audits.iter().all(|rec| rec.actor == "local-user"));
        assert!(audits.iter().any(|rec| {
            rec.action == "network.navigate"
                && rec.outcome == "block"
                && rec.metadata["target_host"] == "blocked.evil.test"
        }));
        Ok(())
    }

    #[tokio::test]
    async fn swarm_runner_bridge_maps_entitlement_and_error_variants() -> TestResult {
        let (event_tx, _event_rx) = broadcast::channel(16);
        let bridge = SwarmRunnerBridge::new(
            EntitlementGate::community(),
            SwarmSchedulerConfig::default(),
            event_tx,
            Arc::new(DefaultPolicyHook),
            Arc::new(NetPolicyGuard::new()),
            Arc::new(LocalUidAuthProvider::community_default()),
            VaultPersistence::open_in_memory().await?.audit_sink(),
        );

        let limit_err = bridge
            .run(SwarmRunRequest {
                concurrency: 16,
                enclave: "default".to_owned(),
                tasks: vec![SwarmTaskSpec {
                    id: "t1".to_owned(),
                    name: None,
                    enclave: None,
                    url: "https://example.com".to_owned(),
                    actions: Vec::new(),
                    timeout_secs: None,
                }],
            })
            .await
            .err()
            .ok_or("expected Community concurrency cap to return LicenseRequired")?;
        assert_eq!(limit_err.code(), ErrorCode::LicenseRequired);

        assert_eq!(
            map_swarm_error(SwarmError::InvalidConfig("bad".to_owned())).code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            map_swarm_error(SwarmError::SwarmNotFound("sw-missing".to_owned())).code(),
            ErrorCode::HandNotFound
        );
        assert_eq!(
            map_swarm_error(SwarmError::EntitlementLimitExceeded {
                feature: CommercialFeature::DeskAdvancedSwarmGrid,
                current_edition: Edition::Community,
                limit: 8,
                requested: 16,
                hint: "upgrade to Pro".to_owned(),
            })
            .code(),
            ErrorCode::LicenseRequired
        );
        assert_eq!(
            map_swarm_error(SwarmError::Cancelled("sw-1".to_owned())).code(),
            ErrorCode::Internal
        );
        Ok(())
    }

    #[test]
    fn resolve_audit_routing_label_detects_env_proxy_and_no_proxy_bypass() {
        let cfg = EnvProxyConfig {
            http_proxy: Some("http://127.0.0.1:8080".to_owned()),
            https_proxy: Some("http://127.0.0.1:8443".to_owned()),
            all_proxy: None,
            no_proxy: Some("localhost,127.0.0.1,.internal.test".to_owned()),
        };
        assert_eq!(
            resolve_audit_routing_label("https://example.com/page", &cfg),
            Some("env_proxy")
        );
        assert_eq!(
            resolve_audit_routing_label("http://127.0.0.1:9000/local", &cfg),
            None
        );
        assert_eq!(
            resolve_audit_routing_label("https://api.internal.test/v1", &cfg),
            None
        );
        assert_eq!(
            resolve_audit_routing_label("https://example.com/page", &EnvProxyConfig::default()),
            None
        );
    }
}
