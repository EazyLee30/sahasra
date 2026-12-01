//! Event broadcast & topic-filtered subscription bus for Sahasra Swarm,
//! Control Deck (`/v1/events`), and `sahasra top`.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use sahasra_core::{DaemonEvent, HandId};
use sahasra_runtime::HandSupervisor;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

/// Default broadcast ring buffer capacity for [`SwarmEventBus`].
pub const DEFAULT_BUS_CAPACITY: usize = 512;

/// Canonical Multi-Cursor palette color tokens shared with `apps/sahasra-desk`.
pub const CURSOR_COLOR_TOKENS: [&str; 5] = ["jade", "azure", "amber", "emerald", "violet"];

/// Coarse event topic category corresponding to `/v1/events` WebSocket subscriptions
/// (`docs/05-mvp-specification.md` §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventTopic {
    /// Hand lifecycle state changes (`DaemonEvent::HandStateChanged`).
    Hand,
    /// Multi-Cursor telemetry (`DaemonEvent::CursorMoved`).
    Cursor,
    /// Visual viewport screencast frames (`DaemonEvent::ScreencastFrame`).
    Screencast,
    /// Human takeover requests & policy approval gates (`DaemonEvent::TakeoverRequested`).
    Takeover,
    /// RAM budget pressure & eviction advisories (`DaemonEvent::RamPressureWarning`).
    Budget,
    /// Structured security & lifecycle audit logs (`DaemonEvent::AuditLogged`).
    Audit,
}

impl EventTopic {
    /// Returns the canonical `snake_case` wire name for this topic.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hand => "hand",
            Self::Cursor => "cursor",
            Self::Screencast => "screencast",
            Self::Takeover => "takeover",
            Self::Budget => "budget",
            Self::Audit => "audit",
        }
    }

    /// Classifies a [`DaemonEvent`] into its corresponding [`EventTopic`].
    pub const fn of(event: &DaemonEvent) -> Self {
        topic_of(event)
    }
}

impl fmt::Display for EventTopic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EventTopic {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hand" => Ok(Self::Hand),
            "cursor" => Ok(Self::Cursor),
            "screencast" => Ok(Self::Screencast),
            "takeover" => Ok(Self::Takeover),
            "budget" => Ok(Self::Budget),
            "audit" => Ok(Self::Audit),
            other => Err(format!("unknown event topic `{other}`")),
        }
    }
}

/// Maps any [`DaemonEvent`] variant to its canonical [`EventTopic`].
pub const fn topic_of(event: &DaemonEvent) -> EventTopic {
    match event {
        DaemonEvent::HandStateChanged { .. } => EventTopic::Hand,
        DaemonEvent::CursorMoved { .. } => EventTopic::Cursor,
        DaemonEvent::ScreencastFrame { .. } => EventTopic::Screencast,
        DaemonEvent::TakeoverRequested { .. } => EventTopic::Takeover,
        DaemonEvent::RamPressureWarning { .. } => EventTopic::Budget,
        DaemonEvent::AuditLogged { .. } => EventTopic::Audit,
    }
}

/// Extracts the primary [`HandId`] associated with a [`DaemonEvent`], if any.
pub fn event_hand_id(event: &DaemonEvent) -> Option<&HandId> {
    match event {
        DaemonEvent::HandStateChanged { hand_id, .. }
        | DaemonEvent::CursorMoved { hand_id, .. }
        | DaemonEvent::ScreencastFrame { hand_id, .. }
        | DaemonEvent::TakeoverRequested { hand_id, .. } => Some(hand_id),
        DaemonEvent::RamPressureWarning { affected_hands, .. } => affected_hands.first(),
        DaemonEvent::AuditLogged { record } => record.hand_id.as_ref(),
    }
}

/// Subscription predicate filtering [`DaemonEvent`]s by topic and [`HandId`].
///
/// An empty `topics` list matches all topics. An empty `hand_ids` list or one
/// containing `"*"` matches all hands (including global system events).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFilter {
    #[serde(default)]
    pub topics: Vec<EventTopic>,
    #[serde(default)]
    pub hand_ids: Vec<HandId>,
}

