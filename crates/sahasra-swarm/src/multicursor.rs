//! Multi-Cursor semantic action broadcast bus with per-hand variable templating,
//! per-follower pause/takeover opt-out, and Enclave safety policy enforcement.

use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use sahasra_core::{AuditRecord, DaemonEvent, EnclaveConfig, EnclavePolicyMode, HandId};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::error::{SwarmError, SwarmResult};
use crate::template::{TemplateRenderer, VariableContext};

/// Default broadcast channel capacity for a Multi-Cursor sync group.
pub const DEFAULT_SYNC_CHANNEL_CAPACITY: usize = 128;

const fn default_channel_capacity() -> usize {
    DEFAULT_SYNC_CHANNEL_CAPACITY
}

/// Semantic locator describing the target UI element for a broadcast action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SemanticTarget {
    /// Accessibility role (e.g. `"button"`, `"textbox"`).
    pub role: Option<String>,
    /// Accessible name or label (e.g. `"Sign in"`, `"Email"`).
    pub name: Option<String>,
    /// Compact snapshot element handle (e.g. `"@h1:e4"`).
    pub handle: Option<String>,
    /// Fallback CSS / DOM selector.
    pub selector: Option<String>,
}

impl SemanticTarget {
    /// Builds a semantic target matched by accessibility role and name.
    pub fn by_role_name(role: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            role: Some(role.into()),
            name: Some(name.into()),
            handle: None,
            selector: None,
        }
    }

    /// Builds a semantic target matched by snapshot handle.
    pub fn by_handle(handle: impl Into<String>) -> Self {
        Self {
            role: None,
            name: None,
            handle: Some(handle.into()),
            selector: None,
        }
    }

    /// Builds a semantic target matched by selector.
    pub fn by_selector(selector: impl Into<String>) -> Self {
        Self {
            role: None,
            name: None,
            handle: None,
            selector: Some(selector.into()),
        }
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(role) = &self.role {
            parts.push(format!("role={role}"));
        }
        if let Some(name) = &self.name {
            parts.push(format!("name={name:?}"));
        }
        if let Some(handle) = &self.handle {
            parts.push(format!("handle={handle}"));
        }
        if let Some(selector) = &self.selector {
            parts.push(format!("selector={selector:?}"));
        }
        if parts.is_empty() {
            "<unspecified>".to_owned()
        } else {
            parts.join(" ")
        }
    }
}

/// Semantic leader action fanned out across active followers in a sync group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticAction {
    /// Click a semantically located UI element.
    Click { target: SemanticTarget },
    /// Type templated text (e.g. `{{email}}`, `{{totp}}`) into a target field.
    Type {
        target: SemanticTarget,
        text_template: String,
        #[serde(default)]
        submit: bool,
    },
    /// Navigate to a templated URL.
    Navigate { url_template: String },
    /// Scroll the viewport or a specific target element.
    Scroll {
        delta_x: i32,
        delta_y: i32,
        #[serde(default)]
        target: Option<SemanticTarget>,
    },
    /// Dispatch a keyboard key press.
    Key { key: String },
}

/// Follower-specific rendered action paired with a leak-free redacted summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedFollowerAction {
    /// Action with per-follower template placeholders resolved for execution.
    pub action: SemanticAction,
    /// Safe summary suitable for logs, receipts, and audit events (never contains secrets).
    pub redacted_summary: String,
}

/// Single follower dispatch message published over a sync group's broadcast channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiCursorDispatch {
    /// Monotonically increasing broadcast sequence number within the sync group.
    pub seq: u64,
    /// Sync group identifier.
    pub group_id: String,
    /// Leader hand originating the broadcast.
    pub leader: HandId,
    /// Target follower hand receiving this dispatch.
    pub follower: HandId,
    /// Resolved action and redacted summary for `follower`.
    pub resolved: ResolvedFollowerAction,
    /// Deterministic jitter delay in milliseconds within the group's configured window.
    pub jitter_ms: u64,
    /// UTC timestamp when the broadcast was issued.
    pub timestamp: DateTime<Utc>,
}

/// Participation state of an individual follower hand within a sync group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowerState {
    /// Actively receives broadcast actions.
    Active,
    /// Temporarily opted out of broadcasts until resumed.
    Paused,
    /// Opted out due to human takeover until resumed.
    Takeover,
}

