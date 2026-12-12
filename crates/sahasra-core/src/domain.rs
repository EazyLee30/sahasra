//! Canonical domain types and Hand lifecycle state machine for Sahasra.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::SahasraError;

/// Canonical identifier for a managed Sahasra Hand (e.g., `"h1"`, `"h3"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HandId(pub String);

impl HandId {
    /// Creates a new [`HandId`] from any string-like value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Generates a random UUID-backed [`HandId`].
    pub fn random() -> Self {
        Self(format!("h-{}", Uuid::new_v4().simple()))
    }

    /// Returns the underlying identifier as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for HandId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for HandId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for HandId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// Polymorphic execution unit kind hosted inside an Enclave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandKind {
    /// Managed web browser session (`BrowserHand`).
    #[default]
    Browser,
    /// Managed local shell / subprocess session (`CliHand`).
    Cli,
    /// Reserved extension for structured HTTP/GraphQL execution.
    Api,
    /// Reserved extension for proxied external MCP servers.
    Mcp,
    /// Reserved extension for supervised desktop GUI automation.
    Desktop,
}

impl HandKind {
    /// Returns the canonical `snake_case` name of this kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Cli => "cli",
            Self::Api => "api",
            Self::Mcp => "mcp",
            Self::Desktop => "desktop",
        }
    }
}

impl fmt::Display for HandKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Orthogonal execution dimension 1: browser engine compatibility and resource class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineMode {
    /// Full browser engine (`chromium`, optional `camoufox`) supporting visual takeover.
    #[default]
    Full,
    /// Lightweight headless engine family (`obscura`, `moli`, external `lightpanda`).
    Eco,
}

impl EngineMode {
    /// Returns the canonical `snake_case` name of this engine mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Eco => "eco",
        }
    }
}

