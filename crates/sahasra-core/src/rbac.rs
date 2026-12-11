//! Role-Based Access Control (RBAC), pure-Rust FIPS 180-4 SHA-256 token hashing,
//! constant-time credential verification, and policy enforcement hooks for Sahasra Team/EE.

use std::fmt;
use std::str::FromStr;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::commercial::Edition;
use crate::config::EnclaveConfig;
use crate::error::SahasraError;
use crate::ext::{
    AuthContext, AuthProvider, CallerSource, DefaultPolicyHook, PolicyAction, PolicyDecision,
    PolicyEnforcementHook,
};

/// Initial hash values `H0..H7` per NIST FIPS 180-4 §5.3.3.
const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// Round constants `K0..K63` per NIST FIPS 180-4 §4.2.2.
const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Computes the FIPS 180-4 SHA-256 digest of `data` using pure safe Rust.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_INIT;

    let mut chunks = data.chunks_exact(64);
    for block in &mut chunks {
        sha256_compress(&mut state, block);
    }

    let remainder = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..remainder.len()].copy_from_slice(remainder);
    tail[remainder.len()] = 0x80;

    if remainder.len() >= 56 {
        sha256_compress(&mut state, &tail);
        tail = [0u8; 64];
    }

    let bit_len = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &tail);

    let mut digest = [0u8; 32];
    for (idx, word) in state.iter().enumerate() {
        let offset = idx * 4;
        digest[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Computes the 64-character lowercase hexadecimal SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Compares two byte slices in constant time with respect to their contents.
///
/// Returns `false` immediately on length mismatch; otherwise XOR-folds across
/// every byte pair without short-circuiting.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }

    let mut diff = 0u8;
    for (&lhs, &rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }
    std::hint::black_box(diff) == 0
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8]) {
    let mut schedule = [0u32; 64];
    for (idx, slot) in schedule.iter_mut().take(16).enumerate() {
        let offset = idx * 4;
        *slot = u32::from_be_bytes([
            block[offset],
            block[offset + 1],
            block[offset + 2],
            block[offset + 3],
        ]);
    }
    for idx in 16..64 {
        let sigma0 = schedule[idx - 15].rotate_right(7)
            ^ schedule[idx - 15].rotate_right(18)
            ^ (schedule[idx - 15] >> 3);
        let sigma1 = schedule[idx - 2].rotate_right(17)
            ^ schedule[idx - 2].rotate_right(19)
            ^ (schedule[idx - 2] >> 10);
        schedule[idx] = schedule[idx - 16]
            .wrapping_add(sigma0)
            .wrapping_add(schedule[idx - 7])
            .wrapping_add(sigma1);
    }

    let [
        mut reg_a,
        mut reg_b,
        mut reg_c,
        mut reg_d,
        mut reg_e,
        mut reg_f,
        mut reg_g,
        mut reg_h,
    ] = *state;

    for idx in 0..64 {
        let sum1 = reg_e.rotate_right(6) ^ reg_e.rotate_right(11) ^ reg_e.rotate_right(25);
        let choice = (reg_e & reg_f) ^ ((!reg_e) & reg_g);
        let temp1 = reg_h
            .wrapping_add(sum1)
            .wrapping_add(choice)
            .wrapping_add(SHA256_K[idx])
            .wrapping_add(schedule[idx]);
        let sum0 = reg_a.rotate_right(2) ^ reg_a.rotate_right(13) ^ reg_a.rotate_right(22);
        let majority = (reg_a & reg_b) ^ (reg_a & reg_c) ^ (reg_b & reg_c);
        let temp2 = sum0.wrapping_add(majority);

        reg_h = reg_g;
        reg_g = reg_f;
        reg_f = reg_e;
        reg_e = reg_d.wrapping_add(temp1);
        reg_d = reg_c;
        reg_c = reg_b;
        reg_b = reg_a;
        reg_a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(reg_a);
    state[1] = state[1].wrapping_add(reg_b);
    state[2] = state[2].wrapping_add(reg_c);
    state[3] = state[3].wrapping_add(reg_d);
    state[4] = state[4].wrapping_add(reg_e);
    state[5] = state[5].wrapping_add(reg_f);
    state[6] = state[6].wrapping_add(reg_g);
    state[7] = state[7].wrapping_add(reg_h);
}

/// Hierarchical RBAC role ladder (`Viewer < Operator < Admin < Owner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RbacRole {
    /// Read-only inspection of hands, enclaves, audit records, fleet, and license status.
    Viewer,
    /// Interactive and automated hand execution, takeover, DAG runs/approvals, and multi-cursor sync.
    Operator,
    /// Administrative governance over enclaves, audit export, fleet nodes, licenses, and API tokens.
    Admin,
    /// Full unrestricted control across all Sahasra operations.
    Owner,
}

impl RbacRole {
    /// Returns the canonical `snake_case` name of this role.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
            Self::Owner => "owner",
        }
    }

    /// Parses a role name after trimming whitespace and folding ASCII case.
    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "viewer" => Some(Self::Viewer),
            "operator" => Some(Self::Operator),
            "admin" => Some(Self::Admin),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    /// Returns `true` if this role satisfies the minimum role required by `permission`.
    pub const fn grants(self, permission: RbacPermission) -> bool {
        self.rank() >= permission.minimum_role().rank()
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Viewer => 0,
            Self::Operator => 1,
            Self::Admin => 2,
            Self::Owner => 3,
        }
    }
}

impl fmt::Display for RbacRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RbacRole {
    type Err = SahasraError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_str_loose(s).ok_or_else(|| {
            SahasraError::InvalidConfig(format!(
                "unknown RBAC role `{}`; expected one of viewer, operator, admin, owner",
                s.trim()
            ))
        })
    }
}

