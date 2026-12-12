//! Clean Open-Core extension traits and Community Edition default implementations (ADR-008).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commercial::{CommercialFeature, Edition, EntitlementGate};
use crate::config::EnclaveConfig;
use crate::domain::{EnclavePolicyMode, HandId};
use crate::error::SahasraError;

/// Authenticated caller identity propagated through `sahasrad` handlers and policy hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthContext {
    pub principal: String,
    pub roles: Vec<String>,
    pub edition: Edition,
}

impl AuthContext {
    /// Creates a local Community Edition owner context.
    pub fn local_community(principal: impl Into<String>) -> Self {
        Self {
            principal: principal.into(),
            roles: vec!["owner".to_owned()],
            edition: Edition::Community,
        }
    }
}

/// Authentication extension point (Community: local OS UID over UDS; Team/EE: SSO/RBAC tokens).
#[async_trait]
pub trait AuthProvider: Send + Sync {
    async fn authenticate(&self, credential: Option<&str>) -> Result<AuthContext, SahasraError>;
}

/// Community default [`AuthProvider`] trusting the local OS user over a `0600` Unix Domain Socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalUidAuthProvider {
    default_principal: String,
    edition: Edition,
}

impl Default for LocalUidAuthProvider {
    fn default() -> Self {
        Self::community_default()
    }
}

impl LocalUidAuthProvider {
    /// Creates a new [`LocalUidAuthProvider`] with a custom fallback principal and edition.
    pub fn new(default_principal: impl Into<String>, edition: Edition) -> Self {
        Self {
            default_principal: default_principal.into(),
            edition,
        }
    }

    /// Creates the default Community Edition local UID provider.
    pub fn community_default() -> Self {
        Self::new("local-user", Edition::Community)
    }
}

#[async_trait]
impl AuthProvider for LocalUidAuthProvider {
    async fn authenticate(&self, credential: Option<&str>) -> Result<AuthContext, SahasraError> {
        let principal = credential
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map_or_else(|| self.default_principal.clone(), ToOwned::to_owned);

        Ok(AuthContext {
            principal,
            roles: vec!["owner".to_owned()],
            edition: self.edition,
        })
    }
}

/// Structured audit event emitted for policy decisions, lifecycle changes, and network gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub enclave: String,
    pub hand_id: Option<HandId>,
    pub actor: String,
    pub action: String,
    pub outcome: String,
    pub metadata: serde_json::Value,
}

impl AuditRecord {
    /// Creates a new [`AuditRecord`] stamped with a fresh UUIDv4 and current UTC timestamp.
    pub fn new(
        enclave: impl Into<String>,
        hand_id: Option<HandId>,
        actor: impl Into<String>,
        action: impl Into<String>,
        outcome: impl Into<String>,
        metadata: serde_json::Value,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            enclave: enclave.into(),
            hand_id,
            actor: actor.into(),
            action: action.into(),
            outcome: outcome.into(),
            metadata,
        }
    }
}

/// Pluggable audit log destination (Community: noop / local SQLite; Team: centralized compliance sink).
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn record(&self, event: &AuditRecord) -> Result<(), SahasraError>;
}

/// Community default [`AuditSink`] that discards records without performing I/O.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopAuditSink;

#[async_trait]
impl AuditSink for NoopAuditSink {
    async fn record(&self, _event: &AuditRecord) -> Result<(), SahasraError> {
        Ok(())
    }
}

/// Origin channel of a request evaluated by [`PolicyEnforcementHook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerSource {
    /// Explicit local human operator (CLI / TUI / Control Deck).
    #[default]
    HumanLocal,
    /// External AI agent connected via MCP (`sahasra mcp`).
    McpAgent,
    /// Programmatic external API or automation client.
    ExternalApi,
}

/// Operation evaluated against an Enclave's security and supervision policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PolicyAction {
    ListEnclave,
    CreateHand,
    Navigate {
        url: String,
    },
    ExecuteAction {
        action_name: String,
        url: Option<String>,
    },
    MultiCursorSync,
    Takeover,
}

/// Outcome returned by [`PolicyEnforcementHook::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    RequireApproval { reason: String },
    Deny { reason: String },
}

