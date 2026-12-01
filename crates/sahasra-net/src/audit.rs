//! Metadata-only network telemetry and bounded audit log (zero HTTPS MITM payload capture).

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use sahasra_core::{AuditLogLevel, AuditRecord, HandId};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::policy::NetworkDecision;

/// Default bounded capacity for an in-memory [`NetworkAuditLog`] ring buffer.
pub const DEFAULT_AUDIT_CAPACITY: usize = 1024;

/// Default actor identifier used when converting network telemetry into [`AuditRecord`]s.
pub const DEFAULT_AUDIT_ACTOR: &str = "sahasra-net";

/// High-level policy enforcement outcome recorded in a [`NetworkAuditEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkAuditDecision {
    Allow,
    Block,
}

impl NetworkAuditDecision {
    /// Returns the canonical `snake_case` representation (`"allow"` or `"block"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Block => "block",
        }
    }
}

impl fmt::Display for NetworkAuditDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&NetworkDecision> for NetworkAuditDecision {
    fn from(value: &NetworkDecision) -> Self {
        match value {
            NetworkDecision::Allow { .. } => Self::Allow,
            NetworkDecision::Block { .. } => Self::Block,
        }
    }
}

/// Metadata-only network audit event emitted for every connection evaluated by `sahasra-net`.
///
/// Deliberately excludes URL paths, query strings, HTTP headers, cookies, credentials, and
/// TLS payloads to preserve end-to-end TLS integrity and avoid HTTPS MITM interception.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkAuditEvent {
    pub timestamp: DateTime<Utc>,
    pub enclave: String,
    pub method: String,
    pub target_host: String,
    pub target_port: u16,
    pub decision: NetworkAuditDecision,
    pub reason: Option<String>,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub duration_ms: u64,
}

impl NetworkAuditEvent {
    /// Constructs a metadata-only [`NetworkAuditEvent`] stamped with `Utc::now()`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        enclave: impl Into<String>,
        method: impl Into<String>,
        target_host: impl Into<String>,
        target_port: u16,
        decision: NetworkAuditDecision,
        reason: Option<String>,
        bytes_tx: u64,
        bytes_rx: u64,
        duration_ms: u64,
    ) -> Self {
        Self {
            timestamp: Utc::now(),
            enclave: enclave.into(),
            method: method.into(),
            target_host: target_host.into(),
            target_port,
            decision,
            reason,
            bytes_tx,
            bytes_rx,
            duration_ms,
        }
    }

    /// Creates an [`NetworkAuditDecision::Allow`] metadata event.
    #[allow(clippy::too_many_arguments)]
    pub fn allowed(
        enclave: impl Into<String>,
        method: impl Into<String>,
        target_host: impl Into<String>,
        target_port: u16,
        reason: Option<String>,
        bytes_tx: u64,
        bytes_rx: u64,
        duration_ms: u64,
    ) -> Self {
        Self::new(
            enclave,
            method,
            target_host,
            target_port,
            NetworkAuditDecision::Allow,
            reason,
            bytes_tx,
            bytes_rx,
            duration_ms,
        )
    }

    /// Creates a [`NetworkAuditDecision::Block`] metadata event with zero transferred payload bytes.
    pub fn blocked(
        enclave: impl Into<String>,
        method: impl Into<String>,
        target_host: impl Into<String>,
        target_port: u16,
        reason: impl Into<String>,
        duration_ms: u64,
    ) -> Self {
        Self::new(
            enclave,
            method,
            target_host,
            target_port,
            NetworkAuditDecision::Block,
            Some(reason.into()),
            0,
            0,
            duration_ms,
        )
    }

    /// Converts this network telemetry event into a canonical [`sahasra_core::AuditRecord`],
    /// preserving the original event timestamp and metadata-only payload boundary.
    pub fn to_audit_record(
        &self,
        hand_id: Option<HandId>,
        actor: impl Into<String>,
    ) -> AuditRecord {
        let mut record = AuditRecord::new(
            self.enclave.clone(),
            hand_id,
            actor,
            format!("network.{}", self.method.to_ascii_lowercase()),
            self.decision.as_str(),
            serde_json::json!({
                "method": self.method,
                "target_host": self.target_host,
                "target_port": self.target_port,
                "reason": self.reason,
                "bytes_tx": self.bytes_tx,
                "bytes_rx": self.bytes_rx,
                "duration_ms": self.duration_ms,
            }),
        );
        record.timestamp = self.timestamp;
        record
    }
}

/// Bounded in-memory ring buffer and optional live broadcast fan-out for [`NetworkAuditEvent`]s.
pub struct NetworkAuditLog {
    capacity: usize,
    level: AuditLogLevel,
    entries: Mutex<VecDeque<NetworkAuditEvent>>,
    broadcaster: Option<broadcast::Sender<NetworkAuditEvent>>,
}