/// Per-follower delivery outcome recorded inside a [`BroadcastReceipt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowerDeliveryStatus {
    /// Dispatch was rendered and published to at least one active subscriber.
    Delivered,
    /// Follower was skipped because its state is [`FollowerState::Paused`].
    SkippedPaused,
    /// Follower was skipped because its state is [`FollowerState::Takeover`].
    SkippedTakeover,
    /// Follower's template failed to render (other followers were unaffected).
    TemplateError,
    /// Dispatch was rendered cleanly, but no broadcast channel receivers were subscribed.
    NoSubscribers,
}

/// Structured delivery receipt for one follower hand in a broadcast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowerReceipt {
    /// Follower hand identifier.
    pub hand_id: HandId,
    /// Delivery status for this follower.
    pub status: FollowerDeliveryStatus,
    /// Leak-free redacted summary of the rendered action, if rendering succeeded.
    pub redacted_summary: Option<String>,
    /// Redacted error detail, if template rendering failed.
    pub error: Option<String>,
}

/// Aggregated receipt returned by [`MultiCursorBus::broadcast_action`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastReceipt {
    /// Broadcast sequence number within the group.
    pub seq: u64,
    /// Sync group identifier.
    pub group_id: String,
    /// Leader hand identifier.
    pub leader: HandId,
    /// Total number of registered followers evaluated in this broadcast.
    pub total_followers: usize,
    /// Number of followers with [`FollowerDeliveryStatus::Delivered`].
    pub delivered: usize,
    /// Number of followers skipped (`SkippedPaused` or `SkippedTakeover`).
    pub skipped: usize,
    /// Number of followers that failed template rendering (`TemplateError`).
    pub failed: usize,
    /// Per-follower receipts in deterministic sorted [`HandId`] order.
    pub followers: Vec<FollowerReceipt>,
    /// UTC timestamp when the broadcast was issued.
    pub timestamp: DateTime<Utc>,
}

/// Configuration for creating a Multi-Cursor sync group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncGroupConfig {
    /// Unique identifier for the sync group.
    pub group_id: String,
    /// Leader hand whose actions fan out to followers.
    pub leader: HandId,
    /// Minimum deterministic jitter delay in milliseconds.
    #[serde(default)]
    pub jitter_min_ms: u64,
    /// Maximum deterministic jitter delay in milliseconds.
    #[serde(default)]
    pub jitter_max_ms: u64,
    /// Broadcast channel capacity (defaults to `128`).
    #[serde(default = "default_channel_capacity")]
    pub channel_capacity: usize,
}

impl SyncGroupConfig {
    /// Creates a [`SyncGroupConfig`] with zero jitter and default channel capacity (`128`).
    pub fn new(group_id: impl Into<String>, leader: HandId) -> Self {
        Self {
            group_id: group_id.into(),
            leader,
            jitter_min_ms: 0,
            jitter_max_ms: 0,
            channel_capacity: default_channel_capacity(),
        }
    }

    /// Configures the inclusive deterministic jitter window in milliseconds.
    pub const fn with_jitter(mut self, min_ms: u64, max_ms: u64) -> Self {
        self.jitter_min_ms = min_ms;
        self.jitter_max_ms = max_ms;
        self
    }

    /// Configures the broadcast channel capacity.
    pub const fn with_channel_capacity(mut self, channel_capacity: usize) -> Self {
        self.channel_capacity = channel_capacity;
        self
    }
}

/// Validates that `enclave` permits Multi-Cursor synchronization under its security policy.
pub fn validate_enclave_multi_cursor_policy(enclave: &EnclaveConfig) -> SwarmResult<()> {
    if enclave.policy.mode == EnclavePolicyMode::HumanOnly {
        return Err(SwarmError::MultiCursorPolicyDenied {
            enclave: enclave.enclave.name.clone(),
            reason:
                "enclave policy mode is `human_only`, which strictly forbids multi-cursor broadcast"
                    .to_owned(),
        });
    }
    if !enclave.policy.allow_multi_cursor {
        return Err(SwarmError::MultiCursorPolicyDenied {
            enclave: enclave.enclave.name.clone(),
            reason: "enclave has `policy.allow_multi_cursor = false`".to_owned(),
        });
    }
    if enclave.network.strict_isolation && !enclave.policy.allow_multi_cursor_under_strict_isolation
    {
        return Err(SwarmError::MultiCursorPolicyDenied {
            enclave: enclave.enclave.name.clone(),
            reason: "enclave has `network.strict_isolation = true` without `policy.allow_multi_cursor_under_strict_isolation = true`"
                .to_owned(),
        });
    }
    Ok(())
}