impl EventFilter {
    /// Returns a filter matching every event across all topics and hands.
    pub const fn all() -> Self {
        Self {
            topics: Vec::new(),
            hand_ids: Vec::new(),
        }
    }

    /// Creates a filter matching only events belonging to `topics` across all hands.
    pub fn with_topics(topics: impl IntoIterator<Item = EventTopic>) -> Self {
        Self {
            topics: topics.into_iter().collect(),
            hand_ids: Vec::new(),
        }
    }

    /// Creates a filter matching all topics for the specified `hand_ids`.
    pub fn with_hand_ids(hand_ids: impl IntoIterator<Item = HandId>) -> Self {
        Self {
            topics: Vec::new(),
            hand_ids: hand_ids.into_iter().collect(),
        }
    }

    /// Creates a filter matching all topics for a single [`HandId`].
    pub fn for_hand(hand_id: impl Into<HandId>) -> Self {
        Self {
            topics: Vec::new(),
            hand_ids: vec![hand_id.into()],
        }
    }

    /// Returns `true` if `event` satisfies both the topic and hand ID predicates.
    pub fn matches(&self, event: &DaemonEvent) -> bool {
        if !self.topics.is_empty() && !self.topics.contains(&topic_of(event)) {
            return false;
        }

        if self.hand_ids.is_empty() || self.hand_ids.iter().any(|id| id.as_str() == "*") {
            return true;
        }

        match event {
            DaemonEvent::HandStateChanged { hand_id, .. }
            | DaemonEvent::CursorMoved { hand_id, .. }
            | DaemonEvent::ScreencastFrame { hand_id, .. }
            | DaemonEvent::TakeoverRequested { hand_id, .. } => self.hand_ids.contains(hand_id),
            DaemonEvent::RamPressureWarning { affected_hands, .. } => {
                affected_hands.iter().any(|id| self.hand_ids.contains(id))
            }
            DaemonEvent::AuditLogged { record } => record
                .hand_id
                .as_ref()
                .is_some_and(|id| self.hand_ids.contains(id)),
        }
    }
}

/// Sequenced control-plane event envelope matching `docs/05-mvp-specification.md` §4.3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub event: DaemonEvent,
}

impl EventEnvelope {
    /// Returns the [`EventTopic`] for the wrapped [`DaemonEvent`].
    pub const fn topic(&self) -> EventTopic {
        topic_of(&self.event)
    }

    /// Returns the primary [`HandId`] associated with the wrapped event, if any.
    pub fn hand_id(&self) -> Option<&HandId> {
        event_hand_id(&self.event)
    }

    /// Returns the UTC timestamp recorded inside the wrapped [`DaemonEvent`].
    pub const fn timestamp(&self) -> DateTime<Utc> {
        match &self.event {
            DaemonEvent::HandStateChanged { timestamp, .. }
            | DaemonEvent::CursorMoved { timestamp, .. }
            | DaemonEvent::ScreencastFrame { timestamp, .. }
            | DaemonEvent::TakeoverRequested { timestamp, .. }
            | DaemonEvent::RamPressureWarning { timestamp, .. } => *timestamp,
            DaemonEvent::AuditLogged { record } => record.timestamp,
        }
    }
}

#[derive(Debug)]
struct SwarmEventBusInner {
    seq_guard: Mutex<u64>,
    raw_tx: broadcast::Sender<DaemonEvent>,
    envelope_tx: broadcast::Sender<EventEnvelope>,
}

/// Multi-subscriber event bus with strictly monotonic sequence numbers,
/// topic/hand filtering, and supervisor bridging.
#[derive(Debug, Clone)]
pub struct SwarmEventBus {
    inner: Arc<SwarmEventBusInner>,
}

impl Default for SwarmEventBus {
    fn default() -> Self {
        Self::new(DEFAULT_BUS_CAPACITY)
    }
}