impl fmt::Debug for NetworkAuditLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkAuditLog")
            .field("capacity", &self.capacity)
            .field("level", &self.level)
            .field("len", &self.len())
            .field("has_broadcaster", &self.broadcaster.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for NetworkAuditLog {
    fn default() -> Self {
        Self::new(DEFAULT_AUDIT_CAPACITY)
    }
}

impl NetworkAuditLog {
    /// Creates a metadata-level [`NetworkAuditLog`] with a bounded in-memory ring buffer.
    pub fn new(capacity: usize) -> Self {
        Self::with_sender(capacity, AuditLogLevel::Metadata, None)
    }

    /// Creates a [`NetworkAuditLog`] configured with the specified [`AuditLogLevel`].
    pub fn with_level(capacity: usize, level: AuditLogLevel) -> Self {
        Self::with_sender(capacity, level, None)
    }

    /// Creates a metadata-level [`NetworkAuditLog`] wired to a fresh `tokio::sync::broadcast` channel.
    pub fn with_broadcast(
        capacity: usize,
        broadcast_capacity: usize,
    ) -> (Self, broadcast::Receiver<NetworkAuditEvent>) {
        let (tx, rx) = broadcast::channel(broadcast_capacity.max(1));
        let log = Self::with_sender(capacity, AuditLogLevel::Metadata, Some(tx));
        (log, rx)
    }

    /// Creates a [`NetworkAuditLog`] with explicit ring capacity, logging level, and optional broadcast sender.
    pub fn with_sender(
        capacity: usize,
        level: AuditLogLevel,
        sender: Option<broadcast::Sender<NetworkAuditEvent>>,
    ) -> Self {
        Self {
            capacity,
            level,
            entries: Mutex::new(VecDeque::with_capacity(capacity.min(4096))),
            broadcaster: sender,
        }
    }

    /// Returns the configured [`AuditLogLevel`].
    pub const fn level(&self) -> AuditLogLevel {
        self.level
    }

    /// Returns the maximum number of events retained in the in-memory ring buffer.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Subscribes to live [`NetworkAuditEvent`] broadcasts if a broadcast channel is configured.
    pub fn subscribe(&self) -> Option<broadcast::Receiver<NetworkAuditEvent>> {
        self.broadcaster.as_ref().map(broadcast::Sender::subscribe)
    }

    /// Records a [`NetworkAuditEvent`] into the bounded ring buffer and emits it to subscribers.
    ///
    /// When [`AuditLogLevel::Off`] is configured, the event is silently ignored.
    pub fn record(&self, event: NetworkAuditEvent) {
        if self.level == AuditLogLevel::Off {
            return;
        }

        if self.capacity > 0 {
            let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            while guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(event.clone());
        }

        if let Some(tx) = &self.broadcaster {
            let _ = tx.send(event);
        }
    }

    /// Returns a chronological snapshot (oldest to newest) of all retained events.
    pub fn entries(&self) -> Vec<NetworkAuditEvent> {
        let guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.iter().cloned().collect()
    }

    /// Returns up to `limit` most recent events in chronological order.
    pub fn recent(&self, limit: usize) -> Vec<NetworkAuditEvent> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = guard.len().saturating_sub(limit);
        guard.iter().skip(skip).cloned().collect()
    }

    /// Returns the current number of events retained in the ring buffer.
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns `true` if no events are currently stored in the ring buffer.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clears all events currently retained in the ring buffer.
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Converts all retained events into canonical [`sahasra_core::AuditRecord`] entries.
    pub fn to_audit_records(&self, hand_id: Option<&HandId>, actor: &str) -> Vec<AuditRecord> {
        self.entries()
            .iter()
            .map(|event| event.to_audit_record(hand_id.cloned(), actor))
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_entries_and_converts_to_audit_records() {
        let log = NetworkAuditLog::new(2);
        assert!(log.is_empty());

        log.record(NetworkAuditEvent::allowed(
            "work",
            "CONNECT",
            "first.example.com",
            443,
            Some("direct".to_owned()),
            128,
            512,
            15,
        ));
        log.record(NetworkAuditEvent::blocked(
            "work",
            "GET",
            "blocked.example.com",
            80,
            "deny_domains:blocked.example.com",
            1,
        ));
        log.record(NetworkAuditEvent::allowed(
            "work",
            "CONNECT",
            "third.example.com",
            443,
            Some("proxy".to_owned()),
            64,
            256,
            22,
        ));

        assert_eq!(log.len(), 2);
        let all = log.entries();
        assert_eq!(all[0].target_host, "blocked.example.com");
        assert_eq!(all[0].decision, NetworkAuditDecision::Block);
        assert_eq!(all[1].target_host, "third.example.com");
        assert_eq!(all[1].decision, NetworkAuditDecision::Allow);

        let latest = log.recent(1);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].target_host, "third.example.com");

        let hand_id = HandId::new("h7");
        let records = log.to_audit_records(Some(&hand_id), DEFAULT_AUDIT_ACTOR);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].enclave, "work");
        assert_eq!(records[0].hand_id, Some(hand_id.clone()));
        assert_eq!(records[0].action, "network.get");
        assert_eq!(records[0].outcome, "block");
        assert_eq!(records[0].timestamp, all[0].timestamp);
        assert_eq!(records[1].action, "network.connect");
        assert_eq!(records[1].outcome, "allow");
        assert_eq!(records[1].metadata["bytes_tx"], 64);
        assert_eq!(records[1].metadata["bytes_rx"], 256);
        assert_eq!(records[1].metadata["duration_ms"], 22);
    }

    #[test]
    fn broadcast_fanout_and_off_level_behavior() {
        let (log, mut rx) = NetworkAuditLog::with_broadcast(8, 8);
        let mut rx2 = log.subscribe().unwrap();

        let event = NetworkAuditEvent::blocked(
            "strict",
            "CONNECT",
            "denied.internal",
            443,
            "fail-closed",
            2,
        );
        log.record(event.clone());

        assert_eq!(rx.try_recv().unwrap(), event);
        assert_eq!(rx2.try_recv().unwrap(), event);

        // AuditLogLevel::Off discards events without storing or broadcasting
        let (tx_off, mut rx_off) = broadcast::channel(4);
        let off_log = NetworkAuditLog::with_sender(8, AuditLogLevel::Off, Some(tx_off));
        off_log.record(event);
        assert!(off_log.is_empty());
        assert!(rx_off.try_recv().is_err());
    }
}
