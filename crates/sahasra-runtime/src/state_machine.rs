//! Validated Hand lifecycle state machine and transition history tracking.

use std::fmt;

use chrono::{DateTime, Utc};
use sahasra_core::{
    BrowserEngine, EngineMode, HandId, HandKind, HandState, HandSummary, InteractionMode,
    SahasraError, SahasraResult,
};
use serde::{Deserialize, Serialize};
use tracing::debug;

/// Sub-state reason explaining why a Hand is currently [`HandState::Paused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// Human interactive zero-restart takeover with frozen agent command queue.
    Takeover,
    /// Supervised policy gate awaiting human approval before continuing.
    Approval,
    /// Explicit manual pause without interactive takeover.
    Manual,
    /// Suspended due to inactivity before hibernation.
    Idle,
}

impl PauseReason {
    /// Returns the canonical `snake_case` name of this pause reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Takeover => "takeover",
            Self::Approval => "approval",
            Self::Manual => "manual",
            Self::Idle => "idle",
        }
    }
}

impl fmt::Display for PauseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Immutable audit record of a single validated Hand lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateTransitionRecord {
    pub from: HandState,
    pub to: HandState,
    pub interaction_mode: InteractionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<PauseReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub timestamp: DateTime<Utc>,
}

/// Stateful, invariant-preserving Hand lifecycle controller.
///
/// Enforces the canonical [`HandState`] transition matrix, preserves the prior
/// non-takeover [`InteractionMode`] across `Takeover` pauses, and tracks
/// telemetry, pinning, failure diagnostics, and transition history.
#[derive(Debug, Clone)]
pub struct HandLifecycle {
    hand_id: HandId,
    name: String,
    enclave: String,
    kind: HandKind,
    engine_mode: EngineMode,
    engine: BrowserEngine,
    interaction_mode: InteractionMode,
    prior_running_mode: InteractionMode,
    state: HandState,
    pause_reason: Option<PauseReason>,
    url: Option<String>,
    title: Option<String>,
    rss_mb: u64,
    pid: Option<u32>,
    snapshot_rev: u64,
    pinned: bool,
    failure_reason: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_active_at: DateTime<Utc>,
    history: Vec<StateTransitionRecord>,
}

impl HandLifecycle {
    /// Creates a new [`HandLifecycle`] starting in [`HandState::Created`].
    pub fn new(
        hand_id: HandId,
        name: impl Into<String>,
        enclave: impl Into<String>,
        engine_mode: EngineMode,
        engine: BrowserEngine,
        interaction_mode: InteractionMode,
        url: Option<String>,
    ) -> Self {
        let now = Utc::now();
        let prior_running_mode = match interaction_mode {
            InteractionMode::Observe => InteractionMode::Observe,
            InteractionMode::Headless | InteractionMode::Takeover => InteractionMode::Headless,
        };

        Self {
            hand_id,
            name: name.into(),
            enclave: enclave.into(),
            kind: HandKind::Browser,
            engine_mode,
            engine,
            interaction_mode,
            prior_running_mode,
            state: HandState::Created,
            pause_reason: None,
            url,
            title: None,
            rss_mb: 0,
            pid: None,
            snapshot_rev: 0,
            pinned: false,
            failure_reason: None,
            created_at: now,
            updated_at: now,
            last_active_at: now,
            history: Vec::new(),
        }
    }

    /// Overrides the polymorphic [`HandKind`] for non-browser hands.
    pub const fn with_kind(mut self, kind: HandKind) -> Self {
        self.kind = kind;
        self
    }

    /// Returns the Hand's canonical identifier.
    pub fn hand_id(&self) -> &HandId {
        &self.hand_id
    }

    /// Returns the Hand's human-readable name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the Enclave name owning this Hand.
    pub fn enclave(&self) -> &str {
        &self.enclave
    }

    /// Returns the polymorphic [`HandKind`].
    pub const fn kind(&self) -> HandKind {
        self.kind
    }

    /// Returns the Hand's [`EngineMode`].
    pub const fn engine_mode(&self) -> EngineMode {
        self.engine_mode
    }