/// Fine-grained capabilities guarded by [`RbacRole`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RbacPermission {
    // Viewer level
    ReadHands,
    ReadEnclaves,
    ReadAudit,
    ReadFleet,
    ReadLicense,

    // Operator level
    ManageHands,
    TakeoverHand,
    RunDag,
    ApproveDag,
    MultiCursorSync,

    // Admin level
    ManageEnclaves,
    ExportAudit,
    ManageFleet,
    ManageLicense,
    ManageTokens,
}

impl RbacPermission {
    /// Complete static list of all defined [`RbacPermission`] variants.
    pub const ALL: [Self; 15] = [
        Self::ReadHands,
        Self::ReadEnclaves,
        Self::ReadAudit,
        Self::ReadFleet,
        Self::ReadLicense,
        Self::ManageHands,
        Self::TakeoverHand,
        Self::RunDag,
        Self::ApproveDag,
        Self::MultiCursorSync,
        Self::ManageEnclaves,
        Self::ExportAudit,
        Self::ManageFleet,
        Self::ManageLicense,
        Self::ManageTokens,
    ];

    /// Returns the canonical `snake_case` identifier of this permission.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadHands => "read_hands",
            Self::ReadEnclaves => "read_enclaves",
            Self::ReadAudit => "read_audit",
            Self::ReadFleet => "read_fleet",
            Self::ReadLicense => "read_license",
            Self::ManageHands => "manage_hands",
            Self::TakeoverHand => "takeover_hand",
            Self::RunDag => "run_dag",
            Self::ApproveDag => "approve_dag",
            Self::MultiCursorSync => "multi_cursor_sync",
            Self::ManageEnclaves => "manage_enclaves",
            Self::ExportAudit => "export_audit",
            Self::ManageFleet => "manage_fleet",
            Self::ManageLicense => "manage_license",
            Self::ManageTokens => "manage_tokens",
        }
    }

    /// Returns the minimum [`RbacRole`] required to hold this permission.
    pub const fn minimum_role(self) -> RbacRole {
        match self {
            Self::ReadHands
            | Self::ReadEnclaves
            | Self::ReadAudit
            | Self::ReadFleet
            | Self::ReadLicense => RbacRole::Viewer,
            Self::ManageHands
            | Self::TakeoverHand
            | Self::RunDag
            | Self::ApproveDag
            | Self::MultiCursorSync => RbacRole::Operator,
            Self::ManageEnclaves
            | Self::ExportAudit
            | Self::ManageFleet
            | Self::ManageLicense
            | Self::ManageTokens => RbacRole::Admin,
        }
    }
}

impl fmt::Display for RbacPermission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Scans [`AuthContext::roles`] with [`RbacRole::from_str_loose`] and returns the highest recognized role.
pub fn try_resolve_highest_role(auth: &AuthContext) -> Option<RbacRole> {
    auth.roles
        .iter()
        .filter_map(|role| RbacRole::from_str_loose(role))
        .max()
}

/// Resolves the highest recognized [`RbacRole`] on `auth`, defaulting to [`RbacRole::Viewer`].
pub fn resolve_highest_role(auth: &AuthContext) -> RbacRole {
    try_resolve_highest_role(auth).unwrap_or(RbacRole::Viewer)
}

impl AuthContext {
    /// Returns the highest recognized [`RbacRole`] in [`Self::roles`], defaulting to [`RbacRole::Viewer`].
    pub fn highest_role(&self) -> RbacRole {
        resolve_highest_role(self)
    }
}

/// Stored metadata and SHA-256 digest for a Team/EE bearer API token.
///
/// Plaintext bearer secrets are never stored in this record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiTokenRecord {
    pub token_id: String,
    pub principal: String,
    pub role: RbacRole,
    pub token_sha256_hex: String,
    #[serde(default)]
    pub allowed_enclaves: Vec<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub revoked: bool,
}

impl ApiTokenRecord {
    /// Creates a new [`ApiTokenRecord`] by hashing `plaintext_token` with [`sha256_hex`].
    ///
    /// The plaintext secret is discarded immediately and never persisted in the returned record.
    pub fn from_plaintext_token(
        token_id: impl Into<String>,
        principal: impl Into<String>,
        role: RbacRole,
        plaintext_token: &str,
        allowed_enclaves: Vec<String>,
        created_at: DateTime<Utc>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            token_id: token_id.into(),
            principal: principal.into(),
            role,
            token_sha256_hex: sha256_hex(plaintext_token.as_bytes()),
            allowed_enclaves,
            created_at,
            expires_at,
            revoked: false,
        }
    }

    /// Returns `true` if the token has an expiry timestamp at or before `now`.
    pub fn is_expired_at(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|expires_at| now >= expires_at)
    }

    /// Returns `true` if the token is neither revoked nor expired at `now`.
    pub fn is_active_at(&self, now: DateTime<Utc>) -> bool {
        !self.revoked && !self.is_expired_at(now)
    }

    /// Returns `true` if `enclave` is permitted by [`Self::allowed_enclaves`].
    ///
    /// An empty allowlist grants access to all enclaves; otherwise either an exact
    /// match or the wildcard `"*"` must be present.
    pub fn allows_enclave(&self, enclave: &str) -> bool {
        self.allowed_enclaves.is_empty()
            || self
                .allowed_enclaves
                .iter()
                .any(|allowed| allowed == "*" || allowed == enclave)
    }

    /// Verifies `plaintext` against [`Self::token_sha256_hex`] using [`ct_eq`].
    pub fn matches_plaintext(&self, plaintext: &str) -> bool {
        let candidate = sha256_hex(plaintext.as_bytes());
        let stored = self.token_sha256_hex.trim().to_ascii_lowercase();
        ct_eq(candidate.as_bytes(), stored.as_bytes())
    }
}