#[derive(Debug)]
struct FollowerEntry {
    state: FollowerState,
    vars: VariableContext,
}

#[derive(Debug)]
struct SyncGroupRecord {
    config: SyncGroupConfig,
    next_seq: AtomicU64,
    followers: DashMap<HandId, FollowerEntry>,
    tx: broadcast::Sender<MultiCursorDispatch>,
}

struct FollowerSnapshot {
    hand_id: HandId,
    state: FollowerState,
    vars: VariableContext,
}

struct BroadcastMeta<'a> {
    group_id: &'a str,
    seq: u64,
    leader: HandId,
    jitter_min_ms: u64,
    jitter_max_ms: u64,
    tx: broadcast::Sender<MultiCursorDispatch>,
    timestamp: DateTime<Utc>,
}

/// Concurrent Multi-Cursor broadcast bus managing sync groups, follower opt-out states,
/// per-hand variable substitution, and redacted audit event emission.
#[derive(Debug)]
pub struct MultiCursorBus {
    groups: DashMap<String, SyncGroupRecord>,
    renderer: TemplateRenderer,
    daemon_event_tx: Option<broadcast::Sender<DaemonEvent>>,
}

impl Default for MultiCursorBus {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiCursorBus {
    /// Creates a new [`MultiCursorBus`] without an attached daemon event bus.
    pub fn new() -> Self {
        Self {
            groups: DashMap::new(),
            renderer: TemplateRenderer::new(),
            daemon_event_tx: None,
        }
    }

    /// Creates a new [`MultiCursorBus`] that emits redacted [`DaemonEvent::AuditLogged`] records.
    pub fn with_daemon_events(daemon_event_tx: broadcast::Sender<DaemonEvent>) -> Self {
        Self {
            groups: DashMap::new(),
            renderer: TemplateRenderer::new(),
            daemon_event_tx: Some(daemon_event_tx),
        }
    }

    /// Validates whether `enclave` permits Multi-Cursor participation.
    pub fn validate_enclave_multi_cursor_policy(enclave: &EnclaveConfig) -> SwarmResult<()> {
        validate_enclave_multi_cursor_policy(enclave)
    }

    /// Registers a new sync group and returns its `group_id`.
    pub fn create_group(&self, config: SyncGroupConfig) -> SwarmResult<String> {
        if config.group_id.trim().is_empty() {
            return Err(SwarmError::InvalidConfig(
                "sync group_id must not be empty".to_owned(),
            ));
        }
        if config.leader.as_str().trim().is_empty() {
            return Err(SwarmError::InvalidConfig(
                "sync group leader hand_id must not be empty".to_owned(),
            ));
        }
        if config.jitter_min_ms > config.jitter_max_ms {
            return Err(SwarmError::InvalidConfig(format!(
                "jitter_min_ms ({}) cannot exceed jitter_max_ms ({})",
                config.jitter_min_ms, config.jitter_max_ms
            )));
        }
        if config.channel_capacity == 0 {
            return Err(SwarmError::InvalidConfig(
                "sync group channel_capacity must be at least 1".to_owned(),
            ));
        }

        let group_id = config.group_id.clone();
        match self.groups.entry(group_id.clone()) {
            Entry::Occupied(_) => Err(SwarmError::InvalidConfig(format!(
                "multi-cursor sync group `{group_id}` already exists"
            ))),
            Entry::Vacant(slot) => {
                let (tx, _rx) = broadcast::channel(config.channel_capacity);
                slot.insert(SyncGroupRecord {
                    config,
                    next_seq: AtomicU64::new(0),
                    followers: DashMap::new(),
                    tx,
                });
                Ok(group_id)
            }
        }
    }