    /// Returns the backing [`BrowserEngine`].
    pub const fn engine(&self) -> BrowserEngine {
        self.engine
    }

    /// Returns the current [`InteractionMode`].
    pub const fn interaction_mode(&self) -> InteractionMode {
        self.interaction_mode
    }

    /// Returns the non-takeover running [`InteractionMode`] restored upon resume.
    pub const fn prior_running_mode(&self) -> InteractionMode {
        self.prior_running_mode
    }

    /// Returns the current lifecycle [`HandState`].
    pub const fn state(&self) -> HandState {
        self.state
    }

    /// Returns the active [`PauseReason`] when paused, or `None` otherwise.
    pub const fn pause_reason(&self) -> Option<PauseReason> {
        self.pause_reason
    }

    /// Returns `true` when the Hand is paused specifically for human takeover.
    pub const fn is_in_takeover(&self) -> bool {
        matches!(
            (self.state, self.pause_reason),
            (HandState::Paused, Some(PauseReason::Takeover))
        )
    }

    /// Returns the last known page URL.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Returns the last known page title.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Returns the latest measured resident memory footprint in MiB.
    pub const fn rss_mb(&self) -> u64 {
        self.rss_mb
    }

    /// Returns the live OS process ID when running or paused.
    pub const fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Returns the monotonically increasing AXTree snapshot revision.
    pub const fn snapshot_rev(&self) -> u64 {
        self.snapshot_rev
    }