/// Bearer-token [`AuthProvider`] backed by SHA-256 digests and constant-time comparison.
#[derive(Debug)]
pub struct BearerTokenAuthProvider {
    tokens: RwLock<Vec<ApiTokenRecord>>,
    fallback_local_community: bool,
}

impl Default for BearerTokenAuthProvider {
    fn default() -> Self {
        Self::community_fallback()
    }
}

impl BearerTokenAuthProvider {
    /// Creates a new [`BearerTokenAuthProvider`] with the given token records and fallback mode.
    pub const fn new(tokens: Vec<ApiTokenRecord>, fallback_local_community: bool) -> Self {
        Self {
            tokens: RwLock::new(tokens),
            fallback_local_community,
        }
    }

    /// Creates a provider with no tokens that falls back to local Community Edition auth when unauthenticated.
    pub const fn community_fallback() -> Self {
        Self::new(Vec::new(), true)
    }

    /// Creates a strict Team/EE provider that never falls back to unauthenticated local access.
    pub const fn team_strict(tokens: Vec<ApiTokenRecord>) -> Self {
        Self::new(tokens, false)
    }

    /// Validates and registers a new [`ApiTokenRecord`].
    pub fn add_token(&self, record: ApiTokenRecord) -> Result<(), SahasraError> {
        let record = normalize_token_record(record)?;
        let mut tokens = self.write_tokens();
        if tokens
            .iter()
            .any(|existing| existing.token_id == record.token_id)
        {
            return Err(SahasraError::InvalidConfig(format!(
                "duplicate API token_id `{}`",
                record.token_id
            )));
        }

        tokens.push(record);
        Ok(())
    }

    /// Inserts or updates a persisted [`ApiTokenRecord`] during startup hydration or rotation.
    pub fn upsert_token(&self, record: ApiTokenRecord) -> Result<(), SahasraError> {
        let record = normalize_token_record(record)?;
        let mut tokens = self.write_tokens();
        if let Some(existing) = tokens
            .iter_mut()
            .find(|existing| existing.token_id == record.token_id)
        {
            *existing = record;
        } else {
            tokens.push(record);
        }
        Ok(())
    }

    /// Marks any stored token with `token_id` as revoked, returning `true` if one was found.
    pub fn revoke_token(&self, token_id: &str) -> bool {
        let mut tokens = self.write_tokens();
        let mut found = false;
        for record in tokens.iter_mut() {
            if record.token_id == token_id {
                record.revoked = true;
                found = true;
            }
        }
        found
    }

    /// Atomically checks authorization with `authorize` against the matching token (if any) and
    /// marks it revoked under the write lock. Returns `Ok(false)` when no matching token exists.
    pub fn revoke_token_if<F>(&self, token_id: &str, authorize: F) -> Result<bool, SahasraError>
    where
        F: Fn(&ApiTokenRecord) -> Result<(), SahasraError>,
    {
        let mut tokens = self.write_tokens();
        let mut matched_indices = Vec::new();
        for (idx, record) in tokens.iter().enumerate() {
            if record.token_id == token_id {
                authorize(record)?;
                matched_indices.push(idx);
            }
        }
        if matched_indices.is_empty() {
            return Ok(false);
        }
        for idx in matched_indices {
            tokens[idx].revoked = true;
        }
        Ok(true)
    }

    /// Returns a cloned snapshot of all registered [`ApiTokenRecord`] entries.
    pub fn list_tokens(&self) -> Vec<ApiTokenRecord> {
        self.read_tokens().clone()
    }