impl SwarmEventBus {
    /// Creates a new [`SwarmEventBus`] with the requested broadcast ring capacity
    /// (clamped to at least `1`).
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        let (raw_tx, _) = broadcast::channel(cap);
        let (envelope_tx, _) = broadcast::channel(cap);
        Self {
            inner: Arc::new(SwarmEventBusInner {
                seq_guard: Mutex::new(0),
                raw_tx,
                envelope_tx,
            }),
        }
    }

    /// Publishes `event` to all subscribers and returns its monotonically increasing `seq`.
    ///
    /// Sequence assignment and channel enqueue are serialized under a short-lived lock so
    /// every subscriber observes strictly increasing `seq` values in delivery order.
    pub fn publish(&self, event: DaemonEvent) -> u64 {
        let mut seq_guard = self
            .inner
            .seq_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *seq_guard = seq_guard.saturating_add(1);
        let seq = *seq_guard;
        let envelope = EventEnvelope {
            seq,
            event: event.clone(),
        };
        let _ = self.inner.raw_tx.send(event);
        let _ = self.inner.envelope_tx.send(envelope);
        seq
    }

    /// Returns the most recently assigned sequence number (`0` before the first event).
    pub fn current_seq(&self) -> u64 {
        let seq_guard = self
            .inner
            .seq_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *seq_guard
    }

    /// Returns the number of active filtered envelope subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.inner.envelope_tx.receiver_count()
    }

    /// Subscribes to all events across every topic and Hand.
    pub fn subscribe(&self) -> FilteredEventStream {
        self.subscribe_filtered(EventFilter::all())
    }

    /// Subscribes to events matching `filter`.
    pub fn subscribe_filtered(&self, filter: EventFilter) -> FilteredEventStream {
        FilteredEventStream {
            rx: self.inner.envelope_tx.subscribe(),
            filter,
            lagged_events: 0,
        }
    }

    /// Subscribes directly to the underlying unfiltered [`DaemonEvent`] broadcast channel.
    pub fn subscribe_raw(&self) -> broadcast::Receiver<DaemonEvent> {
        self.inner.raw_tx.subscribe()
    }

    /// Spawns a background task forwarding every [`DaemonEvent`] emitted by `supervisor`
    /// onto this [`SwarmEventBus`].
    ///
    /// Subscribes synchronously before spawning so events emitted immediately after this
    /// call returns are never missed.
    pub fn bridge_from_supervisor(&self, supervisor: &HandSupervisor) -> JoinHandle<()> {
        let mut rx = supervisor.subscribe_events();
        let bus = self.clone();

        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        bus.publish(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(
                            skipped,
                            "swarm event bus bridge lagged behind HandSupervisor broadcast"
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        debug!("HandSupervisor broadcast closed; stopping SwarmEventBus bridge");
                        break;
                    }
                }
            }
        })
    }
}

/// Topic- and hand-filtered async stream of sequenced [`EventEnvelope`]s.
#[derive(Debug)]
pub struct FilteredEventStream {
    rx: broadcast::Receiver<EventEnvelope>,
    filter: EventFilter,
    lagged_events: u64,
}

