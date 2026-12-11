//! Phase 4–7 ecosystem control-plane DTOs, managers, and unified facade for `sahasrad`:
//! - Multi-engine capability matrix probing and honest L3 enclave isolation reporting
//!   ([`L3HostCapabilities`], [`EnclaveIsolationReport`])
//! - Tamper-evident hash-chained audit export in JSONL and RFC 4180 CSV formats
//!   ([`AuditExportQuery`], [`AuditExportResponse`])
//! - Multi-kind Hands execution for structured HTTP/REST/GraphQL, MCP bridges, and supervised
//!   OS desktop automation ([`ApiHandInvokeRequest`], [`McpHandCallRequest`],
//!   [`DesktopHandActionRequest`])
//! - Offline Ed25519 license verification and activation ([`LicenseManager`],
//!   [`LicenseKeyRequest`], [`LicenseVerifyResponse`])
//! - SHA-256 bearer-token RBAC lifecycle management ([`RbacManager`], [`RbacStatusResponse`],
//!   [`MintTokenRequest`], [`MintTokenResponse`])
//! - Cloud Hybrid worker fleet registry and deterministic overflow placement ([`FleetManager`],
//!   [`RegisterFleetNodeRequest`], [`DeleteFleetNodeResponse`], [`FleetPlanRequest`])
//! - Unified orchestration facade ([`Phase7EcosystemManager`])

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::hash::{BuildHasher as _, Hasher as _};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeDelta, Utc};
use sahasra_core::{
    ApiTokenRecord, AuditRecord, AuthContext, BearerTokenAuthProvider, BrowserEngine, CallerSource,
    CloudNodeHealth, CloudNodeSpec, CloudOverflowScheduler, CommercialFeature, Edition,
    EnclaveConfig, EnclavePolicyMode, EntitlementGate, FleetPlacementDecision, FleetSnapshot,
    HandId, IsolationLevel, LicenseKeyRing, LicenseStatusResponse, OverflowMode, PlacementRequest,
    RbacPermission, RbacRole, SahasraError, SahasraResult, SignedLicense, save_license_file,
    sha256_hex, validate_enclave_name,
};
use sahasra_net::{L3IsolationPlan, PreflightCheckReport};
use sahasra_runtime::{
    ApiHand, ApiRequestSpec, ApiResponseResult, DEFAULT_MCP_REQUEST_TIMEOUT_MS, DesktopAction,
    DesktopActionResult, DesktopBackend, DesktopHand, DesktopRect, DesktopWindowInfo,
    EngineMatrixReport, McpHand, McpServerConfig, McpToolCallResult, McpToolInfo,
    MockDesktopBackend, MockMcpTransport, OsDesktopBackend,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Environment variable supplying optional extra trusted Ed25519 verifying keys for offline
/// license verification as comma-separated `<key_id>=<verifying_key_b64>` entries.
pub const TRUSTED_LICENSE_KEYS_ENV: &str = "SAHASRA_LICENSE_TRUSTED_KEYS";

const DEFAULT_PLAN_PROXY_PORT: u16 = 18_080;
const REDACTED_SECRET: &str = "[REDACTED]";

// -----------------------------------------------------------------------------
// 1. Engine Matrix & Enclave Isolation DTOs
// -----------------------------------------------------------------------------

/// Honest host L3 network isolation capability probe alias.
pub type L3HostCapabilities = sahasra_net::L3CapabilityProbe;

/// Aggregated enclave L3 isolation report combining host capabilities, preflight verification,
/// and deterministic cross-platform isolation plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnclaveIsolationReport {
    pub enclave: String,
    pub isolation_level: IsolationLevel,
    pub host_capabilities: L3HostCapabilities,
    pub preflight: PreflightCheckReport,
    pub l3_plan: L3IsolationPlan,
}

// -----------------------------------------------------------------------------
// 2. Audit Export DTOs
// -----------------------------------------------------------------------------

/// Query parameters for `GET /v1/audit/export`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditExportQuery {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Tamper-evident hash-chained audit export response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditExportResponse {
    pub format: String,
    pub count: usize,
    pub chain_valid: bool,
    pub head_hash: Option<String>,
    pub content: String,
}

// -----------------------------------------------------------------------------
// 3. Multi-Kind Hands DTOs
// -----------------------------------------------------------------------------

/// Request DTO for invoking an Enclave-governed structured HTTP / REST / GraphQL [`ApiHand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiHandInvokeRequest {
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub hand_id: Option<String>,
    pub request: ApiRequestSpec,
}

/// Request DTO for invoking an Enclave-governed external or mock [`McpHand`] tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpHandCallRequest {
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub hand_id: Option<String>,
    #[serde(default)]
    pub server_command: Option<String>,
    #[serde(default)]
    pub server_args: Vec<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub mock: bool,
    pub tool_name: String,
    #[serde(default)]
    pub arguments: Option<serde_json::Value>,
}

/// Request DTO for executing a policy-guarded [`DesktopHand`] inspection or input action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopHandActionRequest {
    #[serde(default)]
    pub enclave: Option<String>,
    #[serde(default)]
    pub hand_id: Option<String>,
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub use_mock: bool,
    pub action: DesktopAction,
}

// -----------------------------------------------------------------------------
// 4. Commercial Plane — LicenseManager
// -----------------------------------------------------------------------------

/// Request DTO for offline license verification and activation endpoints.
///
/// Custom [`fmt::Debug`] always redacts `license_key` so portable keys are never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseKeyRequest {
    pub license_key: String,
}

impl fmt::Debug for LicenseKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseKeyRequest")
            .field("license_key", &REDACTED_SECRET)
            .finish()
    }
}

/// Non-failing structured response for offline license verification (`POST /v1/license/verify`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseVerifyResponse {
    pub valid: bool,
    pub edition: Option<Edition>,
    pub license_id: Option<String>,
    pub holder: Option<String>,
    pub seats: Option<u32>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled_features: Vec<CommercialFeature>,
    pub error: Option<String>,
}

/// Thread-safe offline Ed25519 license verification, activation, and entitlement manager.
#[derive(Debug)]
pub struct LicenseManager {
    gate: RwLock<EntitlementGate>,
    key_ring: RwLock<LicenseKeyRing>,
    license_path: RwLock<Option<String>>,
}

impl LicenseManager {
    /// Constructs a [`LicenseManager`] preloaded with the built-in verifying key and any
    /// additional trusted keys configured via [`TRUSTED_LICENSE_KEYS_ENV`].
    pub fn new(initial_gate: EntitlementGate, license_path: Option<String>) -> Self {
        let mut ring = LicenseKeyRing::with_default_key();
        if let Ok(raw_spec) = std::env::var(TRUSTED_LICENSE_KEYS_ENV) {
            load_trusted_keys_from_spec(&mut ring, &raw_spec);
        }
        Self::with_key_ring(initial_gate, ring, license_path)
    }

    /// Constructs a [`LicenseManager`] with an explicit [`LicenseKeyRing`].
    pub const fn with_key_ring(
        initial_gate: EntitlementGate,
        key_ring: LicenseKeyRing,
        license_path: Option<String>,
    ) -> Self {
        Self {
            gate: RwLock::new(initial_gate),
            key_ring: RwLock::new(key_ring),
            license_path: RwLock::new(license_path),
        }
    }

    /// Decodes and registers an additional trusted Ed25519 verifying key under `key_id`.
    pub fn register_key_b64(
        &self,
        key_id: impl Into<String>,
        verifying_key_b64: &str,
    ) -> SahasraResult<()> {
        self.write_key_ring()
            .register_key_b64(key_id, verifying_key_b64)
    }

    /// Replaces the active runtime [`EntitlementGate`].
    pub fn set_gate(&self, gate: EntitlementGate) {
        *self.write_gate() = gate;
    }

    /// Updates the optional filesystem path used to persist activated licenses.
    pub fn set_license_path(&self, license_path: Option<String>) {
        *self.write_license_path() = license_path;
    }

    /// Replaces the trusted [`LicenseKeyRing`].
    pub fn set_key_ring(&self, key_ring: LicenseKeyRing) {
        *self.write_key_ring() = key_ring;
    }

    /// Returns a cloned snapshot of the active [`EntitlementGate`].
    pub fn current_gate(&self) -> EntitlementGate {
        self.read_gate().clone()
    }

    /// Returns the currently active [`Edition`].
    pub fn edition(&self) -> Edition {
        self.read_gate().edition()
    }

    /// Returns the current [`LicenseStatusResponse`] reflecting active claims and license path.
    pub fn status(&self) -> LicenseStatusResponse {
        let license_path = self.read_license_path().clone();
        self.read_gate().status(license_path)
    }

    /// Verifies a `SAHASRA-LIC-V1` license key offline without mutating active entitlements.
    ///
    /// Never fails with `Err`; malformed, tampered, untrusted, or expired keys yield
    /// `valid == false` with a diagnostic `error` message.
    pub fn verify_license(&self, license_key: &str) -> LicenseVerifyResponse {
        let result = self.read_key_ring().verify_text(license_key, Utc::now());
        match result {
            Ok(claims) => {
                let gate = EntitlementGate::from_verified_claims(claims.clone());
                let enabled_features = gate.enabled_features();
                LicenseVerifyResponse {
                    valid: true,
                    edition: Some(claims.edition),
                    license_id: Some(claims.license_id),
                    holder: Some(claims.holder),
                    seats: Some(claims.seats),
                    expires_at: claims.expires_at,
                    enabled_features,
                    error: None,
                }
            }
            Err(err) => LicenseVerifyResponse {
                valid: false,
                edition: None,
                license_id: None,
                holder: None,
                seats: None,
                expires_at: None,
                enabled_features: Vec::new(),
                error: Some(err.to_string()),
            },
        }
    }