/// Policy evaluation extension point enforcing Enclave automation and multi-cursor boundaries.
#[async_trait]
pub trait PolicyEnforcementHook: Send + Sync {
    /// Evaluates whether `action` from `source` is permitted on `enclave`.
    async fn evaluate(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        enclave: &EnclaveConfig,
        action: &PolicyAction,
    ) -> Result<PolicyDecision, SahasraError>;

    /// Returns `false` when `enclave` must remain invisible to callers from `source`.
    fn is_enclave_visible(&self, source: CallerSource, enclave: &EnclaveConfig) -> bool {
        !(enclave.policy.mode == EnclavePolicyMode::HumanOnly
            && matches!(source, CallerSource::McpAgent | CallerSource::ExternalApi))
    }

    /// Evaluates `action` and converts [`PolicyDecision::Deny`] directly into [`SahasraError::PolicyDenied`].
    async fn enforce(
        &self,
        auth: &AuthContext,
        source: CallerSource,
        enclave: &EnclaveConfig,
        action: &PolicyAction,
    ) -> Result<PolicyDecision, SahasraError> {
        match self.evaluate(auth, source, enclave, action).await? {
            PolicyDecision::Deny { reason } => Err(SahasraError::PolicyDenied(reason)),
            other => Ok(other),
        }
    }
}

/// Community default [`PolicyEnforcementHook`] enforcing:
/// - `human_only` Enclaves are invisible and inaccessible to MCP / external agents;
/// - `allow_multi_cursor == false` (and `human_only` / unapproved `strict_isolation`) blocks multi-cursor sync;
/// - `supervised` Enclaves pause agent operations matching `pause_on_urls` or `pause_on_actions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultPolicyHook;

#[async_trait]
impl PolicyEnforcementHook for DefaultPolicyHook {
    async fn evaluate(
        &self,
        _auth: &AuthContext,
        source: CallerSource,
        enclave: &EnclaveConfig,
        action: &PolicyAction,
    ) -> Result<PolicyDecision, SahasraError> {
        if !self.is_enclave_visible(source, enclave) {
            return Ok(PolicyDecision::Deny {
                reason: format!(
                    "enclave `{}` is `human_only` and invisible to `{source:?}` callers",
                    enclave.enclave.name
                ),
            });
        }

        if matches!(action, PolicyAction::MultiCursorSync) {
            if enclave.policy.mode == EnclavePolicyMode::HumanOnly {
                return Ok(PolicyDecision::Deny {
                    reason: format!(
                        "enclave `{}` is `human_only` and strictly forbids multi-cursor broadcast",
                        enclave.enclave.name
                    ),
                });
            }
            if !enclave.policy.allow_multi_cursor {
                return Ok(PolicyDecision::Deny {
                    reason: format!(
                        "enclave `{}` has `allow_multi_cursor = false`; multi-cursor sync blocked",
                        enclave.enclave.name
                    ),
                });
            }
            if enclave.network.strict_isolation
                && !enclave.policy.allow_multi_cursor_under_strict_isolation
            {
                return Ok(PolicyDecision::Deny {
                    reason: format!(
                        "enclave `{}` has `strict_isolation = true` without explicit multi-cursor override",
                        enclave.enclave.name
                    ),
                });
            }
        }

        if enclave.policy.mode == EnclavePolicyMode::Supervised
            && !matches!(source, CallerSource::HumanLocal)
        {
            match action {
                PolicyAction::Navigate { url } => {
                    if let Some(pattern) = matching_url_pattern(&enclave.policy.pause_on_urls, url)
                    {
                        return Ok(PolicyDecision::RequireApproval {
                            reason: format!(
                                "supervised enclave `{}` paused navigation to `{url}` (matched `{pattern}`)",
                                enclave.enclave.name
                            ),
                        });
                    }
                }
                PolicyAction::ExecuteAction { action_name, url } => {
                    // Keep existing pauses in force for the richer text and pointer actions.
                    let related_action = match action_name.as_str() {
                        "fill" | "clear" => Some("type"),
                        "check" | "uncheck" | "double_click" | "drag" => Some("click"),
                        _ => None,
                    };
                    if enclave.policy.pause_on_actions.iter().any(|blocked| {
                        blocked == action_name || Some(blocked.as_str()) == related_action
                    }) {
                        return Ok(PolicyDecision::RequireApproval {
                            reason: format!(
                                "supervised enclave `{}` paused sensitive action `{action_name}`",
                                enclave.enclave.name
                            ),
                        });
                    }
                    if let Some(current_url) = url
                        && let Some(pattern) =
                            matching_url_pattern(&enclave.policy.pause_on_urls, current_url)
                    {
                        return Ok(PolicyDecision::RequireApproval {
                            reason: format!(
                                "supervised enclave `{}` paused action `{action_name}` on `{current_url}` (matched `{pattern}`)",
                                enclave.enclave.name
                            ),
                        });
                    }
                }
                PolicyAction::ListEnclave
                | PolicyAction::CreateHand
                | PolicyAction::MultiCursorSync
                | PolicyAction::Takeover => {}
            }
        }

        Ok(PolicyDecision::Allow)
    }
}