    /// Authenticates `credential` at `now` and returns both [`AuthContext`] and the matched
    /// [`ApiTokenRecord`] (if authenticated via bearer token rather than local Community fallback).
    pub fn authenticate_record_at(
        &self,
        credential: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(AuthContext, Option<ApiTokenRecord>), SahasraError> {
        let Some(raw_credential) = credential else {
            let tokens = self.read_tokens();
            if self.fallback_local_community && tokens.is_empty() {
                return Ok((AuthContext::local_community("local-user"), None));
            }
            return Err(SahasraError::PolicyDenied(
                "missing bearer token credential".to_owned(),
            ));
        };

        let Some(secret) = extract_bearer_secret(raw_credential) else {
            return Err(SahasraError::PolicyDenied(
                "empty bearer token credential".to_owned(),
            ));
        };

        let candidate_digest = sha256_hex(secret.as_bytes());
        let tokens = self.read_tokens();

        // Compare against every record in constant time without early return.
        let mut matched: Option<&ApiTokenRecord> = None;
        for record in tokens.iter() {
            let stored = record.token_sha256_hex.trim().to_ascii_lowercase();
            let is_match = ct_eq(candidate_digest.as_bytes(), stored.as_bytes());
            if is_match && matched.is_none() {
                matched = Some(record);
            }
        }

        let Some(record) = matched else {
            return Err(SahasraError::PolicyDenied(
                "invalid bearer token credential".to_owned(),
            ));
        };

        if record.revoked {
            return Err(SahasraError::PolicyDenied(format!(
                "API token `{}` has been revoked",
                record.token_id
            )));
        }

        if record.is_expired_at(now) {
            return Err(SahasraError::PolicyDenied(format!(
                "API token `{}` has expired",
                record.token_id
            )));
        }

        Ok((
            AuthContext {
                principal: record.principal.clone(),
                roles: vec![record.role.as_str().to_owned()],
                edition: Edition::Team,
            },
            Some(record.clone()),
        ))
    }

    /// Authenticates `credential` at the specified `now` timestamp.
    pub fn authenticate_at(
        &self,
        credential: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<AuthContext, SahasraError> {
        self.authenticate_record_at(credential, now)
            .map(|(auth, _)| auth)
    }

    fn read_tokens(&self) -> RwLockReadGuard<'_, Vec<ApiTokenRecord>> {
        self.tokens.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_tokens(&self) -> RwLockWriteGuard<'_, Vec<ApiTokenRecord>> {
        self.tokens.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl AuthProvider for BearerTokenAuthProvider {
    async fn authenticate(&self, credential: Option<&str>) -> Result<AuthContext, SahasraError> {
        self.authenticate_at(credential, Utc::now())
    }
}

fn normalize_token_record(mut record: ApiTokenRecord) -> Result<ApiTokenRecord, SahasraError> {
    if record.token_id.trim().is_empty() {
        return Err(SahasraError::InvalidConfig(
            "API token_id must not be empty".to_owned(),
        ));
    }
    if record.principal.trim().is_empty() {
        return Err(SahasraError::InvalidConfig(
            "API token principal must not be empty".to_owned(),
        ));
    }

    let normalized_hash = record.token_sha256_hex.trim().to_ascii_lowercase();
    if normalized_hash.len() != 64 || !normalized_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SahasraError::InvalidConfig(
            "API token_sha256_hex must be a 64-character hexadecimal SHA-256 digest".to_owned(),
        ));
    }
    record.token_sha256_hex = normalized_hash;
    Ok(record)
}

fn extract_bearer_secret(raw: &str) -> Option<&str> {
    let start_trimmed = raw.trim_start();
    let secret = if start_trimmed.len() >= 7
        && start_trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"bearer ")
    {
        start_trimmed[7..].trim()
    } else {
        start_trimmed.trim()
    };

    if secret.is_empty() {
        None
    } else {
        Some(secret)
    }
}

/// Maps a [`PolicyAction`] to the [`RbacPermission`] required to perform it.
pub const fn required_permission_for_action(action: &PolicyAction) -> RbacPermission {
    match action {
        PolicyAction::ListEnclave => RbacPermission::ReadEnclaves,
        PolicyAction::CreateHand
        | PolicyAction::Navigate { .. }
        | PolicyAction::ExecuteAction { .. } => RbacPermission::ManageHands,
        PolicyAction::Takeover => RbacPermission::TakeoverHand,
        PolicyAction::MultiCursorSync => RbacPermission::MultiCursorSync,
    }
}

/// [`PolicyEnforcementHook`] decorator that enforces [`RbacRole`] permissions before
/// delegating to an inner hook (defaulting to [`DefaultPolicyHook`]).
#[derive(Debug, Clone)]
pub struct RbacPolicyHook<H = DefaultPolicyHook> {
    inner: H,
}

impl Default for RbacPolicyHook<DefaultPolicyHook> {
    fn default() -> Self {
        Self::new(DefaultPolicyHook)
    }
}

impl<H> RbacPolicyHook<H> {
    /// Wraps `inner` with RBAC permission checks.
    pub const fn new(inner: H) -> Self {
        Self { inner }
    }

    /// Returns a reference to the wrapped inner [`PolicyEnforcementHook`].
    pub const fn inner(&self) -> &H {
        &self.inner
    }
}

impl RbacPolicyHook<DefaultPolicyHook> {
    /// Maps a [`PolicyAction`] to the [`RbacPermission`] required to perform it.
    pub const fn required_permission_for_action(action: &PolicyAction) -> RbacPermission {
        required_permission_for_action(action)
    }
}

#[async_trait]
impl<H: PolicyEnforcementHook> PolicyEnforcementHook for RbacPolicyHook<H> {
    fn is_enclave_visible(&self, source: CallerSource, enclave: &EnclaveConfig) -> bool {
        self.inner.is_enclave_visible(source, enclave)
    }

    async fn evaluate(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        enclave: &EnclaveConfig,
        action: &PolicyAction,
    ) -> Result<PolicyDecision, SahasraError> {
        let required = required_permission_for_action(action);
        let Some(role) = try_resolve_highest_role(auth) else {
            return Err(SahasraError::PolicyDenied(format!(
                "principal `{}` has no recognized RBAC role for permission `{required}` on enclave `{}`",
                auth.principal, enclave.enclave.name
            )));
        };

        if !role.grants(required) {
            return Err(SahasraError::PolicyDenied(format!(
                "principal `{}` with role `{role}` lacks permission `{required}` (requires `{}`) on enclave `{}`",
                auth.principal,
                required.minimum_role(),
                enclave.enclave.name
            )));
        }

        self.inner.evaluate(auth, source, enclave, action).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    use chrono::Duration;

    use super::*;
    use crate::domain::EnclavePolicyMode;
    use crate::error::ErrorCode;

    struct NoopWake;

    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }

    fn poll_ready<F: Future>(future: F) -> F::Output {
        let waker = Waker::from(Arc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        let mut pinned = pin!(future);
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("expected zero-IO future to resolve immediately"),
        }
    }

    fn auth_with_roles(principal: &str, roles: &[&str]) -> AuthContext {
        AuthContext {
            principal: principal.to_owned(),
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            edition: Edition::Team,
        }
    }