    /// Verifies a `SAHASRA-LIC-V1` license key offline, persists it to `license_path` (if set),
    /// activates its entitlements, and returns the updated [`LicenseStatusResponse`].
    pub fn activate_license(&self, license_key: &str) -> SahasraResult<LicenseStatusResponse> {
        let signed = SignedLicense::parse_license_text(license_key)?;
        let claims = self.read_key_ring().verify_signed(&signed, Utc::now())?;

        let license_path = self.read_license_path().clone();
        if let Some(ref raw_path) = license_path {
            let trimmed = raw_path.trim();
            if !trimmed.is_empty() {
                save_license_file(Path::new(trimmed), &signed)?;
            }
        }

        let gate = EntitlementGate::from_verified_claims(claims);
        *self.write_gate() = gate;
        Ok(self.status())
    }

    fn read_gate(&self) -> RwLockReadGuard<'_, EntitlementGate> {
        self.gate.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_gate(&self) -> RwLockWriteGuard<'_, EntitlementGate> {
        self.gate.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn read_key_ring(&self) -> RwLockReadGuard<'_, LicenseKeyRing> {
        self.key_ring.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_key_ring(&self) -> RwLockWriteGuard<'_, LicenseKeyRing> {
        self.key_ring
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn read_license_path(&self) -> RwLockReadGuard<'_, Option<String>> {
        self.license_path
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write_license_path(&self) -> RwLockWriteGuard<'_, Option<String>> {
        self.license_path
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn load_trusted_keys_from_spec(ring: &mut LicenseKeyRing, raw_spec: &str) {
    for segment in raw_spec.split(',') {
        let entry = segment.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((raw_key_id, raw_key_b64)) = entry.split_once('=') else {
            warn!(
                env = TRUSTED_LICENSE_KEYS_ENV,
                "ignoring malformed trusted license key entry (expected `key_id=verifying_key_b64`)"
            );
            continue;
        };
        let key_id = raw_key_id.trim();
        let key_b64 = raw_key_b64.trim();
        if key_id.is_empty() || key_b64.is_empty() {
            warn!(
                env = TRUSTED_LICENSE_KEYS_ENV,
                "ignoring trusted license key entry with empty key_id or verifying key"
            );
            continue;
        }
        if let Err(err) = ring.register_key_b64(key_id, key_b64) {
            warn!(
                env = TRUSTED_LICENSE_KEYS_ENV,
                key_id,
                error = %err,
                "ignoring invalid trusted license key entry"
            );
        }
    }
}

// -----------------------------------------------------------------------------
// 5. Commercial Plane — RbacManager
// -----------------------------------------------------------------------------

/// Current RBAC mode, token inventory count, and authenticated caller summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacStatusResponse {
    pub enabled: bool,
    pub mode: String,
    pub token_count: usize,
    pub current_principal: String,
    pub current_roles: Vec<String>,
}

/// Request DTO for minting a new SHA-256-backed bearer API token (`POST /v1/rbac/tokens`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintTokenRequest {
    pub principal: String,
    pub role: RbacRole,
    #[serde(default)]
    pub allowed_enclaves: Vec<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