impl FilteredEventStream {
    /// Awaits the next [`EventEnvelope`] matching the active [`EventFilter`].
    ///
    /// Automatically skips non-matching events and recovers from ring-buffer lag
    /// (recording skipped counts in [`Self::lagged_events`]). Returns `None` once
    /// all [`SwarmEventBus`] senders have been dropped.
    pub async fn recv(&mut self) -> Option<EventEnvelope> {
        loop {
            match self.rx.recv().await {
                Ok(envelope) => {
                    if self.filter.matches(&envelope.event) {
                        return Some(envelope);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    self.lagged_events = self.lagged_events.saturating_add(skipped);
                    warn!(skipped, "filtered event stream lagged behind SwarmEventBus");
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// Attempts to receive the next matching [`EventEnvelope`] without awaiting.
    pub fn try_recv(&mut self) -> Result<EventEnvelope, broadcast::error::TryRecvError> {
        loop {
            match self.rx.try_recv() {
                Ok(envelope) => {
                    if self.filter.matches(&envelope.event) {
                        return Ok(envelope);
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                    self.lagged_events = self.lagged_events.saturating_add(skipped);
                    warn!(skipped, "filtered event stream lagged during try_recv");
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Returns a reference to the current [`EventFilter`].
    pub const fn filter(&self) -> &EventFilter {
        &self.filter
    }

    /// Replaces the active [`EventFilter`] (e.g., on WebSocket `subscribe` control frames).
    pub fn set_filter(&mut self, filter: EventFilter) {
        self.filter = filter;
    }

    /// Returns the cumulative number of messages skipped due to subscriber lag.
    pub const fn lagged_events(&self) -> u64 {
        self.lagged_events
    }
}

/// Deterministic Multi-Cursor color token allocator matching `apps/sahasra-desk`
/// (`jade`, `azure`, `amber`, `emerald`, `violet`).
#[derive(Debug, Clone, Copy, Default)]
pub struct CursorPalette;

impl CursorPalette {
    /// Ordered palette of supported cursor color tokens.
    pub const TOKENS: [&'static str; 5] = CURSOR_COLOR_TOKENS;

    /// Deterministically assigns a cursor color token for `agent_label`.
    ///
    /// Canonical agent labels map consistently with Control Deck (`claude*` -> `jade`,
    /// `codex*` -> `azure`, `human*`/`local-user` -> `amber`, `swarm*` -> `emerald`,
    /// `openclaw*` -> `violet`). Arbitrary labels are hashed with stable FNV-1a 64-bit
    /// hashing across platforms and Rust versions.
    pub fn color_for(agent_label: &str) -> &'static str {
        let normalized = agent_label.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Self::TOKENS[0];
        }
        if normalized.contains("claude") {
            return "jade";
        }
        if normalized.contains("codex") {
            return "azure";
        }
        if normalized.contains("human") || normalized == "local-user" {
            return "amber";
        }
        if normalized.contains("swarm") {
            return "emerald";
        }
        if normalized.contains("openclaw") {
            return "violet";
        }

        let hash = fnv1a_64(normalized.as_bytes());
        let idx = usize::try_from(hash % (Self::TOKENS.len() as u64)).unwrap_or(0);
        Self::TOKENS[idx]
    }

    /// Returns the palette color token at `index` (wrapping modulo palette size).
    pub const fn by_index(index: usize) -> &'static str {
        Self::TOKENS[index % Self::TOKENS.len()]
    }
}

/// Stable 64-bit FNV-1a hash used for platform- and version-independent color assignment.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Utc;
    use sahasra_core::{AuditRecord, HandState, InteractionMode};

    use super::*;

    fn hand_event(hand_id: &str) -> DaemonEvent {
        DaemonEvent::HandStateChanged {
            hand_id: HandId::new(hand_id),
            from: HandState::Starting,
            to: HandState::Running,
            interaction_mode: InteractionMode::Headless,
            url: Some("https://example.com".to_owned()),
            rss_mb: 160,
            reason: None,
            timestamp: Utc::now(),
        }
    }

    fn cursor_event(hand_id: &str, actor: &str) -> DaemonEvent {
        DaemonEvent::CursorMoved {
            hand_id: HandId::new(hand_id),
            actor: actor.to_owned(),
            color_token: CursorPalette::color_for(actor).to_owned(),
            x: 120.0,
            y: 240.0,
            viewport_width: 1280,
            viewport_height: 800,
            target_handle: Some(format!("@{hand_id}:e1")),
            label: Some("click".to_owned()),
            timestamp: Utc::now(),
        }
    }

    #[test]
    fn topic_of_maps_every_daemon_event_variant() {
        let now = Utc::now();
        assert_eq!(topic_of(&hand_event("h1")), EventTopic::Hand);
        assert_eq!(
            topic_of(&cursor_event("h1", "claude-code")),
            EventTopic::Cursor
        );
        assert_eq!(
            topic_of(&DaemonEvent::ScreencastFrame {
                hand_id: HandId::new("h1"),
                frame_id: 1,
                format: "jpeg".to_owned(),
                width: 640,
                height: 360,
                data_b64: String::new(),
                timestamp: now,
            }),
            EventTopic::Screencast
        );
        assert_eq!(
            topic_of(&DaemonEvent::TakeoverRequested {
                hand_id: HandId::new("h2"),
                requested_by: "codex".to_owned(),
                reason: "2fa".to_owned(),
                url: None,
                timestamp: now,
            }),
            EventTopic::Takeover
        );
        assert_eq!(
            topic_of(&DaemonEvent::RamPressureWarning {
                used_mb: 1800,
                limit_mb: 2048,
                active_hands: 6,
                watermark: "hard".to_owned(),
                affected_hands: vec![HandId::new("h3")],
                timestamp: now,
            }),
            EventTopic::Budget
        );
        assert_eq!(
            topic_of(&DaemonEvent::AuditLogged {
                record: AuditRecord::new(
                    "default",
                    Some(HandId::new("h1")),
                    "local-user",
                    "hand.create",
                    "ok",
                    serde_json::json!({}),
                ),
            }),
            EventTopic::Audit
        );
    }

    #[test]
    fn cursor_palette_is_deterministic_and_within_canonical_tokens() {
        assert_eq!(CursorPalette::color_for("claude-code"), "jade");
        assert_eq!(CursorPalette::color_for("Claude-Code"), "jade");
        assert_eq!(CursorPalette::color_for("codex"), "azure");
        assert_eq!(CursorPalette::color_for("local-user"), "amber");
        assert_eq!(CursorPalette::color_for("human-operator"), "amber");
        assert_eq!(CursorPalette::color_for("swarm-worker-1"), "emerald");
        assert_eq!(CursorPalette::color_for("openclaw"), "violet");

        for label in [
            "custom-agent-alpha",
            "custom-agent-beta",
            "research-bot-99",
            "",
        ] {
            let first = CursorPalette::color_for(label);
            let second = CursorPalette::color_for(label);
            assert_eq!(first, second);
            assert!(CURSOR_COLOR_TOKENS.contains(&first));
        }
    }

    #[tokio::test]
    async fn bus_assigns_monotonic_seq_and_applies_topic_and_hand_filters() {
        let bus = SwarmEventBus::new(32);
        let mut all_stream = bus.subscribe();
        let mut wildcard_stream = bus.subscribe_filtered(EventFilter {
            topics: vec![EventTopic::Cursor],
            hand_ids: vec![HandId::new("*")],
        });
        let mut h2_cursor_stream = bus.subscribe_filtered(EventFilter {
            topics: vec![EventTopic::Cursor],
            hand_ids: vec![HandId::new("h2")],
        });

        assert_eq!(bus.publish(hand_event("h1")), 1);
        assert_eq!(bus.publish(cursor_event("h1", "claude-code")), 2);
        assert_eq!(bus.publish(cursor_event("h2", "codex")), 3);
        assert_eq!(bus.current_seq(), 3);

        let e1 = all_stream.recv().await.unwrap();
        let e2 = all_stream.recv().await.unwrap();
        let e3 = all_stream.recv().await.unwrap();
        assert_eq!((e1.seq, e2.seq, e3.seq), (1, 2, 3));

        let w1 = wildcard_stream.recv().await.unwrap();
        let w2 = wildcard_stream.recv().await.unwrap();
        assert_eq!((w1.seq, w2.seq), (2, 3));

        let filtered = h2_cursor_stream.recv().await.unwrap();
        assert_eq!(filtered.seq, 3);
        assert_eq!(filtered.hand_id(), Some(&HandId::new("h2")));
        assert!(h2_cursor_stream.try_recv().is_err());
    }

    #[tokio::test]
    async fn filtered_stream_recovers_from_lag_and_supports_dynamic_filter_updates() {
        let bus = SwarmEventBus::new(2);
        let mut stream = bus.subscribe();

        for i in 1..=5 {
            bus.publish(hand_event(&format!("h{i}")));
        }

        let next = stream.recv().await.unwrap();
        assert!(stream.lagged_events() >= 1);
        assert!(next.seq >= 4);

        stream.set_filter(EventFilter::for_hand("h9"));
        bus.publish(hand_event("h8"));
        bus.publish(hand_event("h9"));
        let matched = stream.recv().await.unwrap();
        assert_eq!(matched.hand_id(), Some(&HandId::new("h9")));

        assert_eq!("cursor".parse::<EventTopic>().unwrap(), EventTopic::Cursor);
        assert!("unknown".parse::<EventTopic>().is_err());
    }
}