    #[test]
    fn sha256_matches_official_nist_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let one_million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&one_million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );

        let digest_bytes = sha256_bytes(b"abc");
        assert_eq!(digest_bytes.len(), 32);
        assert_eq!(digest_bytes[0], 0xba);
        assert_eq!(digest_bytes[1], 0x78);
        assert_eq!(digest_bytes[31], 0xad);
    }

    #[test]
    fn sha256_handles_padding_boundaries() {
        // 55 bytes -> single padded block
        assert_eq!(
            sha256_hex(&[b'x'; 55]),
            "d5e285683cd4efc02d021a5c62014694958901005d6f71e89e0989fac77e4072"
        );
        // 56 bytes -> spills length into second padded block
        assert_eq!(
            sha256_hex(&[b'x'; 56]),
            "04c26261370ee7541549d16dee320c723e3fd14671e66a099afe0a377c16888e"
        );
        // 63 bytes -> 0x80 at final byte of first block, length in second block
        assert_eq!(
            sha256_hex(&[b'x'; 63]),
            "75220b47218278e656f2013bb8f0c455a25eaf01e86c64924e9d48d89776d6f2"
        );
        // 64 bytes -> full block + separate padding block
        assert_eq!(
            sha256_hex(&[b'x'; 64]),
            "7ce100971f64e7001e8fe5a51973ecdfe1ced42befe7ee8d5fd6219506b5393c"
        );
    }

    #[test]
    fn ct_eq_covers_equal_single_bit_diffs_lengths_and_empty() {
        assert!(ct_eq(&[], &[]));
        assert!(!ct_eq(&[], &[0]));
        assert!(!ct_eq(&[0], &[]));
        assert!(!ct_eq(b"short", b"shorter"));
        assert!(ct_eq(b"sahasra-secret-token", b"sahasra-secret-token"));

        let base = [0x5au8; 32];
        assert!(ct_eq(&base, &base));

        // Single-bit diff at start
        let mut diff_start = base;
        diff_start[0] ^= 0x01;
        assert!(!ct_eq(&base, &diff_start));

        // Single-bit diff in middle
        let mut diff_middle = base;
        diff_middle[16] ^= 0x10;
        assert!(!ct_eq(&base, &diff_middle));

        // Single-bit diff at end
        let mut diff_end = base;
        diff_end[31] ^= 0x80;
        assert!(!ct_eq(&base, &diff_end));
    }

    #[test]
    fn rbac_role_ordering_parsing_and_complete_permission_matrix() {
        assert!(RbacRole::Viewer < RbacRole::Operator);
        assert!(RbacRole::Operator < RbacRole::Admin);
        assert!(RbacRole::Admin < RbacRole::Owner);

        assert_eq!(RbacRole::from_str_loose("viewer"), Some(RbacRole::Viewer));
        assert_eq!(
            RbacRole::from_str_loose("  OpErAtOr \t"),
            Some(RbacRole::Operator)
        );
        assert_eq!(RbacRole::from_str_loose("ADMIN"), Some(RbacRole::Admin));
        assert_eq!(RbacRole::from_str_loose("Owner\n"), Some(RbacRole::Owner));
        assert_eq!(RbacRole::from_str_loose("superuser"), None);
        assert_eq!(RbacRole::from_str_loose(""), None);

        assert_eq!(RbacRole::from_str("admin").unwrap(), RbacRole::Admin);
        let invalid_role = RbacRole::from_str("root").unwrap_err();
        assert_eq!(invalid_role.code(), ErrorCode::InvalidConfig);

        let all_roles = [
            RbacRole::Viewer,
            RbacRole::Operator,
            RbacRole::Admin,
            RbacRole::Owner,
        ];
        assert_eq!(RbacPermission::ALL.len(), 15);

        let viewer_perms = [
            RbacPermission::ReadHands,
            RbacPermission::ReadEnclaves,
            RbacPermission::ReadAudit,
            RbacPermission::ReadFleet,
            RbacPermission::ReadLicense,
        ];
        let operator_perms = [
            RbacPermission::ManageHands,
            RbacPermission::TakeoverHand,
            RbacPermission::RunDag,
            RbacPermission::ApproveDag,
            RbacPermission::MultiCursorSync,
        ];
        let admin_perms = [
            RbacPermission::ManageEnclaves,
            RbacPermission::ExportAudit,
            RbacPermission::ManageFleet,
            RbacPermission::ManageLicense,
            RbacPermission::ManageTokens,
        ];

        for perm in RbacPermission::ALL {
            let expected_min = if viewer_perms.contains(&perm) {
                RbacRole::Viewer
            } else if operator_perms.contains(&perm) {
                RbacRole::Operator
            } else {
                assert!(admin_perms.contains(&perm));
                RbacRole::Admin
            };
            assert_eq!(perm.minimum_role(), expected_min);

            let serialized = serde_json::to_string(&perm).unwrap();
            assert_eq!(serialized, format!("\"{}\"", perm.as_str()));
            assert_eq!(perm.to_string(), perm.as_str());
            let roundtrip: RbacPermission = serde_json::from_str(&serialized).unwrap();
            assert_eq!(roundtrip, perm);

            for role in all_roles {
                assert_eq!(role.grants(perm), role >= expected_min);
            }
            assert!(RbacRole::Owner.grants(perm));
        }

        for role in all_roles {
            let serialized = serde_json::to_string(&role).unwrap();
            assert_eq!(serialized, format!("\"{}\"", role.as_str()));
            assert_eq!(role.to_string(), role.as_str());
            let roundtrip: RbacRole = serde_json::from_str(&serialized).unwrap();
            assert_eq!(roundtrip, role);
        }
    }

    #[test]
    fn auth_context_role_resolution_helpers() {
        let empty = auth_with_roles("anon", &[]);
        assert_eq!(try_resolve_highest_role(&empty), None);
        assert_eq!(resolve_highest_role(&empty), RbacRole::Viewer);
        assert_eq!(empty.highest_role(), RbacRole::Viewer);

        let unknown = auth_with_roles("mystery", &["guest", "auditor"]);
        assert_eq!(try_resolve_highest_role(&unknown), None);
        assert_eq!(resolve_highest_role(&unknown), RbacRole::Viewer);
        assert_eq!(unknown.highest_role(), RbacRole::Viewer);

        let mixed = auth_with_roles("alice", &["unknown", " viewer ", "ADMIN", "operator"]);
        assert_eq!(try_resolve_highest_role(&mixed), Some(RbacRole::Admin));
        assert_eq!(resolve_highest_role(&mixed), RbacRole::Admin);
        assert_eq!(mixed.highest_role(), RbacRole::Admin);

        let local = AuthContext::local_community("local-user");
        assert_eq!(try_resolve_highest_role(&local), Some(RbacRole::Owner));
        assert_eq!(local.highest_role(), RbacRole::Owner);
    }

    #[test]
    fn api_token_record_helpers_never_store_plaintext() {
        let now = Utc::now();
        let secret = "shs_live_super_secret_987654321";
        let record = ApiTokenRecord::from_plaintext_token(
            "tok_1",
            "alice@team.io",
            RbacRole::Operator,
            secret,
            vec!["qa".to_owned(), "staging".to_owned()],
            now,
            Some(now + Duration::hours(1)),
        );

        assert_eq!(record.token_sha256_hex, sha256_hex(secret.as_bytes()));
        assert!(!record.revoked);
        assert!(record.matches_plaintext(secret));
        assert!(!record.matches_plaintext("shs_live_wrong_secret"));

        let json = serde_json::to_string(&record).unwrap();
        assert!(!json.contains(secret));
        let parsed: ApiTokenRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, record);

        // Uppercase stored digest still matches in constant time
        let mut upper_record = record.clone();
        upper_record.token_sha256_hex = upper_record.token_sha256_hex.to_ascii_uppercase();
        assert!(upper_record.matches_plaintext(secret));

        // Expiry & active boundaries
        assert!(!record.is_expired_at(now));
        assert!(record.is_active_at(now));
        assert!(record.is_expired_at(now + Duration::hours(1)));
        assert!(!record.is_active_at(now + Duration::hours(1)));

        let mut revoked_record = record.clone();
        revoked_record.revoked = true;
        assert!(!revoked_record.is_active_at(now));

        // Enclave scoping
        assert!(record.allows_enclave("qa"));
        assert!(record.allows_enclave("staging"));
        assert!(!record.allows_enclave("prod"));

        let unrestricted = ApiTokenRecord::from_plaintext_token(
            "tok_all",
            "ops@team.io",
            RbacRole::Admin,
            secret,
            Vec::new(),
            now,
            None,
        );
        assert!(unrestricted.allows_enclave("anything"));
        assert!(!unrestricted.is_expired_at(now + Duration::days(3650)));

        let wildcard = ApiTokenRecord::from_plaintext_token(
            "tok_star",
            "ops@team.io",
            RbacRole::Admin,
            secret,
            vec!["*".to_owned()],
            now,
            None,
        );
        assert!(wildcard.allows_enclave("prod-eu"));
    }

    #[test]
    fn bearer_token_auth_provider_handles_bearer_formats_expiry_and_revocation() {
        let now = Utc::now();
        let active_secret = "shs_team_active_token";
        let expiring_secret = "shs_team_expiring_token";
        let revoked_secret = "shs_team_revoked_token";

        let active_rec = ApiTokenRecord::from_plaintext_token(
            "tok_active",
            "op@team.io",
            RbacRole::Operator,
            active_secret,
            Vec::new(),
            now - Duration::minutes(10),
            None,
        );
        let expiring_rec = ApiTokenRecord::from_plaintext_token(
            "tok_expiring",
            "viewer@team.io",
            RbacRole::Viewer,
            expiring_secret,
            Vec::new(),
            now - Duration::minutes(10),
            Some(now + Duration::seconds(60)),
        );
        let mut revoked_rec = ApiTokenRecord::from_plaintext_token(
            "tok_revoked",
            "admin@team.io",
            RbacRole::Admin,
            revoked_secret,
            Vec::new(),
            now - Duration::minutes(10),
            None,
        );
        revoked_rec.revoked = true;

        let provider =
            BearerTokenAuthProvider::team_strict(vec![active_rec, expiring_rec, revoked_rec]);

        // "Bearer <tok>", "bearer <tok>", mixed case with spaces, and raw "<tok>"
        for cred in [
            format!("Bearer {active_secret}"),
            format!("bearer {active_secret}"),
            format!("  BEARER   {active_secret}  "),
            active_secret.to_owned(),
            format!("  {active_secret}  "),
        ] {
            let ctx = provider.authenticate_at(Some(&cred), now).unwrap();
            assert_eq!(ctx.principal, "op@team.io");
            assert_eq!(ctx.roles, vec!["operator".to_owned()]);
            assert_eq!(ctx.edition, Edition::Team);
            assert_eq!(ctx.highest_role(), RbacRole::Operator);
        }

        // Async AuthProvider::authenticate delegates cleanly
        let async_ctx =
            poll_ready(provider.authenticate(Some(&format!("Bearer {active_secret}")))).unwrap();
        assert_eq!(async_ctx.principal, "op@team.io");

        // Wrong token and empty tokens denied
        for bad in ["Bearer wrong", "wrong", "", "   ", "Bearer ", "bearer   "] {
            let err = provider.authenticate_at(Some(bad), now).unwrap_err();
            assert_eq!(err.code(), ErrorCode::PolicyDenied);
        }

        // Missing credential denied in strict mode
        let missing_err = provider.authenticate_at(None, now).unwrap_err();
        assert_eq!(missing_err.code(), ErrorCode::PolicyDenied);

        // Revoked token denied
        let revoked_err = provider
            .authenticate_at(Some(&format!("Bearer {revoked_secret}")), now)
            .unwrap_err();
        assert_eq!(revoked_err.code(), ErrorCode::PolicyDenied);
        assert!(revoked_err.to_string().contains("revoked"));

        // Expiring token: allowed before expiry, denied at exact boundary and after
        let ok_before = provider
            .authenticate_at(Some(expiring_secret), now + Duration::seconds(59))
            .unwrap();
        assert_eq!(ok_before.principal, "viewer@team.io");
        assert_eq!(ok_before.highest_role(), RbacRole::Viewer);

        let err_at_boundary = provider
            .authenticate_at(Some(expiring_secret), now + Duration::seconds(60))
            .unwrap_err();
        assert_eq!(err_at_boundary.code(), ErrorCode::PolicyDenied);
        assert!(err_at_boundary.to_string().contains("expired"));

        let err_past = provider
            .authenticate_at(Some(expiring_secret), now + Duration::seconds(120))
            .unwrap_err();
        assert_eq!(err_past.code(), ErrorCode::PolicyDenied);
    }

    #[test]
    fn bearer_token_auth_provider_fallback_and_dynamic_token_management() {
        let now = Utc::now();

        // Fallback local community when empty
        let fallback = BearerTokenAuthProvider::default();
        let local = fallback.authenticate_at(None, now).unwrap();
        assert_eq!(local, AuthContext::local_community("local-user"));

        // Empty explicit credential still denied even on empty fallback provider
        let empty_explicit = fallback.authenticate_at(Some("   "), now).unwrap_err();
        assert_eq!(empty_explicit.code(), ErrorCode::PolicyDenied);

        // Validation in add_token (empty token_id, empty principal, malformed digest)
        let mut invalid_cases = vec![
            ApiTokenRecord::from_plaintext_token(
                "   ",
                "u@team.io",
                RbacRole::Viewer,
                "secret",
                Vec::new(),
                now,
                None,
            ),
            ApiTokenRecord::from_plaintext_token(
                "tok_no_principal",
                " ",
                RbacRole::Viewer,
                "secret",
                Vec::new(),
                now,
                None,
            ),
            ApiTokenRecord {
                token_id: "tok_bad_hash".to_owned(),
                principal: "bad@team.io".to_owned(),
                role: RbacRole::Viewer,
                token_sha256_hex: "not-a-sha256".to_owned(),
                allowed_enclaves: Vec::new(),
                created_at: now,
                expires_at: None,
                revoked: false,
            },
            ApiTokenRecord {
                token_id: "tok_non_hex".to_owned(),
                principal: "bad@team.io".to_owned(),
                role: RbacRole::Viewer,
                token_sha256_hex: "z".repeat(64),
                allowed_enclaves: Vec::new(),
                created_at: now,
                expires_at: None,
                revoked: false,
            },
        ];
        for bad in invalid_cases.drain(..) {
            assert_eq!(
                fallback.add_token(bad).unwrap_err().code(),
                ErrorCode::InvalidConfig
            );
        }

        // Dynamic add_token disables anonymous fallback and normalizes uppercase hex
        let dyn_secret = "shs_dynamic_admin_secret";
        let mut dyn_rec = ApiTokenRecord::from_plaintext_token(
            "tok_dyn",
            "lead@team.io",
            RbacRole::Admin,
            dyn_secret,
            Vec::new(),
            now,
            None,
        );
        dyn_rec.token_sha256_hex = dyn_rec.token_sha256_hex.to_ascii_uppercase();
        fallback.add_token(dyn_rec.clone()).unwrap();
        assert_eq!(fallback.list_tokens().len(), 1);
        assert_eq!(
            fallback.list_tokens()[0].token_sha256_hex,
            sha256_hex(dyn_secret.as_bytes())
        );

        // Duplicate token_id rejected
        let dup_err = fallback.add_token(dyn_rec).unwrap_err();
        assert_eq!(dup_err.code(), ErrorCode::InvalidConfig);

        // Anonymous fallback no longer applies once tokens exist
        assert_eq!(
            fallback.authenticate_at(None, now).unwrap_err().code(),
            ErrorCode::PolicyDenied
        );

        let dyn_ctx = fallback
            .authenticate_at(Some(&format!("Bearer {dyn_secret}")), now)
            .unwrap();
        assert_eq!(dyn_ctx.principal, "lead@team.io");
        assert_eq!(dyn_ctx.highest_role(), RbacRole::Admin);

        // Dynamic revoke_token
        assert!(!fallback.revoke_token("tok_nonexistent"));
        assert!(fallback.revoke_token("tok_dyn"));
        assert_eq!(
            fallback
                .authenticate_at(Some(dyn_secret), now)
                .unwrap_err()
                .code(),
            ErrorCode::PolicyDenied
        );
    }

    #[test]
    fn rbac_policy_hook_enforces_all_actions_across_roles() {
        let hook = RbacPolicyHook::default();
        let _inner: &DefaultPolicyHook = hook.inner();

        let actions = [
            (PolicyAction::ListEnclave, RbacPermission::ReadEnclaves),
            (PolicyAction::CreateHand, RbacPermission::ManageHands),
            (
                PolicyAction::Navigate {
                    url: "https://example.com".to_owned(),
                },
                RbacPermission::ManageHands,
            ),
            (
                PolicyAction::ExecuteAction {
                    action_name: "click".to_owned(),
                    url: Some("https://example.com".to_owned()),
                },
                RbacPermission::ManageHands,
            ),
            (PolicyAction::Takeover, RbacPermission::TakeoverHand),
            (
                PolicyAction::MultiCursorSync,
                RbacPermission::MultiCursorSync,
            ),
        ];

        for (action, expected_perm) in &actions {
            assert_eq!(
                RbacPolicyHook::required_permission_for_action(action),
                *expected_perm
            );
            assert_eq!(required_permission_for_action(action), *expected_perm);
        }

        let mut open_enclave = EnclaveConfig::default_for("team-qa");
        open_enclave.policy.allow_multi_cursor = true;

        let roles_and_contexts = [
            (None, auth_with_roles("no-role", &[])),
            (None, auth_with_roles("unknown-role", &["auditor"])),
            (
                Some(RbacRole::Viewer),
                auth_with_roles("viewer-1", &["viewer"]),
            ),
            (
                Some(RbacRole::Operator),
                auth_with_roles("op-1", &["operator"]),
            ),
            (
                Some(RbacRole::Admin),
                auth_with_roles("admin-1", &["admin"]),
            ),
            (
                Some(RbacRole::Owner),
                auth_with_roles("owner-1", &["owner"]),
            ),
        ];

        for (role, auth) in &roles_and_contexts {
            for (action, required_perm) in &actions {
                let result = poll_ready(hook.evaluate(
                    auth,
                    CallerSource::HumanLocal,
                    &open_enclave,
                    action,
                ));
                let expected_allowed = role.is_some_and(|r| r.grants(*required_perm));
                if expected_allowed {
                    assert_eq!(result.unwrap(), PolicyDecision::Allow);
                } else {
                    let err = result.unwrap_err();
                    assert_eq!(err.code(), ErrorCode::PolicyDenied);
                }
            }
        }
    }

    #[test]
    fn rbac_policy_hook_delegates_human_only_and_supervised_to_default_hook() {
        let hook = RbacPolicyHook::new(DefaultPolicyHook);
        let operator = auth_with_roles("op-agent", &["operator"]);
        let viewer = auth_with_roles("readonly", &["viewer"]);

        // Delegation: human_only visibility & denial via DefaultPolicyHook
        let mut human_only = EnclaveConfig::default_for("personal-bank");
        human_only.policy.mode = EnclavePolicyMode::HumanOnly;
        assert!(!hook.is_enclave_visible(CallerSource::McpAgent, &human_only));
        assert!(!hook.is_enclave_visible(CallerSource::ExternalApi, &human_only));
        assert!(hook.is_enclave_visible(CallerSource::HumanLocal, &human_only));

        let human_only_eval = poll_ready(hook.evaluate(
            &operator,
            CallerSource::McpAgent,
            &human_only,
            &PolicyAction::CreateHand,
        ))
        .unwrap();
        assert!(matches!(human_only_eval, PolicyDecision::Deny { .. }));

        let human_only_enforce = poll_ready(hook.enforce(
            &operator,
            CallerSource::McpAgent,
            &human_only,
            &PolicyAction::CreateHand,
        ))
        .unwrap_err();
        assert_eq!(human_only_enforce.code(), ErrorCode::PolicyDenied);

        // Delegation: allow_multi_cursor = false denies Operator via inner hook
        let mut restricted_mc = EnclaveConfig::default_for("qa");
        restricted_mc.policy.allow_multi_cursor = false;
        let mc_eval = poll_ready(hook.evaluate(
            &operator,
            CallerSource::HumanLocal,
            &restricted_mc,
            &PolicyAction::MultiCursorSync,
        ))
        .unwrap();
        assert!(matches!(mc_eval, PolicyDecision::Deny { .. }));

        // Delegation: supervised RequireApproval for authorized operator
        let mut supervised = EnclaveConfig::default_for("prod-billing");
        supervised.policy.mode = EnclavePolicyMode::Supervised;
        supervised.policy.pause_on_urls = vec!["*/billing*".to_owned()];
        supervised.policy.pause_on_actions = vec!["submit_payment".to_owned()];

        let nav_approval = poll_ready(hook.evaluate(
            &operator,
            CallerSource::McpAgent,
            &supervised,
            &PolicyAction::Navigate {
                url: "https://app.example.com/org/billing/invoices".to_owned(),
            },
        ))
        .unwrap();
        assert!(matches!(
            nav_approval,
            PolicyDecision::RequireApproval { .. }
        ));

        let act_approval = poll_ready(hook.evaluate(
            &operator,
            CallerSource::McpAgent,
            &supervised,
            &PolicyAction::ExecuteAction {
                action_name: "submit_payment".to_owned(),
                url: None,
            },
        ))
        .unwrap();
        assert!(matches!(
            act_approval,
            PolicyDecision::RequireApproval { .. }
        ));

        // Unauthorized viewer is blocked by RBAC BEFORE reaching supervised approval
        let viewer_nav_err = poll_ready(hook.evaluate(
            &viewer,
            CallerSource::McpAgent,
            &supervised,
            &PolicyAction::Navigate {
                url: "https://app.example.com/org/billing/invoices".to_owned(),
            },
        ))
        .unwrap_err();
        assert_eq!(viewer_nav_err.code(), ErrorCode::PolicyDenied);
    }
}