/// One-time response returned when minting a bearer API token.
///
/// The plaintext `token` is returned only once here; only its SHA-256 digest is stored.
/// Custom [`fmt::Debug`] always redacts `token` as `"[REDACTED]"`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintTokenResponse {
    pub token_id: String,
    pub principal: String,
    pub role: RbacRole,
    pub token: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for MintTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintTokenResponse")
            .field("token_id", &self.token_id)
            .field("principal", &self.principal)
            .field("role", &self.role)
            .field("token", &REDACTED_SECRET)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Response DTO for revoking a bearer API token (`DELETE /v1/rbac/tokens/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeTokenResponse {
    pub token_id: String,
    pub revoked: bool,
}

/// Caller role and enclave scope used to enforce least-privilege RBAC token minting
/// and revocation boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCallerScope {
    pub role: RbacRole,
    /// `None` means global / unscoped access across all enclaves; `Some(enclaves)` means
    /// strictly limited to the listed enclaves.
    pub allowed_enclaves: Option<Vec<String>>,
}

impl TokenCallerScope {
    /// Creates an unrestricted (global) caller scope for the given role.
    #[must_use]
    pub const fn unrestricted(role: RbacRole) -> Self {
        Self {
            role,
            allowed_enclaves: None,
        }
    }

    /// Returns whether this caller is restricted to a finite set of enclaves.
    #[must_use]
    pub fn is_enclave_scoped(&self) -> bool {
        self.allowed_enclaves
            .as_ref()
            .is_some_and(|enclaves| !enclaves.iter().any(|entry| entry == "*"))
    }

    /// Returns whether this caller is allowed to target `enclave`.
    #[must_use]
    pub fn allows_enclave(&self, enclave: &str) -> bool {
        match &self.allowed_enclaves {
            None => true,
            Some(allowed) => allowed.iter().any(|entry| entry == "*" || entry == enclave),
        }
    }

    /// Returns whether this caller is permitted to manage (e.g. revoke) `target`.
    ///
    /// Enforces `target.role <= self.role` and, for enclave-scoped callers,
    /// requires `target` to be explicitly enclave-scoped with
    /// `target.allowed_enclaves ⊆ self.allowed_enclaves` (forbidding empty/`*`).
    #[must_use]
    pub fn can_manage_target_token(&self, target: &ApiTokenRecord) -> bool {
        if target.role > self.role {
            return false;
        }
        if !self.is_enclave_scoped() {
            return true;
        }
        if target.allowed_enclaves.is_empty()
            || target.allowed_enclaves.iter().any(|entry| entry == "*")
        {
            return false;
        }
        target
            .allowed_enclaves
            .iter()
            .all(|enclave| self.allows_enclave(enclave))
    }
}

/// Authenticated request security context attached by RBAC middleware and propagated
/// into backend operations, policy enforcement, and audit logging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAuthContext {
    pub auth: AuthContext,
    /// `None` means unrestricted across all enclaves (unscoped token or local fallback).
    /// `Some(list)` means the caller is scoped exclusively to those enclaves.
    pub allowed_enclaves: Option<Vec<String>>,
    pub caller_source: CallerSource,
}

impl RequestAuthContext {
    /// Constructs an unscoped local request context.
    #[must_use]
    pub const fn local_unscoped(auth: AuthContext, caller_source: CallerSource) -> Self {
        Self {
            auth,
            allowed_enclaves: None,
            caller_source,
        }
    }

    /// Returns whether this caller is restricted to specific enclaves.
    #[must_use]
    pub fn is_enclave_scoped(&self) -> bool {
        self.allowed_enclaves
            .as_ref()
            .is_some_and(|enclaves| !enclaves.iter().any(|entry| entry == "*"))
    }

    /// Returns whether this caller is permitted to access `enclave`.
    #[must_use]
    pub fn allows_enclave(&self, enclave: &str) -> bool {
        match &self.allowed_enclaves {
            None => true,
            Some(allowed) => allowed.iter().any(|entry| entry == "*" || entry == enclave),
        }
    }

    /// Returns whether this caller is permitted to access every enclave in `enclaves`.
    ///
    /// For enclave-scoped callers, an empty enclave list fails closed (`false`).
    #[must_use]
    pub fn allows_all_enclaves(&self, enclaves: &[String]) -> bool {
        if !self.is_enclave_scoped() {
            return true;
        }
        if enclaves.is_empty() {
            return false;
        }
        enclaves
            .iter()
            .all(|enclave| self.allows_enclave(enclave.as_str()))
    }

    /// Enforces that this caller may access `enclave`, returning `PolicyDenied` otherwise.
    pub fn require_enclave(&self, enclave: &str) -> SahasraResult<()> {
        if self.allows_enclave(enclave) {
            Ok(())
        } else {
            Err(SahasraError::PolicyDenied(format!(
                "principal `{}` is not permitted to access enclave `{enclave}`",
                self.auth.principal
            )))
        }
    }

    /// Derives the [`TokenCallerScope`] enforced when minting or revoking RBAC tokens.
    #[must_use]
    pub fn token_caller_scope(&self) -> TokenCallerScope {
        TokenCallerScope {
            role: self.auth.highest_role(),
            allowed_enclaves: self.allowed_enclaves.clone(),
        }
    }
}

/// Thread-safe bearer-token RBAC manager storing only SHA-256 digests of minted tokens.
#[derive(Debug)]
pub struct RbacManager {
    provider: RwLock<BearerTokenAuthProvider>,
    strict_mode: AtomicBool,
    next_token_seq: AtomicU64,
}

impl Default for RbacManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RbacManager {
    /// Creates an [`RbacManager`] starting in local Community fallback mode with no tokens.
    pub const fn new() -> Self {
        Self::with_provider(BearerTokenAuthProvider::community_fallback(), false)
    }

    /// Creates an [`RbacManager`] backed by an explicit [`BearerTokenAuthProvider`] and strict flag.
    pub const fn with_provider(provider: BearerTokenAuthProvider, strict_mode: bool) -> Self {
        Self {
            provider: RwLock::new(provider),
            strict_mode: AtomicBool::new(strict_mode),
            next_token_seq: AtomicU64::new(1),
        }
    }

    /// Enables or disables strict RBAC enforcement (`require_rbac`) at runtime.
    pub fn set_strict_mode(&self, strict: bool) {
        self.strict_mode.store(strict, Ordering::Release);
    }

    /// Returns whether strict RBAC enforcement (`require_rbac`) is currently enabled.
    pub fn is_strict_mode(&self) -> bool {
        self.strict_mode.load(Ordering::Acquire)
    }

    /// Returns the current RBAC operational mode, token count, and caller identity summary.
    ///
    /// `enabled` is `true` strictly when `require_rbac` (`strict_mode`) is active and anonymous
    /// requests are rejected. When `strict_mode` is `false` and tokens are registered, bearer
    /// credentials are still verified when supplied while anonymous fallback remains allowed, so
    /// status honestly reports `enabled: false` and `mode: "optional_bearer"`.
    pub fn status(&self, auth: &AuthContext) -> RbacStatusResponse {
        let token_count = self.read_provider().list_tokens().len();
        let strict = self.is_strict_mode();
        let enabled = strict;
        let mode = if strict {
            "bearer_rbac"
        } else if token_count > 0 {
            "optional_bearer"
        } else {
            "local_uid"
        }
        .to_owned();

        RbacStatusResponse {
            enabled,
            mode,
            token_count,
            current_principal: auth.principal.clone(),
            current_roles: auth.roles.clone(),
        }
    }

    /// Mints a new `shs_<hex>` bearer API token, stores only its SHA-256 hash, and returns
    /// the one-time plaintext token inside [`MintTokenResponse`].
    pub fn mint_token(&self, req: MintTokenRequest) -> SahasraResult<MintTokenResponse> {
        self.mint_token_with_record(req)
            .map(|(response, _record)| response)
    }

    /// Mints a new `shs_<hex>` bearer API token and returns both the one-time [`MintTokenResponse`]
    /// and its hashed [`ApiTokenRecord`] for durable persistence.
    pub fn mint_token_with_record(
        &self,
        req: MintTokenRequest,
    ) -> SahasraResult<(MintTokenResponse, ApiTokenRecord)> {
        self.mint_token_with_record_for_caller(req, None)
    }

    /// Mints a new `shs_<hex>` bearer API token while enforcing `caller`'s role and enclave
    /// ceilings (`req.role <= caller.role` and `req.allowed_enclaves ⊆ caller.allowed_enclaves`,
    /// forbidding empty or `*` scopes from enclave-scoped callers).
    pub fn mint_token_with_record_for_caller(
        &self,
        req: MintTokenRequest,
        caller: Option<&TokenCallerScope>,
    ) -> SahasraResult<(MintTokenResponse, ApiTokenRecord)> {
        let principal = req.principal.trim();
        if principal.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "RBAC token `principal` must not be empty".to_owned(),
            ));
        }

        if req.ttl_secs == Some(0) {
            return Err(SahasraError::InvalidConfig(
                "RBAC token `ttl_secs` must be greater than zero".to_owned(),
            ));
        }

        let mut deduped_enclaves = Vec::new();
        let mut seen_enclaves = BTreeSet::new();
        for raw_entry in req.allowed_enclaves {
            let trimmed = raw_entry.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed != "*" {
                validate_enclave_name(trimmed)?;
            }
            if seen_enclaves.insert(trimmed.to_owned()) {
                deduped_enclaves.push(trimmed.to_owned());
            }
        }

        validate_mint_caller_scope(req.role, &deduped_enclaves, caller)?;

        let created_at = Utc::now();
        let expires_at = match req.ttl_secs {
            Some(secs) => {
                let secs_i64 = i64::try_from(secs).map_err(|_| {
                    SahasraError::InvalidConfig(format!(
                        "RBAC token `ttl_secs` ({secs}) exceeds supported duration range"
                    ))
                })?;
                let delta = TimeDelta::try_seconds(secs_i64).ok_or_else(|| {
                    SahasraError::InvalidConfig(format!(
                        "RBAC token `ttl_secs` ({secs}) exceeds supported duration range"
                    ))
                })?;
                let expiry = created_at.checked_add_signed(delta).ok_or_else(|| {
                    SahasraError::InvalidConfig(format!(
                        "RBAC token `ttl_secs` ({secs}) overflows timestamp range"
                    ))
                })?;
                Some(expiry)
            }
            None => None,
        };

        let allowed_enclaves = deduped_enclaves;

        let principal_owned = principal.to_owned();
        let provider = self.write_provider();
        let existing_ids: BTreeSet<String> = provider
            .list_tokens()
            .into_iter()
            .map(|record| record.token_id)
            .collect();

        let mut seq = self.next_token_seq.fetch_add(1, Ordering::Relaxed);
        let token_id = loop {
            let candidate = format!("tok-{seq}");
            if !existing_ids.contains(&candidate) {
                break candidate;
            }
            seq = self.next_token_seq.fetch_add(1, Ordering::Relaxed);
        };

        let plaintext_token = generate_bearer_token(seq, &principal_owned);
        let record = ApiTokenRecord::from_plaintext_token(
            token_id.clone(),
            principal_owned.clone(),
            req.role,
            &plaintext_token,
            allowed_enclaves,
            created_at,
            expires_at,
        );
        provider.add_token(record.clone())?;
        drop(provider);

        let response = MintTokenResponse {
            token_id,
            principal: principal_owned,
            role: req.role,
            token: plaintext_token,
            created_at,
            expires_at,
        };
        Ok((response, record))
    }

    /// Hydrates persisted [`ApiTokenRecord`] entries into the provider and advances the token ID
    /// sequence counter past any restored `tok-<n>` identifiers.
    pub fn hydrate_tokens(&self, records: Vec<ApiTokenRecord>) -> SahasraResult<usize> {
        let count = records.len();
        let provider = self.write_provider();
        for record in records {
            if let Some(suffix) = record.token_id.strip_prefix("tok-")
                && let Ok(seq) = suffix.parse::<u64>()
            {
                self.next_token_seq
                    .fetch_max(seq.saturating_add(1), Ordering::Relaxed);
            }
            provider.upsert_token(record)?;
        }
        Ok(count)
    }

    /// Authenticates an optional `Authorization` / bearer credential at the current UTC time.
    pub fn authenticate(&self, credential: Option<&str>) -> SahasraResult<AuthContext> {
        self.read_provider().authenticate_at(credential, Utc::now())
    }

    /// Authenticates an optional `Authorization` / bearer credential and returns the matched
    /// [`ApiTokenRecord`] when authenticated by bearer token.
    pub fn authenticate_with_record(
        &self,
        credential: Option<&str>,
    ) -> SahasraResult<(AuthContext, Option<ApiTokenRecord>)> {
        self.read_provider()
            .authenticate_record_at(credential, Utc::now())
    }

    /// Authorizes an HTTP/WebSocket request against [`RbacPermission`] and optional `target_enclave`.
    ///
    /// - When `credential` is `Some(_)`, always verifies the bearer credential (even when
    ///   `strict_mode` is `false` or zero tokens exist), enforces `role.grants(permission)`, and
    ///   checks `record.allows_enclave(enclave)` when `target_enclave` is provided.
    /// - When `credential` is `None` and `strict_mode` is `true`, rejects with `PolicyDenied`.
    /// - When `credential` is `None` and `strict_mode` is `false`, falls back to local Community auth.
    pub fn authorize_request(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclave: Option<&str>,
    ) -> SahasraResult<AuthContext> {
        let targets: Vec<String> = target_enclave.map(ToOwned::to_owned).into_iter().collect();
        self.authorize_request_with_context(
            credential,
            permission,
            &targets,
            CallerSource::HumanLocal,
        )
        .map(|ctx| ctx.auth)
    }

    /// Authorizes an HTTP/WebSocket request against [`RbacPermission`] and ALL `target_enclaves`,
    /// returning the full [`RequestAuthContext`] (principal, allowed enclave scope, caller source).
    pub fn authorize_request_with_context(
        &self,
        credential: Option<&str>,
        permission: RbacPermission,
        target_enclaves: &[String],
        caller_source: CallerSource,
    ) -> SahasraResult<RequestAuthContext> {
        let Some(raw_cred) = credential else {
            if self.is_strict_mode() {
                return Err(SahasraError::PolicyDenied(
                    "bearer token required when require_rbac is enabled".to_owned(),
                ));
            }
            return Ok(RequestAuthContext::local_unscoped(
                AuthContext::local_community("local-user"),
                caller_source,
            ));
        };

        let (auth, record) = self.authenticate_with_record(Some(raw_cred))?;
        let role = auth.highest_role();
        if !role.grants(permission) {
            return Err(SahasraError::PolicyDenied(format!(
                "principal `{}` with role `{role}` lacks permission `{permission}` (requires `{}`)",
                auth.principal,
                permission.minimum_role()
            )));
        }

        let allowed_enclaves = record.as_ref().and_then(|rec| {
            if rec.allowed_enclaves.is_empty()
                || rec.allowed_enclaves.iter().any(|entry| entry == "*")
            {
                None
            } else {
                Some(rec.allowed_enclaves.clone())
            }
        });

        if let Some(rec) = record {
            for enclave in target_enclaves {
                if !rec.allows_enclave(enclave) {
                    return Err(SahasraError::PolicyDenied(format!(
                        "API token `{}` (principal `{}`) is not permitted to access enclave `{enclave}`",
                        rec.token_id, rec.principal
                    )));
                }
            }
        }

        Ok(RequestAuthContext {
            auth,
            allowed_enclaves,
            caller_source,
        })
    }

    /// Lists all stored [`ApiTokenRecord`] entries (hashes and metadata only; never plaintext).
    pub fn list_tokens(&self) -> Vec<ApiTokenRecord> {
        self.read_provider().list_tokens()
    }

    /// Marks the token matching `token_id` as revoked, returning `true` if a token was found.
    pub fn revoke_token(&self, token_id: &str) -> bool {
        self.write_provider().revoke_token(token_id.trim())
    }

    /// Marks the token matching `token_id` as revoked after verifying it falls within `caller`'s
    /// role and enclave scope.
    pub fn revoke_token_for_caller(
        &self,
        token_id: &str,
        caller: Option<&TokenCallerScope>,
    ) -> SahasraResult<bool> {
        self.write_provider()
            .revoke_token_if(token_id.trim(), |target| {
                let Some(scope) = caller else {
                    return Ok(());
                };
                if scope.can_manage_target_token(target) {
                    Ok(())
                } else {
                    Err(SahasraError::PolicyDenied(format!(
                        "caller with role `{}` is not permitted to revoke token `{}` (role `{}`)",
                        scope.role, target.token_id, target.role
                    )))
                }
            })
    }

    fn read_provider(&self) -> RwLockReadGuard<'_, BearerTokenAuthProvider> {
        self.provider.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_provider(&self) -> RwLockWriteGuard<'_, BearerTokenAuthProvider> {
        self.provider
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn generate_bearer_token(seq: u64, principal: &str) -> String {
    #[cfg(unix)]
    if let Ok(raw_bytes) = read_os_urandom_32() {
        return format!("shs_{}", encode_hex(&raw_bytes));
    }

    generate_fallback_bearer_token(seq, principal)
}

fn validate_mint_caller_scope(
    requested_role: RbacRole,
    deduped_enclaves: &[String],
    caller: Option<&TokenCallerScope>,
) -> SahasraResult<()> {
    let Some(scope) = caller else {
        return Ok(());
    };
    if requested_role > scope.role {
        return Err(SahasraError::PolicyDenied(format!(
            "caller with role `{}` cannot mint a token with higher role `{requested_role}`",
            scope.role
        )));
    }
    if scope.is_enclave_scoped() {
        if deduped_enclaves.is_empty() {
            return Err(SahasraError::PolicyDenied(
                "enclave-scoped caller must specify explicit `allowed_enclaves` within its own scope"
                    .to_owned(),
            ));
        }
        for enclave in deduped_enclaves {
            if enclave == "*" {
                return Err(SahasraError::PolicyDenied(
                    "enclave-scoped caller cannot mint a wildcard `*` enclave token".to_owned(),
                ));
            }
            if !scope.allows_enclave(enclave) {
                return Err(SahasraError::PolicyDenied(format!(
                    "caller is not permitted to mint a token for enclave `{enclave}`"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_os_urandom_32() -> std::io::Result<[u8; 32]> {
    use std::io::Read as _;

    let mut file = std::fs::File::open("/dev/urandom")?;
    let mut bytes = [0u8; 32];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn generate_fallback_bearer_token(seq: u64, principal: &str) -> String {
    let mut hasher_a = RandomState::new().build_hasher();
    hasher_a.write_u64(seq);
    hasher_a.write(principal.as_bytes());
    let rand_a = hasher_a.finish();

    let mut hasher_b = RandomState::new().build_hasher();
    hasher_b.write_u64(rand_a ^ 0x9e37_79b9_7f4a_7c15);
    hasher_b.write_u32(std::process::id());
    let rand_b = hasher_b.finish();

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |elapsed| elapsed.as_nanos());

    let mut material = Vec::with_capacity(64 + principal.len());
    material.extend_from_slice(&rand_a.to_be_bytes());
    material.extend_from_slice(&rand_b.to_be_bytes());
    material.extend_from_slice(&nanos.to_be_bytes());
    material.extend_from_slice(&std::process::id().to_be_bytes());
    material.extend_from_slice(&seq.to_be_bytes());
    material.extend_from_slice(principal.as_bytes());

    let digest = sha256_hex(&material);
    format!("shs_{digest}")
}

#[cfg(unix)]
fn encode_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

// -----------------------------------------------------------------------------
// 6. Commercial Plane — FleetManager
// -----------------------------------------------------------------------------

/// Request DTO for registering or updating a Cloud Hybrid worker node (`POST /v1/fleet/nodes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterFleetNodeRequest {
    pub node_id: String,
    pub region: String,
    pub endpoint_url: String,
    pub total_ram_mb: u64,
    #[serde(default)]
    pub used_ram_mb: u64,
    #[serde(default)]
    pub active_hands: u32,
    pub max_hands: u32,
    #[serde(default)]
    pub supported_engines: Vec<BrowserEngine>,
    #[serde(default)]
    pub health: CloudNodeHealth,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

/// Response DTO for removing a registered Cloud Hybrid worker node (`DELETE /v1/fleet/nodes/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteFleetNodeResponse {
    pub removed: bool,
    pub node_id: String,
}

/// Canonical alias for [`DeleteFleetNodeResponse`] returned by `DELETE /v1/fleet/nodes/{id}`.
pub type RemoveFleetNodeResponse = DeleteFleetNodeResponse;

/// Request DTO for evaluating a local-vs-cloud placement decision (`POST /v1/fleet/plan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPlanRequest {
    #[serde(default)]
    pub enclave: Option<String>,
    pub estimated_ram_mb: u64,
    #[serde(default)]
    pub mode: Option<OverflowMode>,
    #[serde(default)]
    pub preferred_region: Option<String>,
}