impl fmt::Display for EngineMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Pluggable browser engine implementation backing a `BrowserHand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEngine {
    /// Full Chromium engine controlled via CDP (default MVP engine).
    #[default]
    Chromium,
    /// Built-in pure-Rust HTTP/HTML Eco engine.
    NativeHttpEco,
    /// Lightweight Rust-based headless engine (Apache-2.0, Phase 5 Eco candidate).
    Obscura,
    /// Lightweight Rust structure-first headless engine (MIT/Apache-2.0, Phase 5 Eco candidate).
    Moli,
    /// Out-of-process BYOB Lightpanda CDP engine (AGPL-3.0-only, never bundled/linked).
    Lightpanda,
    /// Optional Firefox/Gecko-based full engine (MPL-2.0, post-MVP).
    Camoufox,
}

impl BrowserEngine {
    /// Returns the canonical `snake_case` name of this browser engine.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::NativeHttpEco => "native_http_eco",
            Self::Obscura => "obscura",
            Self::Moli => "moli",
            Self::Lightpanda => "lightpanda",
            Self::Camoufox => "camoufox",
        }
    }

    /// Returns the [`EngineMode`] class to which this browser engine belongs.
    pub const fn engine_mode(self) -> EngineMode {
        match self {
            Self::Chromium | Self::Camoufox => EngineMode::Full,
            Self::NativeHttpEco | Self::Obscura | Self::Moli | Self::Lightpanda => EngineMode::Eco,
        }
    }

    /// Returns whether this driver can run in the requested mode, including Lite Chromium.
    pub fn supports_mode(self, mode: EngineMode) -> bool {
        self == Self::Chromium || self.engine_mode() == mode
    }

    /// Returns `true` if this engine supports in-process zero-restart visual takeover.
    pub const fn supports_zero_restart_takeover(self) -> bool {
        matches!(self, Self::Chromium | Self::Camoufox)
    }
}

impl fmt::Display for BrowserEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Orthogonal execution dimension 2: human observation and control relationship.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    /// Autonomous execution with zero visual screencast encoding overhead.
    #[default]
    Headless,
    /// Read-only live observation (CDP Screencast + virtual cursor overlay).
    Observe,
    /// Human interactive takeover with frozen agent write queue.
    Takeover,
}

impl InteractionMode {
    /// Returns the canonical `snake_case` name of this interaction mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Headless => "headless",
            Self::Observe => "observe",
            Self::Takeover => "takeover",
        }
    }
}

impl fmt::Display for InteractionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle state machine for a managed Hand (MVP Specification Section 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandState {
    /// Metadata registered; browser/CLI process not yet launched.
    Created,
    /// Launching engine process / connecting CDP or executing Session Resume.
    Starting,
    /// Active execution (in `Headless` or `Observe` interaction mode).
    Running,
    /// Agent command queue frozen (for human `Takeover` or `Supervised` approval).
    Paused,
    /// Checkpoint persisted and process terminated to reclaim memory.
    Hibernated,
    /// Terminal state: hand cleanly shut down.
    Closed,
    /// Process launch failure or unexpected runtime crash; eligible for retry or cleanup.
    Failed,
}

impl HandState {
    /// Returns the canonical `snake_case` name of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Hibernated => "hibernated",
            Self::Closed => "closed",
            Self::Failed => "failed",
        }
    }

    /// Returns `true` if transitioning from `self` to `next` is permitted by the
    /// canonical Hand lifecycle state machine (`docs/05-mvp-specification.md` Section 5.1).
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn can_transition_to(&self, next: Self) -> bool {
        matches!(
            (*self, next),
            (Self::Created, Self::Starting | Self::Failed)
                | (Self::Starting, Self::Running | Self::Failed)
                | (
                    Self::Running,
                    Self::Paused | Self::Hibernated | Self::Closed | Self::Failed
                )
                | (
                    Self::Paused,
                    Self::Running | Self::Hibernated | Self::Closed | Self::Failed
                )
                | (
                    Self::Hibernated | Self::Failed,
                    Self::Starting | Self::Closed
                )
        )
    }

    /// Validates a transition and returns the target state or [`SahasraError::InvalidStateTransition`].
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub fn transition_to(&self, next: Self) -> Result<Self, SahasraError> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(SahasraError::InvalidStateTransition {
                from: *self,
                to: next,
            })
        }
    }

    /// Returns `true` if this state is terminal (`Closed`).
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Closed)
    }

    /// Returns `true` if the Hand is expected to have a live backing process (`Starting`, `Running`, `Paused`).
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Paused)
    }
}

impl fmt::Display for HandState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Three-tier automation authority boundary for an Enclave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnclavePolicyMode {
    /// Authorized agents may create and operate Hands within budget & network rules.
    #[default]
    Autonomous,
    /// Agents run normally until hitting configured URL or action pause gates.
    Supervised,
    /// Strictly human-only: completely hidden from MCP and external agent APIs.
    HumanOnly,
}

impl EnclavePolicyMode {
    /// Returns the canonical `snake_case` name of this policy mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Autonomous => "autonomous",
            Self::Supervised => "supervised",
            Self::HumanOnly => "human_only",
        }
    }
}

impl fmt::Display for EnclavePolicyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Honest layered network isolation boundary (ADR-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationLevel {
    /// Application-layer loopback proxy multiplexer and unified CLI env injection.
    #[default]
    L1,
    /// Protocol leak mitigation (remote DNS, WebRTC policy), preflight audit, and domain filtering.
    L2,
    /// Linux kernel-enforced Network Namespace + nftables fail-closed containment.
    L3Linux,
    /// Container/micro-VM isolated network boundary with proxy UDS bridge.
    L3Container,
}

impl IsolationLevel {
    /// Returns the canonical `snake_case` name of this isolation level.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L1 => "l1",
            Self::L2 => "l2",
            Self::L3Linux => "l3_linux",
            Self::L3Container => "l3_container",
        }
    }
}

impl fmt::Display for IsolationLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical summary snapshot of a managed Hand for API, CLI, TUI, and Control Deck views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandSummary {
    pub hand_id: HandId,
    pub name: String,
    pub enclave: String,
    pub kind: HandKind,
    pub engine_mode: EngineMode,
    pub engine: BrowserEngine,
    pub interaction_mode: InteractionMode,
    pub state: HandState,
    pub url: Option<String>,
    pub title: Option<String>,
    pub rss_mb: u64,
    pub pid: Option<u32>,
    pub snapshot_rev: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const ALL_STATES: [HandState; 7] = [
        HandState::Created,
        HandState::Starting,
        HandState::Running,
        HandState::Paused,
        HandState::Hibernated,
        HandState::Closed,
        HandState::Failed,
    ];

    #[test]
    fn hand_id_conversions_and_transparent_serde() {
        let from_str = HandId::from("h3");
        let from_string = HandId::from(String::from("h3"));
        let via_new = HandId::new("h3");
        assert_eq!(from_str, from_string);
        assert_eq!(from_str, via_new);
        assert_eq!(from_str.as_str(), "h3");
        assert_eq!(from_str.to_string(), "h3");

        let json = serde_json::to_string(&from_str).unwrap();
        assert_eq!(json, "\"h3\"");
        let parsed: HandId = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, from_str);
    }

    #[test]
    fn enum_defaults_and_snake_case_serde() {
        assert_eq!(EngineMode::default(), EngineMode::Full);
        assert_eq!(BrowserEngine::default(), BrowserEngine::Chromium);
        assert_eq!(InteractionMode::default(), InteractionMode::Headless);
        assert_eq!(EnclavePolicyMode::default(), EnclavePolicyMode::Autonomous);
        assert_eq!(IsolationLevel::default(), IsolationLevel::L1);

        assert_eq!(
            serde_json::to_string(&EnclavePolicyMode::HumanOnly).unwrap(),
            "\"human_only\""
        );
        assert_eq!(
            serde_json::to_string(&IsolationLevel::L3Linux).unwrap(),
            "\"l3_linux\""
        );
        assert_eq!(
            serde_json::to_string(&IsolationLevel::L3Container).unwrap(),
            "\"l3_container\""
        );
        assert_eq!(
            serde_json::to_string(&HandKind::Desktop).unwrap(),
            "\"desktop\""
        );
    }

    #[test]
    fn hand_state_machine_exact_transition_matrix() {
        let expected_edges: &[(HandState, HandState)] = &[
            (HandState::Created, HandState::Starting),
            (HandState::Created, HandState::Failed),
            (HandState::Starting, HandState::Running),
            (HandState::Starting, HandState::Failed),
            (HandState::Running, HandState::Paused),
            (HandState::Running, HandState::Hibernated),
            (HandState::Running, HandState::Closed),
            (HandState::Running, HandState::Failed),
            (HandState::Paused, HandState::Running),
            (HandState::Paused, HandState::Hibernated),
            (HandState::Paused, HandState::Closed),
            (HandState::Paused, HandState::Failed),
            (HandState::Hibernated, HandState::Starting),
            (HandState::Hibernated, HandState::Closed),
            (HandState::Failed, HandState::Starting),
            (HandState::Failed, HandState::Closed),
        ];

        for from in ALL_STATES {
            for to in ALL_STATES {
                let should_allow = expected_edges.contains(&(from, to));
                assert_eq!(
                    from.can_transition_to(to),
                    should_allow,
                    "transition {from} -> {to} mismatch"
                );
                assert_eq!(from.transition_to(to).is_ok(), should_allow);
            }
        }
    }

    #[test]
    fn closed_state_is_strictly_terminal() {
        assert!(HandState::Closed.is_terminal());
        assert!(!HandState::Running.is_terminal());
        for next in ALL_STATES {
            assert!(!HandState::Closed.can_transition_to(next));
        }
    }

    #[test]
    fn browser_engine_mode_classification() {
        assert_eq!(BrowserEngine::Chromium.engine_mode(), EngineMode::Full);
        assert_eq!(BrowserEngine::Camoufox.engine_mode(), EngineMode::Full);
        assert_eq!(BrowserEngine::Obscura.engine_mode(), EngineMode::Eco);
        assert_eq!(BrowserEngine::NativeHttpEco.engine_mode(), EngineMode::Eco);
        assert_eq!(
            serde_json::to_value(BrowserEngine::NativeHttpEco).unwrap(),
            "native_http_eco"
        );
        assert_eq!(
            serde_json::from_str::<BrowserEngine>(r#""obscura""#).unwrap(),
            BrowserEngine::Obscura
        );
        assert_eq!(BrowserEngine::Moli.engine_mode(), EngineMode::Eco);
        assert_eq!(BrowserEngine::Lightpanda.engine_mode(), EngineMode::Eco);
        assert!(BrowserEngine::Chromium.supports_zero_restart_takeover());
        assert!(!BrowserEngine::Lightpanda.supports_zero_restart_takeover());
    }

    #[test]
    fn hand_summary_json_roundtrip() {
        let now = Utc::now();
        let summary = HandSummary {
            hand_id: HandId::new("h1"),
            name: "research".to_owned(),
            enclave: "default".to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode: InteractionMode::Observe,
            state: HandState::Running,
            url: Some("https://example.com".to_owned()),
            title: Some("Example Domain".to_owned()),
            rss_mb: 148,
            pid: Some(42100),
            snapshot_rev: 3,
            created_at: now,
            updated_at: now,
        };
        let encoded = serde_json::to_string(&summary).unwrap();
        let decoded: HandSummary = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, summary);
    }
}