    /// Removes a sync group by identifier.
    pub fn remove_group(&self, group_id: &str) -> SwarmResult<()> {
        self.groups
            .remove(group_id)
            .map(|_| ())
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))
    }

    /// Lists all active sync group identifiers in deterministic lexicographical order.
    pub fn list_groups(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .groups
            .iter()
            .map(|entry| entry.key().clone())
            .collect();
        ids.sort();
        ids
    }

    /// Registers a follower hand in `group_id` with its per-hand [`VariableContext`].
    ///
    /// Enforces [`Self::validate_enclave_multi_cursor_policy`] when `enclave` is provided and
    /// rejects adding the group's leader as its own follower.
    pub fn add_follower(
        &self,
        group_id: &str,
        hand_id: HandId,
        enclave: Option<&EnclaveConfig>,
        vars: VariableContext,
    ) -> SwarmResult<()> {
        if hand_id.as_str().trim().is_empty() {
            return Err(SwarmError::InvalidConfig(
                "follower hand_id must not be empty".to_owned(),
            ));
        }

        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;

        if hand_id == group.config.leader {
            return Err(SwarmError::InvalidConfig(format!(
                "hand `{hand_id}` is the leader of sync group `{group_id}` and cannot be added as a follower"
            )));
        }

        if let Some(enclave_cfg) = enclave {
            Self::validate_enclave_multi_cursor_policy(enclave_cfg)?;
        }

        group.followers.insert(
            hand_id,
            FollowerEntry {
                state: FollowerState::Active,
                vars,
            },
        );
        Ok(())
    }

    /// Unregisters a follower hand from `group_id`.
    pub fn remove_follower(&self, group_id: &str, hand_id: &HandId) -> SwarmResult<()> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        group
            .followers
            .remove(hand_id)
            .map(|_| ())
            .ok_or_else(|| SwarmError::SyncHandNotFound {
                group_id: group_id.to_owned(),
                hand_id: hand_id.clone(),
            })
    }

    /// Replaces the variable bindings for a registered follower hand.
    pub fn update_follower_vars(
        &self,
        group_id: &str,
        hand_id: &HandId,
        vars: VariableContext,
    ) -> SwarmResult<()> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        let mut entry =
            group
                .followers
                .get_mut(hand_id)
                .ok_or_else(|| SwarmError::SyncHandNotFound {
                    group_id: group_id.to_owned(),
                    hand_id: hand_id.clone(),
                })?;
        entry.vars = vars;
        Ok(())
    }

    /// Marks a follower hand as [`FollowerState::Paused`] so broadcasts skip it without affecting others.
    pub fn pause_follower(&self, group_id: &str, hand_id: &HandId) -> SwarmResult<()> {
        self.set_follower_state(group_id, hand_id, FollowerState::Paused)
    }

    /// Marks a follower hand as [`FollowerState::Takeover`] during human intervention.
    pub fn enter_takeover(&self, group_id: &str, hand_id: &HandId) -> SwarmResult<()> {
        self.set_follower_state(group_id, hand_id, FollowerState::Takeover)
    }

    /// Restores a paused or takeover follower hand back to [`FollowerState::Active`].
    pub fn resume_follower(&self, group_id: &str, hand_id: &HandId) -> SwarmResult<()> {
        self.set_follower_state(group_id, hand_id, FollowerState::Active)
    }

    /// Queries the current [`FollowerState`] of a follower hand.
    pub fn follower_state(&self, group_id: &str, hand_id: &HandId) -> SwarmResult<FollowerState> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        let entry = group
            .followers
            .get(hand_id)
            .ok_or_else(|| SwarmError::SyncHandNotFound {
                group_id: group_id.to_owned(),
                hand_id: hand_id.clone(),
            })?;
        Ok(entry.state)
    }

    /// Subscribes to the broadcast dispatch stream for `group_id`.
    pub fn subscribe_group(
        &self,
        group_id: &str,
    ) -> SwarmResult<broadcast::Receiver<MultiCursorDispatch>> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        Ok(group.tx.subscribe())
    }

    /// Broadcasts `action` from the group's leader to all followers in deterministic sorted [`HandId`] order.
    pub fn broadcast_action(
        &self,
        group_id: &str,
        action: &SemanticAction,
    ) -> SwarmResult<BroadcastReceipt> {
        let (meta, mut followers) = self.snapshot_group_for_broadcast(group_id)?;
        followers.sort_by(|a, b| a.hand_id.cmp(&b.hand_id));

        let total_followers = followers.len();
        let mut delivered = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut follower_receipts = Vec::with_capacity(total_followers);

        for follower in followers {
            let entry_receipt = match follower.state {
                FollowerState::Paused => {
                    skipped += 1;
                    FollowerReceipt {
                        hand_id: follower.hand_id,
                        status: FollowerDeliveryStatus::SkippedPaused,
                        redacted_summary: None,
                        error: None,
                    }
                }
                FollowerState::Takeover => {
                    skipped += 1;
                    FollowerReceipt {
                        hand_id: follower.hand_id,
                        status: FollowerDeliveryStatus::SkippedTakeover,
                        redacted_summary: None,
                        error: None,
                    }
                }
                FollowerState::Active => {
                    let rec = self.dispatch_active_follower(
                        &meta,
                        follower.hand_id,
                        &follower.vars,
                        action,
                    );
                    match rec.status {
                        FollowerDeliveryStatus::Delivered => delivered += 1,
                        FollowerDeliveryStatus::TemplateError => failed += 1,
                        FollowerDeliveryStatus::SkippedPaused
                        | FollowerDeliveryStatus::SkippedTakeover
                        | FollowerDeliveryStatus::NoSubscribers => {}
                    }
                    rec
                }
            };
            follower_receipts.push(entry_receipt);
        }

        let receipt = BroadcastReceipt {
            seq: meta.seq,
            group_id: group_id.to_owned(),
            leader: meta.leader,
            total_followers,
            delivered,
            skipped,
            failed,
            followers: follower_receipts,
            timestamp: meta.timestamp,
        };

        self.emit_audit_event(&receipt);
        Ok(receipt)
    }

    fn snapshot_group_for_broadcast<'a>(
        &self,
        group_id: &'a str,
    ) -> SwarmResult<(BroadcastMeta<'a>, Vec<FollowerSnapshot>)> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        let seq = group.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let leader = group.config.leader.clone();
        let jitter_min_ms = group.config.jitter_min_ms;
        let jitter_max_ms = group.config.jitter_max_ms;
        let tx = group.tx.clone();
        let followers = group
            .followers
            .iter()
            .map(|entry| FollowerSnapshot {
                hand_id: entry.key().clone(),
                state: entry.value().state,
                vars: entry.value().vars.clone(),
            })
            .collect();
        let meta = BroadcastMeta {
            group_id,
            seq,
            leader,
            jitter_min_ms,
            jitter_max_ms,
            tx,
            timestamp: Utc::now(),
        };
        Ok((meta, followers))
    }

    fn dispatch_active_follower(
        &self,
        meta: &BroadcastMeta<'_>,
        hand_id: HandId,
        vars: &VariableContext,
        action: &SemanticAction,
    ) -> FollowerReceipt {
        match self.resolve_action(action, vars) {
            Ok(resolved) => {
                let jitter_ms = compute_deterministic_jitter(
                    meta.group_id,
                    meta.seq,
                    &hand_id,
                    meta.jitter_min_ms,
                    meta.jitter_max_ms,
                );
                let redacted_summary = resolved.redacted_summary.clone();
                let dispatch = MultiCursorDispatch {
                    seq: meta.seq,
                    group_id: meta.group_id.to_owned(),
                    leader: meta.leader.clone(),
                    follower: hand_id.clone(),
                    resolved,
                    jitter_ms,
                    timestamp: meta.timestamp,
                };

                let status = if meta.tx.send(dispatch).is_ok() {
                    FollowerDeliveryStatus::Delivered
                } else {
                    FollowerDeliveryStatus::NoSubscribers
                };

                tracing::debug!(
                    group_id = meta.group_id,
                    seq = meta.seq,
                    follower = %hand_id,
                    jitter_ms,
                    summary = %redacted_summary,
                    ?status,
                    "processed multi-cursor follower action"
                );

                FollowerReceipt {
                    hand_id,
                    status,
                    redacted_summary: Some(redacted_summary),
                    error: None,
                }
            }
            Err(err) => {
                let redacted_error = TemplateRenderer::redact_text(&err.to_string(), vars);
                tracing::warn!(
                    group_id = meta.group_id,
                    seq = meta.seq,
                    follower = %hand_id,
                    error = %redacted_error,
                    "multi-cursor template rendering failed for follower"
                );
                FollowerReceipt {
                    hand_id,
                    status: FollowerDeliveryStatus::TemplateError,
                    redacted_summary: None,
                    error: Some(redacted_error),
                }
            }
        }
    }

    fn set_follower_state(
        &self,
        group_id: &str,
        hand_id: &HandId,
        state: FollowerState,
    ) -> SwarmResult<()> {
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| SwarmError::SyncGroupNotFound(group_id.to_owned()))?;
        let mut entry =
            group
                .followers
                .get_mut(hand_id)
                .ok_or_else(|| SwarmError::SyncHandNotFound {
                    group_id: group_id.to_owned(),
                    hand_id: hand_id.clone(),
                })?;
        entry.state = state;
        Ok(())
    }

    fn resolve_action(
        &self,
        action: &SemanticAction,
        vars: &VariableContext,
    ) -> SwarmResult<ResolvedFollowerAction> {
        match action {
            SemanticAction::Click { target } => Ok(ResolvedFollowerAction {
                action: SemanticAction::Click {
                    target: target.clone(),
                },
                redacted_summary: format!("click({})", target.describe()),
            }),
            SemanticAction::Type {
                target,
                text_template,
                submit,
            } => {
                let rendered = self.renderer.render(text_template, vars)?;
                let redacted_summary = format!(
                    "type({}, text={:?}, submit={submit})",
                    target.describe(),
                    rendered.redacted()
                );
                Ok(ResolvedFollowerAction {
                    action: SemanticAction::Type {
                        target: target.clone(),
                        text_template: rendered.resolved,
                        submit: *submit,
                    },
                    redacted_summary,
                })
            }
            SemanticAction::Navigate { url_template } => {
                let rendered = self.renderer.render(url_template, vars)?;
                let redacted_summary = format!("navigate({})", rendered.redacted());
                Ok(ResolvedFollowerAction {
                    action: SemanticAction::Navigate {
                        url_template: rendered.resolved,
                    },
                    redacted_summary,
                })
            }
            SemanticAction::Scroll {
                delta_x,
                delta_y,
                target,
            } => {
                let redacted_summary = match target {
                    Some(t) => format!("scroll({}, dx={delta_x}, dy={delta_y})", t.describe()),
                    None => format!("scroll(dx={delta_x}, dy={delta_y})"),
                };
                Ok(ResolvedFollowerAction {
                    action: SemanticAction::Scroll {
                        delta_x: *delta_x,
                        delta_y: *delta_y,
                        target: target.clone(),
                    },
                    redacted_summary,
                })
            }
            SemanticAction::Key { key } => Ok(ResolvedFollowerAction {
                action: SemanticAction::Key { key: key.clone() },
                redacted_summary: format!("key({key})"),
            }),
        }
    }

    fn emit_audit_event(&self, receipt: &BroadcastReceipt) {
        let Some(event_tx) = &self.daemon_event_tx else {
            return;
        };
        let outcome = if receipt.failed == 0 {
            "ok"
        } else if receipt.delivered > 0 {
            "partial_failure"
        } else {
            "failed"
        };
        let metadata = serde_json::json!({
            "group_id": receipt.group_id,
            "seq": receipt.seq,
            "leader": receipt.leader,
            "total_followers": receipt.total_followers,
            "delivered": receipt.delivered,
            "skipped": receipt.skipped,
            "failed": receipt.failed,
            "followers": receipt.followers,
        });
        let record = AuditRecord::new(
            receipt.group_id.clone(),
            Some(receipt.leader.clone()),
            "multi-cursor-bus",
            "multicursor.broadcast",
            outcome,
            metadata,
        );
        let _ = event_tx.send(DaemonEvent::AuditLogged { record });
    }
}