/// Thread-safe Cloud Hybrid fleet registry and placement facade wrapping [`CloudOverflowScheduler`].
#[derive(Debug, Default)]
pub struct FleetManager {
    scheduler: CloudOverflowScheduler,
}

impl FleetManager {
    /// Creates an empty [`FleetManager`].
    pub const fn new() -> Self {
        Self {
            scheduler: CloudOverflowScheduler::new(),
        }
    }

    /// Returns a reference to the underlying [`CloudOverflowScheduler`].
    pub const fn scheduler(&self) -> &CloudOverflowScheduler {
        &self.scheduler
    }

    /// Lists all registered Cloud Hybrid nodes in deterministic ascending `node_id` order.
    pub fn list_nodes(&self) -> Vec<CloudNodeSpec> {
        self.scheduler.list_nodes()
    }

    /// Captures a point-in-time [`FleetSnapshot`] summarizing fleet capacity, health, and load.
    pub fn snapshot(&self, mode: OverflowMode) -> FleetSnapshot {
        self.scheduler.snapshot(mode)
    }

    /// Validates and registers (or updates) a Cloud Hybrid worker node, returning its stored spec.
    pub fn register_node(&self, req: RegisterFleetNodeRequest) -> SahasraResult<CloudNodeSpec> {
        let spec = CloudNodeSpec {
            node_id: req.node_id.trim().to_owned(),
            region: req.region.trim().to_owned(),
            endpoint_url: req.endpoint_url.trim().to_owned(),
            total_ram_mb: req.total_ram_mb,
            used_ram_mb: req.used_ram_mb,
            active_hands: req.active_hands,
            max_hands: req.max_hands,
            supported_engines: req.supported_engines,
            health: req.health,
            labels: req.labels,
            last_heartbeat_at: Utc::now(),
        };
        self.scheduler.register_node(spec.clone())?;
        Ok(spec)
    }

    /// Hydrates persisted [`CloudNodeSpec`] records into the fleet scheduler.
    pub fn hydrate_nodes(&self, nodes: Vec<CloudNodeSpec>) -> SahasraResult<usize> {
        let count = nodes.len();
        for node in nodes {
            self.scheduler.register_node(node)?;
        }
        Ok(count)
    }

    /// Removes the node identified by `node_id` from the fleet registry.
    pub fn remove_node(&self, node_id: &str) -> DeleteFleetNodeResponse {
        let trimmed = node_id.trim();
        let removed = self.scheduler.remove_node(trimmed).is_some();
        DeleteFleetNodeResponse {
            removed,
            node_id: trimmed.to_owned(),
        }
    }

    /// Plans a local-vs-cloud placement decision enforcing Cloud Hybrid entitlements and budgets.
    pub fn plan_placement(
        &self,
        gate: &EntitlementGate,
        req: &FleetPlanRequest,
        default_enclave: &str,
        default_mode: OverflowMode,
        current_ram_mb: u64,
        max_ram_mb: u64,
    ) -> SahasraResult<FleetPlacementDecision> {
        let enclave = req
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(default_enclave)
            .to_owned();
        let mode = req.mode.unwrap_or(default_mode);
        let placement = PlacementRequest {
            enclave,
            estimated_ram_mb: req.estimated_ram_mb,
            current_ram_mb,
            max_ram_mb,
            mode,
        };
        self.scheduler
            .plan_placement(gate, &placement, req.preferred_region.as_deref())
    }
}

// -----------------------------------------------------------------------------
// 7. Unified Phase7EcosystemManager Facade
// -----------------------------------------------------------------------------

/// Unified Phase 4–7 ecosystem control-plane manager exposed to `sahasrad` backends and routes.
#[derive(Debug)]
pub struct Phase7EcosystemManager {
    license: LicenseManager,
    rbac: RbacManager,
    fleet: FleetManager,
    mock_desktop: Arc<MockDesktopBackend>,
    allow_live_desktop_mutations: AtomicBool,
    next_hand_seq: AtomicU64,
}

impl Default for Phase7EcosystemManager {
    fn default() -> Self {
        Self::new(EntitlementGate::community(), None)
    }
}

impl Phase7EcosystemManager {
    /// Creates a new [`Phase7EcosystemManager`] initialized with `initial_gate`, optional
    /// `license_path`, local-community RBAC defaults, an empty fleet registry, and a
    /// deterministic seeded [`MockDesktopBackend`].
    pub fn new(initial_gate: EntitlementGate, license_path: Option<String>) -> Self {
        Self {
            license: LicenseManager::new(initial_gate, license_path),
            rbac: RbacManager::new(),
            fleet: FleetManager::new(),
            mock_desktop: Arc::new(default_mock_desktop_backend()),
            allow_live_desktop_mutations: AtomicBool::new(false),
            next_hand_seq: AtomicU64::new(1),
        }
    }

    /// Configures whether live OS desktop mutations (`use_mock = false`) are permitted.
    pub fn with_allow_live_desktop_mutations(self, allow: bool) -> Self {
        self.set_allow_live_desktop_mutations(allow);
        self
    }

    /// Updates whether live OS desktop mutations (`use_mock = false`) are permitted at runtime.
    pub fn set_allow_live_desktop_mutations(&self, allow: bool) {
        self.allow_live_desktop_mutations
            .store(allow, Ordering::Release);
    }