    /// Returns `true` if this Hand is pinned against automatic LRU hibernation.
    pub const fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Returns the last recorded failure reason when in [`HandState::Failed`].
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }

    /// Returns the creation timestamp.
    pub const fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Returns the last metadata/state update timestamp.
    pub const fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Returns the last user/agent activity timestamp used for LRU eviction.
    pub const fn last_active_at(&self) -> DateTime<Utc> {
        self.last_active_at
    }

    /// Returns the chronological history of all applied state transitions.
    pub fn history(&self) -> &[StateTransitionRecord] {
        &self.history
    }

    /// Marks or unmarks this Hand as pinned against automatic eviction.
    pub const fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
    }

    /// Records active agent or human interaction, refreshing LRU timestamps.
    pub const fn touch_activity(&mut self, now: DateTime<Utc>) {
        self.last_active_at = now;
        self.updated_at = now;
    }

    /// Updates observed page metadata and resident memory without resetting LRU activity.
    ///
    /// Passing `None` for `url` or `title` preserves the previously recorded value.
    pub fn update_telemetry(
        &mut self,
        url: Option<String>,
        title: Option<String>,
        rss_mb: u64,
        now: DateTime<Utc>,
    ) {
        if let Some(next_url) = url {
            self.url = Some(next_url);
        }
        if let Some(next_title) = title {
            self.title = Some(next_title);
        }
        self.rss_mb = rss_mb;
        self.updated_at = now;
    }

    /// Updates measured resident memory in MiB without resetting LRU activity.
    pub const fn set_rss_mb(&mut self, rss_mb: u64, now: DateTime<Utc>) {
        self.rss_mb = rss_mb;
        self.updated_at = now;
    }

    /// Increments and returns the snapshot revision, refreshing activity timestamps.
    pub const fn bump_snapshot_rev(&mut self, now: DateTime<Utc>) -> u64 {
        self.snapshot_rev = self.snapshot_rev.saturating_add(1);
        self.updated_at = now;
        self.last_active_at = now;
        self.snapshot_rev
    }

    /// Projects the current lifecycle state into a control-plane [`HandSummary`].
    pub fn to_summary(&self) -> HandSummary {
        HandSummary {
            hand_id: self.hand_id.clone(),
            name: self.name.clone(),
            enclave: self.enclave.clone(),
            kind: self.kind,
            engine_mode: self.engine_mode,
            engine: self.engine,
            interaction_mode: self.interaction_mode,
            state: self.state,
            url: self.url.clone(),
            title: self.title.clone(),
            rss_mb: self.rss_mb,
            pid: self.pid,
            snapshot_rev: self.snapshot_rev,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    /// Transitions `Created | Hibernated | Failed -> Starting` and clears `failure_reason`.
    pub fn start(
        &mut self,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        let to = self.state.transition_to(HandState::Starting)?;

        self.state = to;
        self.failure_reason = None;
        self.pause_reason = None;
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, reason, now))
    }

    /// Transitions `Starting -> Running`, attaches the process `pid`, and restores
    /// the non-takeover [`InteractionMode`].
    pub fn mark_running(
        &mut self,
        pid: Option<u32>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        if from != HandState::Starting {
            return Err(SahasraError::InvalidStateTransition {
                from,
                to: HandState::Running,
            });
        }
        let to = self.state.transition_to(HandState::Running)?;

        self.state = to;
        self.pid = pid;
        self.pause_reason = None;
        self.interaction_mode = self.prior_running_mode;
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, None, now))
    }

    /// Transitions `Running -> Paused` with the given [`PauseReason`].
    ///
    /// When `pause_reason` is [`PauseReason::Takeover`], verifies that the backing
    /// engine supports zero-restart takeover (denying Eco engines with
    /// [`SahasraError::PolicyDenied`]), saves the current running mode, and
    /// switches `interaction_mode` to [`InteractionMode::Takeover`] while
    /// preserving the live process PID.
    pub fn pause(
        &mut self,
        pause_reason: PauseReason,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        let to = self.state.transition_to(HandState::Paused)?;

        if pause_reason == PauseReason::Takeover {
            self.ensure_takeover_supported()?;
        }

        if self.interaction_mode != InteractionMode::Takeover {
            self.prior_running_mode = self.interaction_mode;
        }
        if pause_reason == PauseReason::Takeover {
            self.interaction_mode = InteractionMode::Takeover;
        }

        self.state = to;
        self.pause_reason = Some(pause_reason);
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, reason, now))
    }

    /// Switches the [`PauseReason`] while already [`HandState::Paused`] (for example
    /// `Approval <-> Takeover` or `Manual -> Takeover`).
    pub fn switch_pause_reason(
        &mut self,
        pause_reason: PauseReason,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        if self.state != HandState::Paused {
            return Err(SahasraError::InvalidStateTransition {
                from: self.state,
                to: HandState::Paused,
            });
        }

        if pause_reason == PauseReason::Takeover {
            self.ensure_takeover_supported()?;
            if self.interaction_mode != InteractionMode::Takeover {
                self.prior_running_mode = self.interaction_mode;
            }
            self.interaction_mode = InteractionMode::Takeover;
        } else {
            self.interaction_mode = self.prior_running_mode;
        }

        self.pause_reason = Some(pause_reason);
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(HandState::Paused, HandState::Paused, reason, now))
    }

    /// Transitions `Paused -> Running`, restoring `prior_running_mode`, clearing
    /// `pause_reason`, and incrementing `snapshot_rev` when `refresh_snapshot` is `true`.
    pub fn resume(
        &mut self,
        refresh_snapshot: bool,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        if from != HandState::Paused {
            return Err(SahasraError::InvalidStateTransition {
                from,
                to: HandState::Running,
            });
        }
        let to = self.state.transition_to(HandState::Running)?;

        self.state = to;
        self.interaction_mode = self.prior_running_mode;
        self.pause_reason = None;
        if refresh_snapshot {
            self.snapshot_rev = self.snapshot_rev.saturating_add(1);
        }
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, reason, now))
    }

    /// Transitions `Running | Paused -> Hibernated`, clearing `pid`, `rss_mb`, and `pause_reason`.
    pub fn hibernate(
        &mut self,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        let to = self.state.transition_to(HandState::Hibernated)?;

        self.state = to;
        self.pid = None;
        self.rss_mb = 0;
        self.pause_reason = None;
        if self.interaction_mode == InteractionMode::Takeover {
            self.interaction_mode = self.prior_running_mode;
        }
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, reason, now))
    }

    /// Transitions `Running | Paused | Hibernated | Failed -> Closed` (terminal),
    /// clearing `pid`, `rss_mb`, and `pause_reason`.
    pub fn close(
        &mut self,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        let to = self.state.transition_to(HandState::Closed)?;

        self.state = to;
        self.pid = None;
        self.rss_mb = 0;
        self.pause_reason = None;
        if self.interaction_mode == InteractionMode::Takeover {
            self.interaction_mode = self.prior_running_mode;
        }
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, reason, now))
    }

    /// Transitions `Created | Starting | Running | Paused -> Failed`, recording
    /// `failure_reason` and clearing `pid`, `rss_mb`, and `pause_reason`.
    pub fn fail(
        &mut self,
        failure_reason: impl Into<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<StateTransitionRecord> {
        let from = self.state;
        let to = self.state.transition_to(HandState::Failed)?;

        let reason_text = failure_reason.into();
        self.state = to;
        self.failure_reason = Some(reason_text.clone());
        self.pid = None;
        self.rss_mb = 0;
        self.pause_reason = None;
        if self.interaction_mode == InteractionMode::Takeover {
            self.interaction_mode = self.prior_running_mode;
        }
        self.updated_at = now;
        self.last_active_at = now;

        Ok(self.record_transition(from, to, Some(reason_text), now))
    }

    /// Toggles `Headless <-> Observe` while [`HandState::Running`].
    ///
    /// Rejects [`InteractionMode::Takeover`] (which must transition through
    /// [`Self::pause`] with [`PauseReason::Takeover`]) and rejects non-`Running` states.
    pub fn set_interaction_mode(
        &mut self,
        mode: InteractionMode,
        now: DateTime<Utc>,
    ) -> SahasraResult<()> {
        if mode == InteractionMode::Takeover {
            return Err(SahasraError::PolicyDenied(format!(
                "hand `{}` cannot enter takeover via set_interaction_mode; use pause(PauseReason::Takeover)",
                self.hand_id
            )));
        }

        if self.state != HandState::Running {
            return Err(SahasraError::InvalidStateTransition {
                from: self.state,
                to: HandState::Running,
            });
        }

        self.interaction_mode = mode;
        self.prior_running_mode = mode;
        self.updated_at = now;
        debug!(
            hand_id = %self.hand_id,
            interaction_mode = %mode,
            "updated running interaction mode"
        );
        Ok(())
    }

    fn ensure_takeover_supported(&self) -> SahasraResult<()> {
        if !self.engine.supports_zero_restart_takeover() || self.engine_mode == EngineMode::Eco {
            return Err(SahasraError::PolicyDenied(format!(
                "hand `{}` uses engine `{}` ({}) which does not support zero-restart takeover; migrate to a full engine first",
                self.hand_id, self.engine, self.engine_mode
            )));
        }
        Ok(())
    }

    fn record_transition(
        &mut self,
        from: HandState,
        to: HandState,
        reason: Option<String>,
        timestamp: DateTime<Utc>,
    ) -> StateTransitionRecord {
        let record = StateTransitionRecord {
            from,
            to,
            interaction_mode: self.interaction_mode,
            pause_reason: self.pause_reason,
            reason,
            timestamp,
        };
        debug!(
            hand_id = %self.hand_id,
            from = %from,
            to = %to,
            interaction_mode = %self.interaction_mode,
            pause_reason = ?self.pause_reason,
            "hand lifecycle state transition"
        );
        self.history.push(record.clone());
        record
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use sahasra_core::{
        BrowserEngine, EngineMode, ErrorCode, HandId, HandKind, HandState, InteractionMode,
        SahasraError, SahasraResult,
    };

    use super::{HandLifecycle, PauseReason, StateTransitionRecord};

    fn make_full_hand(mode: InteractionMode) -> HandLifecycle {
        HandLifecycle::new(
            HandId::new("h1"),
            "research",
            "default",
            EngineMode::Full,
            BrowserEngine::Chromium,
            mode,
            Some("https://example.com".to_owned()),
        )
    }

    fn make_eco_hand(engine: BrowserEngine) -> HandLifecycle {
        HandLifecycle::new(
            HandId::new("h2"),
            "eco-scraper",
            "default",
            EngineMode::Eco,
            engine,
            InteractionMode::Headless,
            Some("https://example.org".to_owned()),
        )
    }

    #[test]
    fn pause_reason_display_and_snake_case_serde() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            (PauseReason::Takeover, "takeover"),
            (PauseReason::Approval, "approval"),
            (PauseReason::Manual, "manual"),
            (PauseReason::Idle, "idle"),
        ];
        for (reason, expected) in cases {
            assert_eq!(reason.as_str(), expected);
            assert_eq!(reason.to_string(), expected);
            let encoded = serde_json::to_string(&reason)?;
            assert_eq!(encoded, format!("\"{expected}\""));
            let decoded: PauseReason = serde_json::from_str(&encoded)?;
            assert_eq!(decoded, reason);
        }
        Ok(())
    }

    #[test]
    fn initial_state_and_zero_restart_takeover_roundtrip() -> SahasraResult<()> {
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(1);
        let t2 = t0 + Duration::seconds(2);
        let t3 = t0 + Duration::seconds(3);
        let t4 = t0 + Duration::seconds(4);

        let mut lc = make_full_hand(InteractionMode::Observe);
        assert_eq!(lc.state(), HandState::Created);
        assert_eq!(lc.hand_id().as_str(), "h1");
        assert_eq!(lc.name(), "research");
        assert_eq!(lc.enclave(), "default");
        assert_eq!(lc.kind(), HandKind::Browser);
        assert_eq!(lc.engine_mode(), EngineMode::Full);
        assert_eq!(lc.engine(), BrowserEngine::Chromium);
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);
        assert_eq!(lc.url(), Some("https://example.com"));
        assert_eq!(lc.title(), None);
        assert_eq!(lc.pid(), None);
        assert_eq!(lc.rss_mb(), 0);
        assert_eq!(lc.snapshot_rev(), 0);
        assert!(!lc.is_pinned());
        assert_eq!(lc.pause_reason(), None);
        assert_eq!(lc.failure_reason(), None);
        assert!(lc.history().is_empty());

        let r1 = lc.start(Some("initial launch".to_owned()), t1)?;
        assert_eq!((r1.from, r1.to), (HandState::Created, HandState::Starting));

        let r2 = lc.mark_running(Some(42_100), t2)?;
        assert_eq!((r2.from, r2.to), (HandState::Starting, HandState::Running));
        assert_eq!(lc.pid(), Some(42_100));
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);

        lc.update_telemetry(
            Some("https://app.example.com/login".to_owned()),
            Some("Sign In".to_owned()),
            165,
            t2,
        );
        assert_eq!(lc.url(), Some("https://app.example.com/login"));
        assert_eq!(lc.title(), Some("Sign In"));
        assert_eq!(lc.rss_mb(), 165);

        // Zero-restart takeover preserves PID and RSS while saving Observe as prior mode
        let r3 = lc.pause(PauseReason::Takeover, Some("solve MFA".to_owned()), t3)?;
        assert_eq!((r3.from, r3.to), (HandState::Running, HandState::Paused));
        assert_eq!(r3.interaction_mode, InteractionMode::Takeover);
        assert_eq!(r3.pause_reason, Some(PauseReason::Takeover));
        assert!(lc.is_in_takeover());
        assert_eq!(lc.pid(), Some(42_100));
        assert_eq!(lc.rss_mb(), 165);

        // Resume restores prior Observe mode, clears pause reason, bumps snapshot_rev
        let r4 = lc.resume(true, Some("MFA complete".to_owned()), t4)?;
        assert_eq!((r4.from, r4.to), (HandState::Paused, HandState::Running));
        assert_eq!(r4.interaction_mode, InteractionMode::Observe);
        assert_eq!(r4.pause_reason, None);
        assert!(!lc.is_in_takeover());
        assert_eq!(lc.snapshot_rev(), 1);
        assert_eq!(lc.pid(), Some(42_100));
        Ok(())
    }

    #[test]
    fn hibernate_session_resume_and_terminal_close() -> SahasraResult<()> {
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(1);
        let t2 = t0 + Duration::seconds(2);
        let t3 = t0 + Duration::seconds(3);
        let t4 = t0 + Duration::seconds(4);

        let mut lc = make_full_hand(InteractionMode::Observe);
        lc.start(None, t0)?;
        lc.mark_running(Some(42_100), t0)?;
        lc.set_rss_mb(180, t0);

        // Hibernate clears PID and RSS
        let r_hib = lc.hibernate(Some("RAM pressure".to_owned()), t1)?;
        assert_eq!(r_hib.to, HandState::Hibernated);
        assert_eq!(lc.pid(), None);
        assert_eq!(lc.rss_mb(), 0);
        assert_eq!(lc.pause_reason(), None);

        // Session Resume: Hibernated -> Starting -> Running
        let r_start = lc.start(Some("session resume".to_owned()), t2)?;
        assert_eq!(
            (r_start.from, r_start.to),
            (HandState::Hibernated, HandState::Starting)
        );
        let r_run = lc.mark_running(Some(42_999), t3)?;
        assert_eq!(r_run.to, HandState::Running);
        assert_eq!(lc.pid(), Some(42_999));
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);

        // Close: terminal state
        let r_close = lc.close(Some("user closed".to_owned()), t4)?;
        assert_eq!(r_close.to, HandState::Closed);
        assert_eq!(lc.pid(), None);
        assert_eq!(lc.rss_mb(), 0);
        assert_eq!(lc.history().len(), 6);

        let summary = lc.to_summary();
        assert_eq!(summary.hand_id, HandId::new("h1"));
        assert_eq!(summary.state, HandState::Closed);
        assert_eq!(summary.updated_at, t4);

        // Closed is strictly terminal
        let Err(closed_err) = lc.start(None, t4) else {
            panic!("closed hand must reject start");
        };
        assert_eq!(closed_err.code(), ErrorCode::InvalidStateTransition);
        Ok(())
    }

    #[test]
    fn eco_engines_reject_zero_restart_takeover_but_allow_approval_pause() -> SahasraResult<()> {
        let now = Utc::now();
        for engine in [
            BrowserEngine::Obscura,
            BrowserEngine::Moli,
            BrowserEngine::Lightpanda,
        ] {
            let mut lc = make_eco_hand(engine);
            lc.start(None, now)?;
            lc.mark_running(Some(1001), now)?;

            let Err(err) = lc.pause(PauseReason::Takeover, Some("need captcha".to_owned()), now)
            else {
                panic!("eco engine {engine} must reject zero-restart takeover");
            };
            assert_eq!(err.code(), ErrorCode::PolicyDenied);
            assert_eq!(lc.state(), HandState::Running);
            assert_eq!(lc.interaction_mode(), InteractionMode::Headless);

            // Non-takeover pause (Approval) is still permitted on Eco engines
            lc.pause(
                PauseReason::Approval,
                Some("supervised gate".to_owned()),
                now,
            )?;
            assert_eq!(lc.state(), HandState::Paused);
            assert_eq!(lc.pause_reason(), Some(PauseReason::Approval));

            // Switching from Approval -> Takeover must also be denied on Eco engines
            let Err(switch_err) = lc.switch_pause_reason(PauseReason::Takeover, None, now) else {
                panic!("eco engine {engine} must reject switch to takeover");
            };
            assert_eq!(switch_err.code(), ErrorCode::PolicyDenied);
            assert_eq!(lc.pause_reason(), Some(PauseReason::Approval));
        }
        Ok(())
    }

    #[test]
    fn switch_pause_reason_toggles_between_approval_manual_and_takeover() -> SahasraResult<()> {
        let now = Utc::now();
        let mut lc = make_full_hand(InteractionMode::Observe);
        lc.start(None, now)?;
        lc.mark_running(Some(777), now)?;

        // Cannot switch pause reason while Running
        let Err(not_paused) = lc.switch_pause_reason(PauseReason::Takeover, None, now) else {
            panic!("switch_pause_reason must fail while Running");
        };
        assert_eq!(not_paused.code(), ErrorCode::InvalidStateTransition);

        // Running(Observe) -> Paused(Approval) keeps Observe
        lc.pause(
            PauseReason::Approval,
            Some("payment confirmation".to_owned()),
            now,
        )?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);
        assert_eq!(lc.pause_reason(), Some(PauseReason::Approval));

        // Paused(Approval) -> Paused(Takeover) enters Takeover while preserving prior Observe
        let rec = lc.switch_pause_reason(
            PauseReason::Takeover,
            Some("human opened viewport".to_owned()),
            now,
        )?;
        assert_eq!(rec.from, HandState::Paused);
        assert_eq!(rec.to, HandState::Paused);
        assert_eq!(lc.interaction_mode(), InteractionMode::Takeover);
        assert_eq!(lc.pause_reason(), Some(PauseReason::Takeover));
        assert_eq!(lc.pid(), Some(777));

        // Paused(Takeover) -> Paused(Manual) exits Takeover back to prior Observe
        lc.switch_pause_reason(PauseReason::Manual, None, now)?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);
        assert_eq!(lc.pause_reason(), Some(PauseReason::Manual));

        // Resume without snapshot refresh keeps snapshot_rev at 0
        lc.resume(false, None, now)?;
        assert_eq!(lc.state(), HandState::Running);
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);
        assert_eq!(lc.snapshot_rev(), 0);
        Ok(())
    }

    #[test]
    fn set_interaction_mode_enforces_running_and_rejects_takeover() -> SahasraResult<()> {
        let now = Utc::now();
        let mut lc = make_full_hand(InteractionMode::Headless);

        // Rejected in Created state
        let Err(created_err) = lc.set_interaction_mode(InteractionMode::Observe, now) else {
            panic!("set_interaction_mode must fail in Created");
        };
        assert!(matches!(
            created_err,
            SahasraError::InvalidStateTransition {
                from: HandState::Created,
                to: HandState::Running
            }
        ));

        lc.start(None, now)?;
        lc.mark_running(Some(555), now)?;

        // Headless <-> Observe allowed while Running
        lc.set_interaction_mode(InteractionMode::Observe, now)?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Observe);
        assert_eq!(lc.prior_running_mode(), InteractionMode::Observe);

        lc.set_interaction_mode(InteractionMode::Headless, now)?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Headless);
        assert_eq!(lc.prior_running_mode(), InteractionMode::Headless);

        // Takeover directly via set_interaction_mode is rejected
        let Err(takeover_err) = lc.set_interaction_mode(InteractionMode::Takeover, now) else {
            panic!("set_interaction_mode must reject Takeover");
        };
        assert_eq!(takeover_err.code(), ErrorCode::PolicyDenied);

        // Rejected while Paused
        lc.pause(PauseReason::Manual, None, now)?;
        let Err(paused_err) = lc.set_interaction_mode(InteractionMode::Observe, now) else {
            panic!("set_interaction_mode must fail while Paused");
        };
        assert_eq!(paused_err.code(), ErrorCode::InvalidStateTransition);
        Ok(())
    }

    #[test]
    fn failure_and_retry_cycle_clears_and_restores_fields() -> SahasraResult<()> {
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(5);
        let t2 = t0 + Duration::seconds(10);

        // Constructing with InteractionMode::Takeover normalizes prior_running_mode to Headless
        let mut lc = make_full_hand(InteractionMode::Takeover);
        lc.start(None, t0)?;
        lc.mark_running(Some(9001), t0)?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Headless);

        lc.set_rss_mb(220, t0);
        lc.pause(PauseReason::Takeover, Some("human login".to_owned()), t0)?;
        assert_eq!(lc.interaction_mode(), InteractionMode::Takeover);

        // Crash during takeover transitions Paused -> Failed and clears process/takeover state
        let fail_rec = lc.fail("chromium exited with SIGSEGV", t1)?;
        assert_eq!(fail_rec.from, HandState::Paused);
        assert_eq!(fail_rec.to, HandState::Failed);
        assert_eq!(
            fail_rec.reason.as_deref(),
            Some("chromium exited with SIGSEGV")
        );
        assert_eq!(lc.failure_reason(), Some("chromium exited with SIGSEGV"));
        assert_eq!(lc.pid(), None);
        assert_eq!(lc.rss_mb(), 0);
        assert_eq!(lc.pause_reason(), None);
        assert_eq!(lc.interaction_mode(), InteractionMode::Headless);

        // Retry launch: Failed -> Starting clears failure_reason
        lc.start(Some("retry after crash".to_owned()), t2)?;
        assert_eq!(lc.state(), HandState::Starting);
        assert_eq!(lc.failure_reason(), None);

        lc.mark_running(Some(9002), t2)?;
        assert_eq!(lc.state(), HandState::Running);
        assert_eq!(lc.pid(), Some(9002));
        Ok(())
    }

    #[test]
    fn illegal_state_transitions_are_rejected_without_mutating_state() -> SahasraResult<()> {
        let now = Utc::now();
        let mut lc = make_full_hand(InteractionMode::Headless);

        // Created cannot jump straight to Running, Paused, Hibernated, or Closed
        assert!(lc.mark_running(Some(1), now).is_err());
        assert!(lc.pause(PauseReason::Manual, None, now).is_err());
        assert!(lc.resume(false, None, now).is_err());
        assert!(lc.hibernate(None, now).is_err());
        assert!(lc.close(None, now).is_err());
        assert_eq!(lc.state(), HandState::Created);
        assert!(lc.history().is_empty());

        // Starting cannot pause, resume, hibernate, or close
        lc.start(None, now)?;
        assert!(lc.start(None, now).is_err());
        assert!(lc.pause(PauseReason::Manual, None, now).is_err());
        assert!(lc.resume(false, None, now).is_err());
        assert!(lc.hibernate(None, now).is_err());
        assert!(lc.close(None, now).is_err());
        assert_eq!(lc.state(), HandState::Starting);

        // Running cannot call start, mark_running, or resume
        lc.mark_running(Some(1234), now)?;
        assert!(lc.start(None, now).is_err());
        assert!(lc.mark_running(Some(5678), now).is_err());
        assert!(lc.resume(true, None, now).is_err());
        assert_eq!(lc.pid(), Some(1234));

        // Paused cannot call mark_running directly (must use resume)
        lc.pause(PauseReason::Manual, None, now)?;
        assert!(lc.mark_running(Some(9999), now).is_err());
        assert_eq!(lc.state(), HandState::Paused);
        Ok(())
    }

    #[test]
    fn telemetry_pinning_activity_and_record_serde() -> Result<(), Box<dyn std::error::Error>> {
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(10);
        let t2 = t0 + Duration::seconds(20);
        let t3 = t0 + Duration::seconds(30);

        let mut lc = make_full_hand(InteractionMode::Headless).with_kind(HandKind::Browser);
        lc.start(None, t0)?;
        lc.mark_running(Some(321), t0)?;

        // Telemetry updates do NOT reset last_active_at
        lc.update_telemetry(None, Some("Initial Title".to_owned()), 110, t1);
        assert_eq!(lc.url(), Some("https://example.com"));
        assert_eq!(lc.title(), Some("Initial Title"));
        assert_eq!(lc.rss_mb(), 110);
        assert_eq!(lc.updated_at(), t1);
        assert_eq!(lc.last_active_at(), t0);

        lc.set_rss_mb(140, t2);
        assert_eq!(lc.rss_mb(), 140);
        assert_eq!(lc.updated_at(), t2);
        assert_eq!(lc.last_active_at(), t0);

        // Explicit activity touch and snapshot bump refresh last_active_at
        lc.touch_activity(t2);
        assert_eq!(lc.last_active_at(), t2);

        let rev = lc.bump_snapshot_rev(t3);
        assert_eq!(rev, 1);
        assert_eq!(lc.snapshot_rev(), 1);
        assert_eq!(lc.last_active_at(), t3);
        assert_eq!(lc.updated_at(), t3);

        lc.set_pinned(true);
        assert!(lc.is_pinned());
        lc.set_pinned(false);
        assert!(!lc.is_pinned());

        let Some(first) = lc.history().first() else {
            panic!("expected transition history record");
        };
        let encoded = serde_json::to_string(first)?;
        let decoded: StateTransitionRecord = serde_json::from_str(&encoded)?;
        assert_eq!(&decoded, first);
        Ok(())
    }
}