/// Scheduling preference for local vs. Cloud Hybrid worker placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowMode {
    /// Execute exclusively on the local machine.
    #[default]
    LocalOnly,
    /// Prefer local execution; overflow to Cloud Hybrid pool when local RAM budget is exhausted.
    CloudOnPressure,
    /// Schedule all eligible hands directly to the Cloud Hybrid pool.
    CloudOnly,
}

/// Target placement chosen by an [`OverflowScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowTarget {
    Local,
    Cloud,
}

/// Resource placement input evaluated by an [`OverflowScheduler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementRequest {
    pub enclave: String,
    pub estimated_ram_mb: u64,
    pub current_ram_mb: u64,
    pub max_ram_mb: u64,
    pub mode: OverflowMode,
}

/// Hybrid scheduling extension point (Community: local-only; CloudHybrid: elastic cloud overflow).
#[async_trait]
pub trait OverflowScheduler: Send + Sync {
    async fn schedule(
        &self,
        gate: &EntitlementGate,
        request: &PlacementRequest,
    ) -> Result<OverflowTarget, SahasraError>;
}

/// Community default [`OverflowScheduler`] that only schedules locally and enforces RAM budget.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalOnlyOverflowScheduler;

#[async_trait]
impl OverflowScheduler for LocalOnlyOverflowScheduler {
    async fn schedule(
        &self,
        gate: &EntitlementGate,
        request: &PlacementRequest,
    ) -> Result<OverflowTarget, SahasraError> {
        if request.mode == OverflowMode::CloudOnly {
            gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            return Err(SahasraError::InvalidConfig(
                "local-only scheduler cannot satisfy `cloud_only` overflow mode; configure a Cloud Hybrid scheduler"
                    .to_owned(),
            ));
        }

        let projected = request
            .current_ram_mb
            .saturating_add(request.estimated_ram_mb);
        if projected > request.max_ram_mb {
            if request.mode == OverflowMode::CloudOnPressure {
                gate.require(CommercialFeature::CloudHandPoolOverflow)?;
            }
            return Err(SahasraError::RamBudgetExceeded {
                requested_mb: request.estimated_ram_mb,
                used_mb: request.current_ram_mb,
                limit_mb: request.max_ram_mb,
            });
        }

        Ok(OverflowTarget::Local)
    }
}

fn matching_url_pattern<'a>(patterns: &'a [String], url: &str) -> Option<&'a str> {
    patterns
        .iter()
        .find(|pattern| wildcard_match(pattern, url))
        .map(String::as_str)
}