    /// Returns whether live OS desktop mutations (`use_mock = false`) are currently permitted.
    pub fn allow_live_desktop_mutations(&self) -> bool {
        self.allow_live_desktop_mutations.load(Ordering::Acquire)
    }

    /// Configures strict bearer-token RBAC enforcement (`require_rbac`).
    pub fn with_require_rbac(self, require: bool) -> Self {
        self.set_require_rbac(require);
        self
    }

    /// Updates strict bearer-token RBAC enforcement (`require_rbac`) at runtime.
    pub fn set_require_rbac(&self, require: bool) {
        self.rbac.set_strict_mode(require);
    }

    /// Returns whether strict bearer-token RBAC enforcement (`require_rbac`) is currently enabled.
    pub fn require_rbac(&self) -> bool {
        self.rbac.is_strict_mode()
    }

    /// Returns a reference to the offline Ed25519 [`LicenseManager`].
    pub const fn license(&self) -> &LicenseManager {
        &self.license
    }

    /// Returns a reference to the bearer-token [`RbacManager`].
    pub const fn rbac(&self) -> &RbacManager {
        &self.rbac
    }

    /// Returns a reference to the Cloud Hybrid [`FleetManager`].
    pub const fn fleet(&self) -> &FleetManager {
        &self.fleet
    }

    /// Probes the Phase 5 Multi-Engine Capability Matrix against the live process environment.
    #[allow(clippy::unused_self)]
    pub fn engine_matrix(&self, chromium_bin_config: Option<&str>) -> EngineMatrixReport {
        sahasra_runtime::probe_engine_matrix(chromium_bin_config)
    }

    /// Produces an honest [`EnclaveIsolationReport`] combining host L3 capabilities,
    /// enclave preflight checks against `live_proxy_addr`, and a deterministic L3 plan.
    #[allow(clippy::unused_self)]
    pub fn enclave_isolation(
        &self,
        enclave_cfg: &EnclaveConfig,
        live_proxy_addr: Option<SocketAddr>,
    ) -> SahasraResult<EnclaveIsolationReport> {
        enclave_cfg.validate()?;

        let host_capabilities = sahasra_net::probe_l3_isolation_capabilities();
        let preflight =
            sahasra_net::verify_enclave_network_preflight(&enclave_cfg.network, live_proxy_addr);
        let plan_proxy_addr = live_proxy_addr
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], DEFAULT_PLAN_PROXY_PORT)));
        let l3_plan = sahasra_net::generate_l3_plan(
            &enclave_cfg.enclave.name,
            &enclave_cfg.network,
            plan_proxy_addr,
        )?;

        Ok(EnclaveIsolationReport {
            enclave: enclave_cfg.enclave.name.clone(),
            isolation_level: enclave_cfg.network.isolation_level,
            host_capabilities,
            preflight,
            l3_plan,
        })
    }

    /// Builds a redacted SHA-256 hash chain from `records`, verifies its integrity, and exports
    /// it as JSONL (default) or RFC 4180 CSV.
    #[allow(clippy::unused_self)]
    pub fn export_audit(
        &self,
        records: &[AuditRecord],
        query: &AuditExportQuery,
    ) -> SahasraResult<AuditExportResponse> {
        let format = match query
            .format
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => raw.to_ascii_lowercase(),
            None => "jsonl".to_owned(),
        };

        if format != "jsonl" && format != "csv" {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported audit export format `{format}`; expected `jsonl` or `csv`"
            )));
        }

        let enclave_filter = query
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());

        let filtered_owned: Option<Vec<AuditRecord>> =
            if enclave_filter.is_some() || query.limit.is_some_and(|limit| records.len() > limit) {
                let mut matched: Vec<AuditRecord> = records
                    .iter()
                    .filter(|record| enclave_filter.is_none_or(|name| record.enclave == name))
                    .cloned()
                    .collect();
                if let Some(limit) = query.limit
                    && matched.len() > limit
                {
                    let drop_count = matched.len() - limit;
                    matched.drain(..drop_count);
                }
                Some(matched)
            } else {
                None
            };

        let effective_records = filtered_owned.as_deref().unwrap_or(records);
        let chain = sahasra_vault::build_hash_chain(effective_records);
        let report = sahasra_vault::verify_hash_chain(&chain);
        let content = if format == "csv" {
            sahasra_vault::export_audit_csv(&chain)
        } else {
            sahasra_vault::export_audit_jsonl(&chain)
        };

        Ok(AuditExportResponse {
            format,
            count: chain.len(),
            chain_valid: report.is_valid(),
            head_hash: report.head_hash,
            content,
        })
    }

    /// Exports persisted [`sahasra_vault::SignedAuditEntry`] records in JSONL or RFC 4180 CSV
    /// format after verifying the full persisted hash chain against recomputed digests.
    ///
    /// Any out-of-band modification, deletion, or broken link in `entries` sets
    /// `chain_valid: false` even when the caller filters the exported view by enclave or limit.
    pub fn export_audit_signed(
        &self,
        entries: &[sahasra_vault::SignedAuditEntry],
        query: &AuditExportQuery,
        allowed_enclaves: Option<&[String]>,
        require_genesis: bool,
    ) -> SahasraResult<AuditExportResponse> {
        let format = match query
            .format
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => raw.to_ascii_lowercase(),
            None => "jsonl".to_owned(),
        };
        if format != "jsonl" && format != "csv" {
            return Err(SahasraError::InvalidConfig(format!(
                "unsupported audit export format `{format}`; expected `jsonl` or `csv`"
            )));
        }

        let full_report = sahasra_vault::verify_hash_chain_segment(entries, require_genesis);

        let enclave_filter = query
            .enclave
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());

        let is_scoped =
            allowed_enclaves.is_some_and(|allowed| !allowed.iter().any(|entry| entry == "*"));

        let mut filtered: Vec<sahasra_vault::SignedAuditEntry> = entries
            .iter()
            .filter(|entry| {
                if let Some(allowed) = allowed_enclaves
                    && is_scoped
                    && !allowed
                        .iter()
                        .any(|name| name == "*" || name == &entry.record.enclave)
                {
                    return false;
                }
                enclave_filter.is_none_or(|name| entry.record.enclave == name)
            })
            .cloned()
            .collect();

        if let Some(limit) = query.limit
            && filtered.len() > limit
        {
            let drop_count = filtered.len() - limit;
            filtered.drain(..drop_count);
        }

        let content = if format == "csv" {
            sahasra_vault::export_audit_csv(&filtered)
        } else {
            sahasra_vault::export_audit_jsonl(&filtered)
        };
        let head_hash = filtered.last().map(|entry| entry.entry_hash.clone());

        Ok(AuditExportResponse {
            format,
            count: filtered.len(),
            chain_valid: full_report.is_valid(),
            head_hash,
            content,
        })
    }

    /// Executes an Enclave-governed structured HTTP / REST / GraphQL request via [`ApiHand`].
    pub async fn invoke_api_hand(
        &self,
        enclave_cfg: EnclaveConfig,
        req: ApiHandInvokeRequest,
    ) -> SahasraResult<ApiResponseResult> {
        let hand_id = self.resolve_hand_id("api", req.hand_id);
        let hand = ApiHand::new(hand_id, enclave_cfg);
        hand.execute(&req.request).await
    }

    /// Executes an Enclave-governed MCP tool call over either [`MockMcpTransport`] (`req.mock`)
    /// or a spawned `stdio` MCP server, enforcing fail-closed policy and allowlist checks first.
    pub async fn call_mcp_hand(
        &self,
        enclave_cfg: EnclaveConfig,
        req: McpHandCallRequest,
    ) -> SahasraResult<McpToolCallResult> {
        let hand_id = self.resolve_hand_id("mcp", req.hand_id);
        let arguments = req.arguments.unwrap_or_else(|| serde_json::json!({}));

        if req.mock {
            let transport = MockMcpTransport::new();
            if req.allowed_tools.is_empty() {
                let tool = req.tool_name.trim();
                if !tool.is_empty() {
                    transport.add_tool(mock_mcp_tool_info(tool));
                }
            } else {
                for tool in &req.allowed_tools {
                    let trimmed = tool.trim();
                    if !trimmed.is_empty() {
                        transport.add_tool(mock_mcp_tool_info(trimmed));
                    }
                }
            }

            let hand = McpHand::new(hand_id, enclave_cfg, req.allowed_tools, Arc::new(transport));
            return hand.call_tool(&req.tool_name, arguments).await;
        }

        // Fail-closed checks BEFORE spawning any external subprocess.
        if enclave_cfg.policy.mode == EnclavePolicyMode::HumanOnly {
            return Err(SahasraError::PolicyDenied(format!(
                "enclave `{}` is in `human_only` mode and forbids spawning MCP Hand `{hand_id}`",
                enclave_cfg.enclave.name
            )));
        }
        if req.tool_name.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "MCP tool name must not be empty".to_owned(),
            ));
        }
        if !req.allowed_tools.is_empty()
            && !req
                .allowed_tools
                .iter()
                .any(|allowed| allowed == &req.tool_name)
        {
            return Err(SahasraError::PolicyDenied(format!(
                "MCP tool `{}` is not permitted by allowlist for Hand `{hand_id}` in enclave `{}`",
                req.tool_name, enclave_cfg.enclave.name
            )));
        }

        let command = req
            .server_command
            .as_deref()
            .map(str::trim)
            .filter(|cmd| !cmd.is_empty())
            .ok_or_else(|| {
                SahasraError::InvalidConfig(
                    "MCP call requires non-empty `server_command` when `mock` is false".to_owned(),
                )
            })?
            .to_owned();

        let cfg = McpServerConfig {
            command,
            args: req.server_args,
            env: BTreeMap::new(),
            enclave: enclave_cfg.enclave.name.clone(),
            request_timeout_ms: DEFAULT_MCP_REQUEST_TIMEOUT_MS,
            allowed_tools: req.allowed_tools,
        };
        let hand = McpHand::from_stdio_config(hand_id, enclave_cfg, &cfg)?;
        let _ = hand.initialize().await?;
        hand.call_tool(&req.tool_name, arguments).await
    }

    /// Executes a policy-guarded OS desktop inspection or GUI action via [`DesktopHand`].
    pub async fn execute_desktop_action(
        &self,
        enclave_cfg: EnclaveConfig,
        req: DesktopHandActionRequest,
    ) -> SahasraResult<DesktopActionResult> {
        self.execute_desktop_action_with_source(enclave_cfg, req, CallerSource::HumanLocal)
            .await
    }

    /// Executes a policy-guarded OS desktop inspection or GUI action via [`DesktopHand`] under
    /// the resolved [`CallerSource`].
    pub async fn execute_desktop_action_with_source(
        &self,
        enclave_cfg: EnclaveConfig,
        req: DesktopHandActionRequest,
        caller_source: CallerSource,
    ) -> SahasraResult<DesktopActionResult> {
        let hand_id = self.resolve_hand_id("desktop", req.hand_id);
        let backend: Arc<dyn DesktopBackend> = if req.use_mock {
            Arc::clone(&self.mock_desktop) as Arc<dyn DesktopBackend>
        } else {
            Arc::new(OsDesktopBackend::with_live_os_mutations(
                self.allow_live_desktop_mutations(),
            )) as Arc<dyn DesktopBackend>
        };
        let hand = DesktopHand::new(hand_id, enclave_cfg, backend);
        hand.execute(caller_source, &req.action, req.approved).await
    }

    fn resolve_hand_id(&self, prefix: &str, requested: Option<String>) -> HandId {
        if let Some(raw) = requested {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return if trimmed.len() == raw.len() {
                    HandId::new(raw)
                } else {
                    HandId::new(trimmed.to_owned())
                };
            }
        }

        let seq = self.next_hand_seq.fetch_add(1, Ordering::Relaxed);
        HandId::new(format!("{prefix}-h{seq}"))
    }
}