fn compute_deterministic_jitter(
    group_id: &str,
    seq: u64,
    hand_id: &HandId,
    min_ms: u64,
    max_ms: u64,
) -> u64 {
    if max_ms <= min_ms {
        return min_ms;
    }

    // 64-bit FNV-1a hash for deterministic cross-platform jitter within [min_ms, max_ms].
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in group_id
        .as_bytes()
        .iter()
        .copied()
        .chain(seq.to_le_bytes())
        .chain(hand_id.as_str().as_bytes().iter().copied())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }

    let span = max_ms - min_ms;
    span.checked_add(1)
        .map_or(min_ms.wrapping_add(hash), |range| min_ms + (hash % range))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::REDACTED_PLACEHOLDER;

    fn allowed_enclave(name: &str) -> EnclaveConfig {
        let mut cfg = EnclaveConfig::default_for(name);
        cfg.policy.allow_multi_cursor = true;
        cfg
    }

    #[test]
    fn enclave_policy_validation_rules() {
        let mut human_only = EnclaveConfig::default_for("personal-bank");
        human_only.policy.mode = EnclavePolicyMode::HumanOnly;
        human_only.policy.allow_multi_cursor = true;
        assert!(matches!(
            MultiCursorBus::validate_enclave_multi_cursor_policy(&human_only),
            Err(SwarmError::MultiCursorPolicyDenied { .. })
        ));

        let default_blocked = EnclaveConfig::default_for("default-qa");
        assert!(matches!(
            MultiCursorBus::validate_enclave_multi_cursor_policy(&default_blocked),
            Err(SwarmError::MultiCursorPolicyDenied { .. })
        ));

        let mut strict_without_override = allowed_enclave("strict-prod");
        strict_without_override.network.strict_isolation = true;
        assert!(matches!(
            MultiCursorBus::validate_enclave_multi_cursor_policy(&strict_without_override),
            Err(SwarmError::MultiCursorPolicyDenied { .. })
        ));

        let mut strict_with_override = strict_without_override;
        strict_with_override
            .policy
            .allow_multi_cursor_under_strict_isolation = true;
        assert!(
            MultiCursorBus::validate_enclave_multi_cursor_policy(&strict_with_override).is_ok()
        );
    }

    #[test]
    fn group_validation_and_leader_self_follower_rejection() -> SwarmResult<()> {
        let bus = MultiCursorBus::new();

        assert!(matches!(
            bus.create_group(SyncGroupConfig::new("", HandId::new("h0"))),
            Err(SwarmError::InvalidConfig(_))
        ));
        assert!(matches!(
            bus.create_group(SyncGroupConfig::new("g1", HandId::new("h0")).with_jitter(50, 10)),
            Err(SwarmError::InvalidConfig(_))
        ));
        assert!(matches!(
            bus.create_group(
                SyncGroupConfig::new("g1", HandId::new("h0")).with_channel_capacity(0)
            ),
            Err(SwarmError::InvalidConfig(_))
        ));

        let id = bus.create_group(SyncGroupConfig::new("g1", HandId::new("h0")))?;
        assert_eq!(id, "g1");
        assert_eq!(bus.list_groups(), ["g1"]);

        // Duplicate group rejected
        assert!(matches!(
            bus.create_group(SyncGroupConfig::new("g1", HandId::new("h0"))),
            Err(SwarmError::InvalidConfig(_))
        ));

        // Leader cannot be added as follower
        assert!(matches!(
            bus.add_follower("g1", HandId::new("h0"), None, VariableContext::new()),
            Err(SwarmError::InvalidConfig(_))
        ));

        // Missing follower removal fails with SyncHandNotFound
        assert!(matches!(
            bus.remove_follower("g1", &HandId::new("h9")),
            Err(SwarmError::SyncHandNotFound { .. })
        ));

        bus.remove_group("g1")?;
        assert!(bus.list_groups().is_empty());
        assert!(matches!(
            bus.remove_group("g1"),
            Err(SwarmError::SyncGroupNotFound(_))
        ));
        Ok(())
    }

    #[test]
    fn broadcast_fans_out_in_sorted_order_and_redacts_receipts_and_audit()
    -> Result<(), Box<dyn std::error::Error>> {
        let (event_tx, mut event_rx) = broadcast::channel(32);
        let bus = MultiCursorBus::with_daemon_events(event_tx);
        let enclave = allowed_enclave("qa-sync");

        bus.create_group(
            SyncGroupConfig::new("login-sync", HandId::new("h0")).with_jitter(15, 45),
        )?;
        bus.add_follower(
            "login-sync",
            HandId::new("h2"),
            Some(&enclave),
            VariableContext::new()
                .with_email("b@example.com")
                .with_totp("222222"),
        )?;
        bus.add_follower(
            "login-sync",
            HandId::new("h1"),
            Some(&enclave),
            VariableContext::new()
                .with_email("a@example.com")
                .with_totp("111111"),
        )?;

        let mut rx = bus.subscribe_group("login-sync")?;
        let action = SemanticAction::Type {
            target: SemanticTarget::by_role_name("textbox", "OTP"),
            text_template: "{{email}}:{{totp}}".to_owned(),
            submit: true,
        };

        let receipt = bus.broadcast_action("login-sync", &action)?;
        assert_eq!(receipt.seq, 1);
        assert_eq!(receipt.total_followers, 2);
        assert_eq!(receipt.delivered, 2);
        assert_eq!(receipt.skipped, 0);
        assert_eq!(receipt.failed, 0);

        let order: Vec<&str> = receipt
            .followers
            .iter()
            .map(|f| f.hand_id.as_str())
            .collect();
        assert_eq!(order, ["h1", "h2"]);

        let receipt_json = serde_json::to_string(&receipt)?;
        assert!(!receipt_json.contains("111111"));
        assert!(!receipt_json.contains("222222"));
        assert!(receipt_json.contains(REDACTED_PLACEHOLDER));

        let d1 = rx.try_recv()?;
        let d2 = rx.try_recv()?;
        assert_eq!(d1.follower, HandId::new("h1"));
        assert_eq!(d2.follower, HandId::new("h2"));
        assert!((15..=45).contains(&d1.jitter_ms));
        assert!((15..=45).contains(&d2.jitter_ms));
        assert!(!d1.resolved.redacted_summary.contains("111111"));
        let SemanticAction::Type { text_template, .. } = d1.resolved.action else {
            panic!("expected SemanticAction::Type");
        };
        assert_eq!(text_template, "a@example.com:111111");

        let DaemonEvent::AuditLogged { record } = event_rx.try_recv()? else {
            panic!("expected DaemonEvent::AuditLogged");
        };
        let audit_json = serde_json::to_string(&record)?;
        assert!(!audit_json.contains("111111"));
        assert!(!audit_json.contains("222222"));
        assert!(audit_json.contains(REDACTED_PLACEHOLDER));
        Ok(())
    }

    #[test]
    fn follower_pause_takeover_template_error_and_resume_isolation()
    -> Result<(), Box<dyn std::error::Error>> {
        let bus = MultiCursorBus::new();
        bus.create_group(SyncGroupConfig::new("g-optout", HandId::new("h0")))?;
        bus.add_follower(
            "g-optout",
            HandId::new("h1"),
            None,
            VariableContext::new().with_plain("tenant", "alpha"),
        )?;
        bus.add_follower(
            "g-optout",
            HandId::new("h2"),
            None,
            VariableContext::new().with_plain("tenant", "beta"),
        )?;
        bus.add_follower(
            "g-optout",
            HandId::new("h3"),
            None,
            VariableContext::new().with_plain("tenant", "gamma"),
        )?;
        bus.add_follower("g-optout", HandId::new("h4"), None, VariableContext::new())?;

        bus.pause_follower("g-optout", &HandId::new("h2"))?;
        bus.enter_takeover("g-optout", &HandId::new("h3"))?;
        assert_eq!(
            bus.follower_state("g-optout", &HandId::new("h2"))?,
            FollowerState::Paused
        );
        assert_eq!(
            bus.follower_state("g-optout", &HandId::new("h3"))?,
            FollowerState::Takeover
        );

        let _rx = bus.subscribe_group("g-optout")?;
        let nav = SemanticAction::Navigate {
            url_template: "https://{{tenant}}.example.com/dashboard".to_owned(),
        };
        let r1 = bus.broadcast_action("g-optout", &nav)?;
        assert_eq!(r1.delivered, 1);
        assert_eq!(r1.skipped, 2);
        assert_eq!(r1.failed, 1);
        assert_eq!(r1.followers[0].status, FollowerDeliveryStatus::Delivered);
        assert_eq!(
            r1.followers[1].status,
            FollowerDeliveryStatus::SkippedPaused
        );
        assert_eq!(
            r1.followers[2].status,
            FollowerDeliveryStatus::SkippedTakeover
        );
        assert_eq!(
            r1.followers[3].status,
            FollowerDeliveryStatus::TemplateError
        );

        bus.resume_follower("g-optout", &HandId::new("h2"))?;
        bus.update_follower_vars(
            "g-optout",
            &HandId::new("h4"),
            VariableContext::new().with_plain("tenant", "delta"),
        )?;
        bus.remove_follower("g-optout", &HandId::new("h3"))?;

        let r2 = bus.broadcast_action("g-optout", &nav)?;
        assert_eq!(r2.total_followers, 3);
        assert_eq!(r2.delivered, 3);
        assert_eq!(r2.skipped, 0);
        assert_eq!(r2.failed, 0);
        Ok(())
    }

    #[test]
    fn broadcast_without_subscribers_reports_no_subscribers() -> SwarmResult<()> {
        let bus = MultiCursorBus::new();
        bus.create_group(SyncGroupConfig::new("g-nosub", HandId::new("h0")))?;
        bus.add_follower("g-nosub", HandId::new("h1"), None, VariableContext::new())?;

        let receipt = bus.broadcast_action(
            "g-nosub",
            &SemanticAction::Click {
                target: SemanticTarget::by_handle("@h1:e7"),
            },
        )?;
        assert_eq!(receipt.total_followers, 1);
        assert_eq!(receipt.delivered, 0);
        assert_eq!(receipt.skipped, 0);
        assert_eq!(receipt.failed, 0);
        assert_eq!(
            receipt.followers[0].status,
            FollowerDeliveryStatus::NoSubscribers
        );
        Ok(())
    }
}