/// Pure `*` / `?` glob matcher used for `policy.pause_on_urls`.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    use super::*;
    use crate::commercial::LicenseClaims;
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

    #[test]
    fn local_uid_auth_and_noop_audit_sink() {
        let auth_provider = LocalUidAuthProvider::community_default();
        let ctx = poll_ready(auth_provider.authenticate(None)).unwrap();
        assert_eq!(ctx.principal, "local-user");
        assert_eq!(ctx.edition, Edition::Community);

        let named = poll_ready(auth_provider.authenticate(Some("uid:501"))).unwrap();
        assert_eq!(named.principal, "uid:501");

        let sink = NoopAuditSink;
        let rec = AuditRecord::new(
            "default",
            Some(HandId::new("h1")),
            &named.principal,
            "hand.create",
            "ok",
            serde_json::json!({}),
        );
        poll_ready(sink.record(&rec)).unwrap();
    }

    #[test]
    fn default_policy_hook_enforces_human_only_multi_cursor_and_supervised() {
        let hook = DefaultPolicyHook;
        let auth = AuthContext::local_community("local-user");

        // 1. human_only invisible & denied to MCP / ExternalApi, visible to HumanLocal
        let mut human_only = EnclaveConfig::default_for("personal-bank");
        human_only.policy.mode = EnclavePolicyMode::HumanOnly;
        assert!(!hook.is_enclave_visible(CallerSource::McpAgent, &human_only));
        assert!(!hook.is_enclave_visible(CallerSource::ExternalApi, &human_only));
        assert!(hook.is_enclave_visible(CallerSource::HumanLocal, &human_only));

        let mcp_err = poll_ready(hook.enforce(
            &auth,
            CallerSource::McpAgent,
            &human_only,
            &PolicyAction::CreateHand,
        ))
        .unwrap_err();
        assert_eq!(mcp_err.code(), ErrorCode::PolicyDenied);

        // Even HumanLocal cannot run MultiCursorSync on human_only
        let mc_human_only = poll_ready(hook.enforce(
            &auth,
            CallerSource::HumanLocal,
            &human_only,
            &PolicyAction::MultiCursorSync,
        ))
        .unwrap_err();
        assert_eq!(mc_human_only.code(), ErrorCode::PolicyDenied);

        // 2. allow_multi_cursor = false blocks sync even in autonomous enclave
        let mut qa = EnclaveConfig::default_for("qa");
        qa.policy.allow_multi_cursor = false;
        let mc_blocked = poll_ready(hook.enforce(
            &auth,
            CallerSource::HumanLocal,
            &qa,
            &PolicyAction::MultiCursorSync,
        ))
        .unwrap_err();
        assert_eq!(mc_blocked.code(), ErrorCode::PolicyDenied);

        qa.policy.allow_multi_cursor = true;
        assert_eq!(
            poll_ready(hook.enforce(
                &auth,
                CallerSource::HumanLocal,
                &qa,
                &PolicyAction::MultiCursorSync,
            ))
            .unwrap(),
            PolicyDecision::Allow
        );

        // 3. supervised pauses matching URLs and sensitive actions for MCP
        let mut sup = EnclaveConfig::default_for("prod-ops");
        sup.policy.mode = EnclavePolicyMode::Supervised;
        sup.policy.pause_on_urls = vec!["*/settings/billing*".to_owned()];
        sup.policy.pause_on_actions = vec!["submit_payment".to_owned()];

        let nav_decision = poll_ready(hook.evaluate(
            &auth,
            CallerSource::McpAgent,
            &sup,
            &PolicyAction::Navigate {
                url: "https://app.example.com/org/settings/billing/cards".to_owned(),
            },
        ))
        .unwrap();
        assert!(matches!(
            nav_decision,
            PolicyDecision::RequireApproval { .. }
        ));

        let act_decision = poll_ready(hook.evaluate(
            &auth,
            CallerSource::McpAgent,
            &sup,
            &PolicyAction::ExecuteAction {
                action_name: "submit_payment".to_owned(),
                url: None,
            },
        ))
        .unwrap();
        assert!(matches!(
            act_decision,
            PolicyDecision::RequireApproval { .. }
        ));

        let safe_nav = poll_ready(hook.evaluate(
            &auth,
            CallerSource::McpAgent,
            &sup,
            &PolicyAction::Navigate {
                url: "https://app.example.com/docs".to_owned(),
            },
        ))
        .unwrap();
        assert_eq!(safe_nav, PolicyDecision::Allow);
    }

    #[test]
    fn supervised_policy_pauses_drag_by_name_and_click() {
        let auth = AuthContext::local_community("local-user");
        let mut enclave = EnclaveConfig::default_for("qa");
        enclave.policy.mode = EnclavePolicyMode::Supervised;
        let action = PolicyAction::ExecuteAction {
            action_name: "drag".to_owned(),
            url: None,
        };
        for blocked in ["drag", "click"] {
            enclave.policy.pause_on_actions = vec![blocked.to_owned()];
            assert!(matches!(
                poll_ready(DefaultPolicyHook.evaluate(
                    &auth,
                    CallerSource::McpAgent,
                    &enclave,
                    &action,
                ))
                .unwrap(),
                PolicyDecision::RequireApproval { .. },
            ));
        }
    }

    #[test]
    fn supervised_policy_pauses_native_form_actions_by_name_and_existing_action() {
        let auth = AuthContext::local_community("local-user");
        let mut enclave = EnclaveConfig::default_for("qa");
        enclave.policy.mode = EnclavePolicyMode::Supervised;
        for (action, existing) in [
            ("fill", "type"),
            ("clear", "type"),
            ("check", "click"),
            ("uncheck", "click"),
            ("double_click", "click"),
            ("focus", "focus"),
        ] {
            let policy_action = PolicyAction::ExecuteAction {
                action_name: action.to_owned(),
                url: None,
            };
            for blocked in [action, existing] {
                enclave.policy.pause_on_actions = vec![blocked.to_owned()];
                let decision = poll_ready(DefaultPolicyHook.evaluate(
                    &auth,
                    CallerSource::McpAgent,
                    &enclave,
                    &policy_action,
                ))
                .unwrap();
                assert!(
                    matches!(decision, PolicyDecision::RequireApproval { .. }),
                    "{action}"
                );
            }
        }
    }

    #[test]
    fn local_only_overflow_scheduler_enforces_ram_and_cloud_entitlement() {
        let scheduler = LocalOnlyOverflowScheduler;
        let community_gate = EntitlementGate::community();

        // Fits within budget -> Local
        let ok = poll_ready(scheduler.schedule(
            &community_gate,
            &PlacementRequest {
                enclave: "default".to_owned(),
                estimated_ram_mb: 256,
                current_ram_mb: 1024,
                max_ram_mb: 2048,
                mode: OverflowMode::LocalOnly,
            },
        ))
        .unwrap();
        assert_eq!(ok, OverflowTarget::Local);

        // Exceeds budget in LocalOnly -> RamBudgetExceeded
        let oom = poll_ready(scheduler.schedule(
            &community_gate,
            &PlacementRequest {
                enclave: "default".to_owned(),
                estimated_ram_mb: 512,
                current_ram_mb: 1800,
                max_ram_mb: 2048,
                mode: OverflowMode::LocalOnly,
            },
        ))
        .unwrap_err();
        assert_eq!(oom.code(), ErrorCode::RamBudgetExceeded);

        // CloudOnPressure under Community -> LicenseRequired
        let need_lic = poll_ready(scheduler.schedule(
            &community_gate,
            &PlacementRequest {
                enclave: "default".to_owned(),
                estimated_ram_mb: 512,
                current_ram_mb: 1800,
                max_ram_mb: 2048,
                mode: OverflowMode::CloudOnPressure,
            },
        ))
        .unwrap_err();
        assert_eq!(need_lic.code(), ErrorCode::LicenseRequired);

        // CloudOnly under CloudHybrid license still rejected by local-only scheduler
        let cloud_gate = EntitlementGate::from_verified_claims(LicenseClaims {
            license_id: "lic_cloud".to_owned(),
            edition: Edition::CloudHybrid,
            holder: "ops@example.com".to_owned(),
            seats: 5,
            issued_at: Utc::now(),
            expires_at: None,
            allowed_features: Vec::new(),
            major_version_cap: None,
        });
        let err = poll_ready(scheduler.schedule(
            &cloud_gate,
            &PlacementRequest {
                enclave: "default".to_owned(),
                estimated_ram_mb: 256,
                current_ram_mb: 0,
                max_ram_mb: 2048,
                mode: OverflowMode::CloudOnly,
            },
        ))
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidConfig);

        // CloudOnPressure under Community still schedules locally when within RAM budget
        let local_ok = poll_ready(scheduler.schedule(
            &community_gate,
            &PlacementRequest {
                enclave: "default".to_owned(),
                estimated_ram_mb: 256,
                current_ram_mb: 512,
                max_ram_mb: 2048,
                mode: OverflowMode::CloudOnPressure,
            },
        ))
        .unwrap();
        assert_eq!(local_ok, OverflowTarget::Local);
    }

    #[test]
    fn wildcard_matching_covers_glob_patterns() {
        assert!(wildcard_match(
            "*/settings/billing*",
            "https://a.io/org/settings/billing/pay"
        ));
        assert!(wildcard_match("*://*/login?", "https://example.com/login1"));
        assert!(!wildcard_match(
            "*://*/login?",
            "https://example.com/login12"
        ));
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("", ""));
        assert!(!wildcard_match("exact", "other"));
    }
}