fn mock_mcp_tool_info(name: &str) -> McpToolInfo {
    McpToolInfo {
        name: name.to_owned(),
        description: Some(format!("Mock MCP tool `{name}`")),
        input_schema: serde_json::json!({ "type": "object" }),
    }
}

fn default_mock_desktop_backend() -> MockDesktopBackend {
    MockDesktopBackend::with_windows(vec![
        DesktopWindowInfo {
            window_id: "mock-win-1".to_owned(),
            app_name: "Sahasra Control Deck".to_owned(),
            title: "Sahasra Control Deck".to_owned(),
            bounds: DesktopRect {
                x: 64,
                y: 64,
                width: 1280,
                height: 800,
            },
            focused: true,
        },
        DesktopWindowInfo {
            window_id: "mock-win-2".to_owned(),
            app_name: "Notes".to_owned(),
            title: "Scratchpad".to_owned(),
            bounds: DesktopRect {
                x: 160,
                y: 120,
                width: 900,
                height: 640,
            },
            focused: false,
        },
    ])
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::SocketAddr;

    use sahasra_core::{ErrorCode, OverflowTarget, load_license_file};
    use sahasra_runtime::NATIVE_HTTP_ECO_ENGINE_ID;
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    /// Deterministic Ed25519 test verifying key (RFC 8032 public key for seed `[0x42; 32]`).
    const TEST_LICENSE_KEY_ID: &str = "test-ed25519-v1";
    const TEST_LICENSE_VK_B64: &str = "IVL40Zt5HSRFMkLhXy6rbLfP-ntqXtMAl5YOBpiB2xI";

    /// Real Ed25519-signed Pro license (`lic_test_pro_001`, expires 2099-12-31).
    const TEST_PRO_LICENSE_KEY: &str = "SAHASRA-LIC-V1.test-ed25519-v1.eyJsaWNlbnNlX2lkIjoibGljX3Rlc3RfcHJvXzAwMSIsImVkaXRpb24iOiJwcm8iLCJob2xkZXIiOiJwcm8tdGVzdGVyQHNhaGFzcmEuZGV2Iiwic2VhdHMiOjEsImlzc3VlZF9hdCI6IjIwMjYtMDEtMDFUMDA6MDA6MDBaIiwiZXhwaXJlc19hdCI6IjIwOTktMTItMzFUMjM6NTk6NTlaIiwiYWxsb3dlZF9mZWF0dXJlcyI6W10sIm1ham9yX3ZlcnNpb25fY2FwIjoxfQ.H-0gKZvjSQZ-T8UdG1l_rdHrAY5vH9cl2Caj0ZAaGxnxSVU4f2VPAi8gEJ3uxZ_hbbJR-X44FbDfvsg5he_dBw";

    /// Real Ed25519-signed CloudHybrid license (`lic_test_cloud_002`, 10 seats, expires 2099-12-31).
    const TEST_CLOUD_LICENSE_KEY: &str = "SAHASRA-LIC-V1.test-ed25519-v1.eyJsaWNlbnNlX2lkIjoibGljX3Rlc3RfY2xvdWRfMDAyIiwiZWRpdGlvbiI6ImNsb3VkX2h5YnJpZCIsImhvbGRlciI6ImNsb3VkLW9wc0BzYWhhc3JhLmRldiIsInNlYXRzIjoxMCwiaXNzdWVkX2F0IjoiMjAyNi0wMS0wMVQwMDowMDowMFoiLCJleHBpcmVzX2F0IjoiMjA5OS0xMi0zMVQyMzo1OTo1OVoiLCJhbGxvd2VkX2ZlYXR1cmVzIjpbXSwibWFqb3JfdmVyc2lvbl9jYXAiOm51bGx9.4D1OAlPXc077ToNQ3AoToOrmMw1Bg5CfJunPzO2WSoWicwoUi49cbzLvnygoH6rc-VS7EQzZhG-VHsr8OYjvCA";

    /// Real Ed25519-signed but expired Team license (`lic_test_expired_003`, expired 2020-01-01).
    const TEST_EXPIRED_LICENSE_KEY: &str = "SAHASRA-LIC-V1.test-ed25519-v1.eyJsaWNlbnNlX2lkIjoibGljX3Rlc3RfZXhwaXJlZF8wMDMiLCJlZGl0aW9uIjoidGVhbSIsImhvbGRlciI6ImV4cGlyZWRAc2FoYXNyYS5kZXYiLCJzZWF0cyI6NSwiaXNzdWVkX2F0IjoiMjAxOS0wMS0wMVQwMDowMDowMFoiLCJleHBpcmVzX2F0IjoiMjAyMC0wMS0wMVQwMDowMDowMFoiLCJhbGxvd2VkX2ZlYXR1cmVzIjpbXSwibWFqb3JfdmVyc2lvbl9jYXAiOm51bGx9.xMJLT_rsPiKq9_sSl8UtTsD-Koi7WIXbPm1gXAUadGE7N2XJaTK_bLlQcAjv7ANOWacNDcKVBH0WIig1RZ3FAw";

    #[test]
    fn engine_matrix_reports_builtin_native_http_eco_and_six_entries() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        let report = mgr.engine_matrix(None);

        assert_eq!(report.entries.len(), 6);
        let native = report
            .entry(NATIVE_HTTP_ECO_ENGINE_ID)
            .expect("native_http_eco must always be present");
        assert!(native.available);
        assert!(native.built_in);
        assert_eq!(native.license, "Apache-2.0");
    }

    #[test]
    fn enclave_isolation_reports_honest_preflight_and_deterministic_l3_plan() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        let mut enclave = EnclaveConfig::default_for("ops-prod");
        enclave.network.isolation_level = IsolationLevel::L2;
        enclave.network.disable_non_proxied_udp = true;

        // Without a live loopback proxy, L2 preflight honestly records loopback_proxy_addr as Fail
        // while the L3 plan still generates deterministically against the default loopback address.
        let without_proxy = mgr.enclave_isolation(&enclave, None).unwrap();
        assert_eq!(without_proxy.enclave, "ops-prod");
        assert_eq!(without_proxy.isolation_level, IsolationLevel::L2);
        assert!(!without_proxy.preflight.is_ok());
        assert_eq!(
            without_proxy.l3_plan.loopback_proxy_addr,
            SocketAddr::from(([127, 0, 0, 1], 18_080))
        );
        assert_eq!(
            without_proxy.l3_plan.linux_nftables_table,
            "sahasra_ops_prod"
        );

        // With an actual live loopback proxy, L2 preflight passes cleanly and the plan binds to it.
        let live_addr = SocketAddr::from(([127, 0, 0, 1], 29_443));
        let with_proxy = mgr.enclave_isolation(&enclave, Some(live_addr)).unwrap();
        assert!(with_proxy.preflight.is_ok());
        assert_eq!(with_proxy.l3_plan.loopback_proxy_addr, live_addr);
        assert_eq!(with_proxy.host_capabilities.os, std::env::consts::OS);

        // Invalid enclave config is rejected before probing.
        let mut invalid = EnclaveConfig::default_for("bad enclave name!");
        invalid.enclave.name = "bad enclave name!".to_owned();
        let err = mgr.enclave_isolation(&invalid, None).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);
    }

    #[test]
    fn export_audit_supports_jsonl_csv_invalid_format_and_secret_redaction() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        let records = vec![
            AuditRecord::new(
                "work",
                Some(HandId::new("h1")),
                "alice",
                "hand.navigate",
                "ok",
                json!({
                    "url": "https://user:topsecret@app.example.com/login",
                    "api_key": "sk-live-super-secret",
                    "note": "Authorization: Bearer my-jwt-secret-value",
                }),
            ),
            AuditRecord::new(
                "work",
                Some(HandId::new("h2")),
                "bob",
                "hand.act",
                "ok",
                json!({
                    "password": "hunter2",
                    "action": "click",
                }),
            ),
        ];

        // Default format -> jsonl
        let jsonl_res = mgr
            .export_audit(&records, &AuditExportQuery::default())
            .unwrap();
        assert_eq!(jsonl_res.format, "jsonl");
        assert_eq!(jsonl_res.count, 2);
        assert!(jsonl_res.chain_valid);
        assert!(jsonl_res.head_hash.is_some());
        assert!(!jsonl_res.content.contains("topsecret"));
        assert!(!jsonl_res.content.contains("sk-live-super-secret"));
        assert!(!jsonl_res.content.contains("my-jwt-secret-value"));
        assert!(!jsonl_res.content.contains("hunter2"));
        assert!(jsonl_res.content.contains("[REDACTED]"));

        // Verify exported JSONL entries round-trip and pass hash-chain verification.
        let parsed: Vec<sahasra_vault::SignedAuditEntry> = jsonl_res
            .content
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let verification = sahasra_vault::verify_hash_chain(&parsed);
        assert!(verification.is_valid());
        assert_eq!(verification.head_hash, jsonl_res.head_hash);

        // CSV format with mixed casing + whitespace
        let csv_res = mgr
            .export_audit(
                &records,
                &AuditExportQuery {
                    format: Some("  CSV ".to_owned()),
                    enclave: Some("work".to_owned()),
                    limit: Some(1),
                },
            )
            .unwrap();
        assert_eq!(csv_res.format, "csv");
        assert_eq!(csv_res.count, 1);
        assert!(csv_res.chain_valid);
        assert!(csv_res.content.starts_with(
            "sequence,id,timestamp,enclave,hand_id,actor,action,outcome,metadata_json,prev_hash,entry_hash\r\n"
        ));
        assert!(!csv_res.content.contains("hunter2"));
        assert!(csv_res.content.contains("[REDACTED]"));

        // Unsupported format -> InvalidConfig
        let bad_err = mgr
            .export_audit(
                &records,
                &AuditExportQuery {
                    format: Some("parquet".to_owned()),
                    ..AuditExportQuery::default()
                },
            )
            .unwrap_err();
        assert_eq!(bad_err.code(), ErrorCode::InvalidConfig);
    }

    #[tokio::test]
    async fn api_hand_blocks_disallowed_domain_before_connecting() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        let mut enclave = EnclaveConfig::default_for("restricted");
        enclave.network.allow_domains = vec!["allowed.example.com".to_owned()];

        let err = mgr
            .invoke_api_hand(
                enclave,
                ApiHandInvokeRequest {
                    enclave: Some("restricted".to_owned()),
                    hand_id: None,
                    request: ApiRequestSpec::get("http://blocked.evil.test/v1/secrets"),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::NetworkBlocked);
    }

    #[tokio::test]
    async fn mcp_hand_enforces_mock_allow_allowlist_deny_and_human_only_deny() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);

        // 1. Mock call allowed when tool is in allowlist
        let auto_enclave = EnclaveConfig::default_for("mcp-work");
        let ok_res = mgr
            .call_mcp_hand(
                auto_enclave.clone(),
                McpHandCallRequest {
                    enclave: Some("mcp-work".to_owned()),
                    hand_id: None,
                    server_command: None,
                    server_args: Vec::new(),
                    allowed_tools: vec!["search_docs".to_owned()],
                    mock: true,
                    tool_name: "search_docs".to_owned(),
                    arguments: Some(json!({ "query": "isolation" })),
                },
            )
            .await
            .unwrap();
        assert_eq!(ok_res.tool_name, "search_docs");
        assert!(!ok_res.is_error);
        assert!(ok_res.hand_id.as_str().starts_with("mcp-h"));

        // 2. Mock call denied when tool is outside fail-closed allowlist
        let denied_allowlist = mgr
            .call_mcp_hand(
                auto_enclave.clone(),
                McpHandCallRequest {
                    enclave: Some("mcp-work".to_owned()),
                    hand_id: Some("mcp-custom".to_owned()),
                    server_command: None,
                    server_args: Vec::new(),
                    allowed_tools: vec!["search_docs".to_owned()],
                    mock: true,
                    tool_name: "delete_records".to_owned(),
                    arguments: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(denied_allowlist.code(), ErrorCode::PolicyDenied);

        // 3. Mock call denied in human_only enclave
        let mut human_only = EnclaveConfig::default_for("personal-bank");
        human_only.policy.mode = EnclavePolicyMode::HumanOnly;
        let denied_human_only = mgr
            .call_mcp_hand(
                human_only,
                McpHandCallRequest {
                    enclave: Some("personal-bank".to_owned()),
                    hand_id: None,
                    server_command: None,
                    server_args: Vec::new(),
                    allowed_tools: Vec::new(),
                    mock: true,
                    tool_name: "search_docs".to_owned(),
                    arguments: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(denied_human_only.code(), ErrorCode::PolicyDenied);

        // 4. Non-mock fail-closed check rejects missing server_command without spawning
        let missing_cmd = mgr
            .call_mcp_hand(
                auto_enclave,
                McpHandCallRequest {
                    enclave: None,
                    hand_id: None,
                    server_command: None,
                    server_args: Vec::new(),
                    allowed_tools: vec!["search_docs".to_owned()],
                    mock: false,
                    tool_name: "search_docs".to_owned(),
                    arguments: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(missing_cmd.code(), ErrorCode::InvalidConfig);
    }

    #[tokio::test]
    async fn desktop_hand_enforces_mock_list_supervised_deny_and_approved_allow() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        let mut supervised = EnclaveConfig::default_for("desk-ops");
        supervised.policy.mode = EnclavePolicyMode::Supervised;

        // 1. Non-mutating ListWindows succeeds without approval on seeded mock desktop
        let list_res = mgr
            .execute_desktop_action(
                supervised.clone(),
                DesktopHandActionRequest {
                    enclave: Some("desk-ops".to_owned()),
                    hand_id: None,
                    approved: false,
                    use_mock: true,
                    action: DesktopAction::ListWindows,
                },
            )
            .await
            .unwrap();
        assert!(list_res.ok);
        assert_eq!(list_res.action_kind, "list_windows");
        assert_eq!(list_res.windows.len(), 2);
        assert_eq!(list_res.windows[0].app_name, "Sahasra Control Deck");
        assert!(list_res.windows[0].focused);
        assert_eq!(list_res.windows[1].app_name, "Notes");
        assert!(!list_res.windows[1].focused);

        // 2. Mutating Click denied in supervised enclave when approved == false
        let denied = mgr
            .execute_desktop_action(
                supervised.clone(),
                DesktopHandActionRequest {
                    enclave: Some("desk-ops".to_owned()),
                    hand_id: Some("desk-1".to_owned()),
                    approved: false,
                    use_mock: true,
                    action: DesktopAction::Click {
                        x: 200,
                        y: 150,
                        button: "left".to_owned(),
                    },
                },
            )
            .await
            .unwrap_err();
        assert_eq!(denied.code(), ErrorCode::PolicyDenied);

        // 3. Mutating Click allowed in supervised enclave when approved == true
        let allowed = mgr
            .execute_desktop_action(
                supervised,
                DesktopHandActionRequest {
                    enclave: Some("desk-ops".to_owned()),
                    hand_id: Some("desk-1".to_owned()),
                    approved: true,
                    use_mock: true,
                    action: DesktopAction::Click {
                        x: 200,
                        y: 150,
                        button: "left".to_owned(),
                    },
                },
            )
            .await
            .unwrap();
        assert!(allowed.ok);
        assert_eq!(allowed.hand_id, HandId::new("desk-1"));
        assert_eq!(allowed.action_kind, "click");
    }

    #[test]
    fn license_manager_real_ed25519_verify_activate_tamper_expiry_and_persistence() {
        let dir = tempdir().unwrap();
        let license_file = dir.path().join("license").join("sahasra.lic");
        let license_path_str = license_file.to_string_lossy().into_owned();

        let mgr = LicenseManager::new(EntitlementGate::community(), Some(license_path_str.clone()));
        assert_eq!(mgr.edition(), Edition::Community);

        // Redacted Debug check on LicenseKeyRequest
        let req_dbg = format!(
            "{:?}",
            LicenseKeyRequest {
                license_key: TEST_PRO_LICENSE_KEY.to_owned(),
            }
        );
        assert!(req_dbg.contains("[REDACTED]"));
        assert!(!req_dbg.contains("SAHASRA-LIC-V1"));

        // Before registering test verifying key, verification fails cleanly (untrusted key_id).
        let untrusted = mgr.verify_license(TEST_PRO_LICENSE_KEY);
        assert!(!untrusted.valid);
        assert!(untrusted.edition.is_none());
        assert!(untrusted.enabled_features.is_empty());
        assert!(
            untrusted
                .error
                .as_deref()
                .is_some_and(|msg| msg.contains("untrusted"))
        );

        // Register real Ed25519 verifying key and verify valid Pro license offline.
        mgr.register_key_b64(TEST_LICENSE_KEY_ID, TEST_LICENSE_VK_B64)
            .unwrap();
        let verified_pro = mgr.verify_license(TEST_PRO_LICENSE_KEY);
        assert!(
            verified_pro.valid,
            "unexpected error: {:?}",
            verified_pro.error
        );
        assert_eq!(verified_pro.edition, Some(Edition::Pro));
        assert_eq!(verified_pro.license_id.as_deref(), Some("lic_test_pro_001"));
        assert_eq!(
            verified_pro.holder.as_deref(),
            Some("pro-tester@sahasra.dev")
        );
        assert_eq!(verified_pro.seats, Some(1));
        assert!(verified_pro.expires_at.is_some());
        assert!(
            verified_pro
                .enabled_features
                .contains(&CommercialFeature::DeskAdvancedSwarmGrid)
        );
        assert!(verified_pro.error.is_none());

        // Verify does NOT mutate active edition.
        assert_eq!(mgr.edition(), Edition::Community);

        // Tampered signature must be rejected by real Ed25519 verify_strict.
        let mut tampered = TEST_PRO_LICENSE_KEY.to_owned();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        let tampered_res = mgr.verify_license(&tampered);
        assert!(!tampered_res.valid);
        assert!(tampered_res.error.is_some());
        assert_eq!(
            mgr.activate_license(&tampered).unwrap_err().code(),
            ErrorCode::InvalidLicense
        );
        assert!(!license_file.exists());

        // Expired but properly signed license must be rejected cleanly.
        let expired_res = mgr.verify_license(TEST_EXPIRED_LICENSE_KEY);
        assert!(!expired_res.valid);
        assert!(
            expired_res
                .error
                .as_deref()
                .is_some_and(|msg| msg.contains("expired"))
        );
        assert_eq!(
            mgr.activate_license(TEST_EXPIRED_LICENSE_KEY)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidLicense
        );

        // Activate CloudHybrid license -> persists file to disk and upgrades gate.
        let status = mgr.activate_license(TEST_CLOUD_LICENSE_KEY).unwrap();
        assert!(status.valid);
        assert_eq!(status.edition, Edition::CloudHybrid);
        assert_eq!(status.license_id.as_deref(), Some("lic_test_cloud_002"));
        assert_eq!(status.seats, 10);
        assert_eq!(
            status.license_path.as_deref(),
            Some(license_path_str.as_str())
        );
        assert!(
            status
                .enabled_features
                .contains(&CommercialFeature::CloudHandPoolOverflow)
        );
        assert_eq!(mgr.edition(), Edition::CloudHybrid);
        assert!(license_file.is_file());

        // Reload persisted file from disk and confirm exact match.
        let persisted = load_license_file(&license_file).unwrap();
        assert_eq!(persisted.to_license_text(), TEST_CLOUD_LICENSE_KEY);

        // Verify trusted-key env parser ignores blank/malformed entries and loads valid ones.
        let mut ring = LicenseKeyRing::new();
        load_trusted_keys_from_spec(
            &mut ring,
            &format!(
                " , malformed_entry , =empty , {TEST_LICENSE_KEY_ID} = {TEST_LICENSE_VK_B64} "
            ),
        );
        assert!(ring.get_key(TEST_LICENSE_KEY_ID).is_some());
    }

    #[test]
    fn rbac_manager_mints_shs_token_stores_only_sha256_and_authenticates() {
        let rbac = RbacManager::new();
        let local_auth = AuthContext::local_community("local-user");

        // Initially local UID mode with 0 tokens.
        let initial_status = rbac.status(&local_auth);
        assert!(!initial_status.enabled);
        assert_eq!(initial_status.mode, "local_uid");
        assert_eq!(initial_status.token_count, 0);
        assert_eq!(initial_status.current_principal, "local-user");

        // Validation: blank principal or zero TTL rejected.
        assert_eq!(
            rbac.mint_token(MintTokenRequest {
                principal: "   ".to_owned(),
                role: RbacRole::Operator,
                allowed_enclaves: Vec::new(),
                ttl_secs: None,
            })
            .unwrap_err()
            .code(),
            ErrorCode::InvalidConfig
        );
        assert_eq!(
            rbac.mint_token(MintTokenRequest {
                principal: "alice".to_owned(),
                role: RbacRole::Operator,
                allowed_enclaves: Vec::new(),
                ttl_secs: Some(0),
            })
            .unwrap_err()
            .code(),
            ErrorCode::InvalidConfig
        );

        // Mint valid operator token.
        let minted = rbac
            .mint_token(MintTokenRequest {
                principal: "alice@example.com".to_owned(),
                role: RbacRole::Operator,
                allowed_enclaves: vec!["work".to_owned()],
                ttl_secs: Some(3600),
            })
            .unwrap();
        assert!(minted.token.starts_with("shs_"));
        assert_eq!(minted.token.len(), 4 + 64);
        assert!(minted.expires_at.is_some());

        // Custom Debug must redact plaintext token.
        let dbg_out = format!("{minted:?}");
        assert!(dbg_out.contains("[REDACTED]"));
        assert!(!dbg_out.contains(&minted.token));

        // Stored record contains SHA-256 hex digest, never plaintext.
        let stored = rbac.list_tokens();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].token_id, minted.token_id);
        assert_eq!(
            stored[0].token_sha256_hex,
            sha256_hex(minted.token.as_bytes())
        );
        assert_ne!(stored[0].token_sha256_hex, minted.token);

        // When strict_mode is false, status honestly reports optional_bearer (enabled = false)
        // because anonymous local fallback is still permitted until strict_mode is enabled.
        let optional_status = rbac.status(&local_auth);
        assert!(!optional_status.enabled);
        assert_eq!(optional_status.mode, "optional_bearer");
        assert_eq!(optional_status.token_count, 1);

        // Once strict_mode is enabled, status transitions to enabled = true / bearer_rbac.
        rbac.set_strict_mode(true);
        let active_status = rbac.status(&local_auth);
        assert!(active_status.enabled);
        assert_eq!(active_status.mode, "bearer_rbac");
        assert_eq!(active_status.token_count, 1);
        rbac.set_strict_mode(false);

        // Plaintext bearer credential authenticates cleanly.
        let authed = rbac
            .authenticate(Some(&format!("Bearer {}", minted.token)))
            .unwrap();
        assert_eq!(authed.principal, "alice@example.com");
        assert_eq!(authed.roles, vec!["operator"]);

        // Missing or wrong token fails closed once tokens are configured.
        assert_eq!(
            rbac.authenticate(None).unwrap_err().code(),
            ErrorCode::PolicyDenied
        );
        assert_eq!(
            rbac.authenticate(Some("Bearer shs_wrong"))
                .unwrap_err()
                .code(),
            ErrorCode::PolicyDenied
        );

        // Revoking token invalidates future authentication.
        assert!(rbac.revoke_token(&minted.token_id));
        assert!(!rbac.revoke_token("nonexistent-token"));
        assert_eq!(
            rbac.authenticate(Some(&minted.token)).unwrap_err().code(),
            ErrorCode::PolicyDenied
        );

        // Fallback generator also produces well-formed 64-hex `shs_` tokens.
        let fallback = generate_fallback_bearer_token(99, "fallback-user");
        assert!(fallback.starts_with("shs_"));
        assert_eq!(fallback.len(), 4 + 64);
    }

    #[test]
    fn fleet_manager_register_list_snapshot_plan_entitlements_and_remove() {
        let mgr = Phase7EcosystemManager::new(EntitlementGate::community(), None);
        mgr.license()
            .register_key_b64(TEST_LICENSE_KEY_ID, TEST_LICENSE_VK_B64)
            .unwrap();

        let registered = mgr
            .fleet()
            .register_node(RegisterFleetNodeRequest {
                node_id: "node-us-1".to_owned(),
                region: "us-east-1".to_owned(),
                endpoint_url: "https://node-us-1.cloud.sahasra.internal:8443".to_owned(),
                total_ram_mb: 16_384,
                used_ram_mb: 2_048,
                active_hands: 2,
                max_hands: 16,
                supported_engines: vec![BrowserEngine::Chromium, BrowserEngine::Obscura],
                health: CloudNodeHealth::Healthy,
                labels: BTreeMap::from([("pool".to_owned(), "burst".to_owned())]),
            })
            .unwrap();
        assert_eq!(registered.node_id, "node-us-1");
        assert_eq!(mgr.fleet().list_nodes().len(), 1);

        let snap = mgr.fleet().snapshot(OverflowMode::CloudOnPressure);
        assert_eq!(snap.total_nodes, 1);
        assert_eq!(snap.healthy_nodes, 1);
        assert_eq!(snap.total_ram_mb, 16_384);
        assert_eq!(snap.used_ram_mb, 2_048);
        assert_eq!(snap.total_active_hands, 2);

        let plan_req = FleetPlanRequest {
            enclave: Some("swarm-burst".to_owned()),
            estimated_ram_mb: 512,
            mode: Some(OverflowMode::CloudOnPressure),
            preferred_region: Some("us-east-1".to_owned()),
        };

        // Under Community edition, local RAM overflow requires a CloudHybrid license.
        let community_gate = mgr.license().current_gate();
        let license_err = mgr
            .fleet()
            .plan_placement(
                &community_gate,
                &plan_req,
                "default",
                OverflowMode::LocalOnly,
                1_800,
                2_048,
            )
            .unwrap_err();
        assert_eq!(license_err.code(), ErrorCode::LicenseRequired);

        // Activate real CloudHybrid license -> placement overflows cleanly to `node-us-1`.
        mgr.license()
            .activate_license(TEST_CLOUD_LICENSE_KEY)
            .unwrap();
        let cloud_gate = mgr.license().current_gate();
        let decision = mgr
            .fleet()
            .plan_placement(
                &cloud_gate,
                &plan_req,
                "default",
                OverflowMode::LocalOnly,
                1_800,
                2_048,
            )
            .unwrap();
        assert_eq!(decision.target, OverflowTarget::Cloud);
        assert_eq!(decision.selected_node_id.as_deref(), Some("node-us-1"));
        assert_eq!(
            decision.selected_endpoint.as_deref(),
            Some("https://node-us-1.cloud.sahasra.internal:8443")
        );

        // Remove node and confirm idempotent second removal.
        let removed = mgr.fleet().remove_node("node-us-1");
        assert!(removed.removed);
        assert_eq!(removed.node_id, "node-us-1");
        assert!(mgr.fleet().list_nodes().is_empty());

        let removed_again = mgr.fleet().remove_node("node-us-1");
        assert!(!removed_again.removed);
    }
}
