//! Single-holder takeover lease coordination and frozen agent command queuing.

use std::collections::VecDeque;
use std::fmt;

use chrono::{DateTime, Utc};
use dashmap::{DashMap, Entry};
use sahasra_core::{HandId, SahasraError, SahasraResult};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Opaque single-use authorization token proving ownership of an active takeover lease.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TakeoverToken(String);

impl TakeoverToken {
    /// Generates a fresh random takeover token prefixed with `"tk_"`.
    pub fn generate() -> Self {
        Self(format!("tk_{}", Uuid::new_v4().simple()))
    }

    /// Creates a [`TakeoverToken`] from an existing string representation.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// Returns the underlying token string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TakeoverToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for TakeoverToken {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for TakeoverToken {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for TakeoverToken {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// An agent command deferred while a Hand is frozen under human takeover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedAgentCommand {
    pub command_id: String,
    pub actor: String,
    pub action: String,
    pub enqueued_at: DateTime<Utc>,
}

impl QueuedAgentCommand {
    /// Constructs a new [`QueuedAgentCommand`].
    pub fn new(
        command_id: impl Into<String>,
        actor: impl Into<String>,
        action: impl Into<String>,
        enqueued_at: DateTime<Utc>,
    ) -> Self {
        Self {
            command_id: command_id.into(),
            actor: actor.into(),
            action: action.into(),
            enqueued_at,
        }
    }
}

/// Active single-holder lease metadata granted when a human acquires takeover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverLease {
    pub hand_id: HandId,
    pub token: TakeoverToken,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub acquired_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preempted_owner: Option<String>,
}

/// Outcome returned when a takeover lease is released and control returns to agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverReleaseResult {
    pub hand_id: HandId,
    pub released_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_note: Option<String>,
    pub released_at: DateTime<Utc>,
    pub unfrozen_commands: Vec<QueuedAgentCommand>,
}

/// Lightweight status summary of a Hand's agent command queue freeze state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverQueueStatus {
    pub frozen: bool,
    pub pending_commands: usize,
}

#[derive(Debug, Clone)]
struct TakeoverSlot {
    lease: TakeoverLease,
    frozen_queue: VecDeque<QueuedAgentCommand>,
}

/// Concurrent coordinator enforcing single-holder takeover locks and FIFO frozen queues.
#[derive(Debug, Default)]
pub struct TakeoverCoordinator {
    slots: DashMap<HandId, TakeoverSlot>,
}

impl TakeoverCoordinator {
    /// Creates an empty [`TakeoverCoordinator`].
    pub fn new() -> Self {
        Self {
            slots: DashMap::new(),
        }
    }

    /// Acquires an exclusive takeover lease for `hand_id` and freezes its agent queue.
    ///
    /// - When already held and `force == false`, returns [`SahasraError::PolicyDenied`]
    ///   naming the current holder.
    /// - When already held and `force == true`, preempts the previous lease with a new
    ///   [`TakeoverToken`], preserves all previously queued frozen commands, and populates
    ///   [`TakeoverLease::preempted_owner`].
    pub fn acquire(
        &self,
        hand_id: &HandId,
        owner: impl Into<String>,
        reason: Option<String>,
        force: bool,
        now: DateTime<Utc>,
    ) -> SahasraResult<TakeoverLease> {
        let owner = owner.into();
        let token = TakeoverToken::generate();

        let outcome = match self.slots.entry(hand_id.clone()) {
            Entry::Occupied(mut occupied) => {
                if !force {
                    let current_holder = occupied.get().lease.owner.clone();
                    drop(occupied);
                    return Err(SahasraError::PolicyDenied(format!(
                        "HAND_IN_TAKEOVER: hand `{hand_id}` is already locked in takeover by `{current_holder}`"
                    )));
                }

                let previous_owner = occupied.get().lease.owner.clone();
                let lease = TakeoverLease {
                    hand_id: hand_id.clone(),
                    token,
                    owner,
                    reason,
                    acquired_at: now,
                    preempted_owner: Some(previous_owner),
                };
                occupied.get_mut().lease = lease.clone();
                lease
            }
            Entry::Vacant(vacant) => {
                let lease = TakeoverLease {
                    hand_id: hand_id.clone(),
                    token,
                    owner,
                    reason,
                    acquired_at: now,
                    preempted_owner: None,
                };
                vacant.insert(TakeoverSlot {
                    lease: lease.clone(),
                    frozen_queue: VecDeque::new(),
                });
                lease
            }
        };

        if let Some(prev) = outcome.preempted_owner.as_deref() {
            warn!(
                hand_id = %outcome.hand_id,
                owner = %outcome.owner,
                preempted_owner = %prev,
                "takeover lease preempted"
            );
        } else {
            info!(
                hand_id = %outcome.hand_id,
                owner = %outcome.owner,
                "takeover lease acquired"
            );
        }

        Ok(outcome)
    }

    /// Returns `true` if `hand_id` currently holds an active takeover lock.
    pub fn is_locked(&self, hand_id: &HandId) -> bool {
        self.slots.contains_key(hand_id)
    }

    /// Returns a cloned snapshot of the active [`TakeoverLease`] for `hand_id`, if any.
    pub fn active_lease(&self, hand_id: &HandId) -> Option<TakeoverLease> {
        self.slots.get(hand_id).map(|slot| slot.lease.clone())
    }

    /// Returns the total number of Hands currently locked in takeover.
    pub fn active_count(&self) -> usize {
        self.slots.len()
    }

    /// Validates that `hand_id` is locked in takeover and that `token` matches the active lease.
    pub fn validate_token(&self, hand_id: &HandId, token: &TakeoverToken) -> SahasraResult<()> {
        let holder = {
            let Some(slot) = self.slots.get(hand_id) else {
                return Err(SahasraError::PolicyDenied(format!(
                    "hand `{hand_id}` is not currently in takeover"
                )));
            };
            if slot.lease.token == *token {
                return Ok(());
            }
            slot.lease.owner.clone()
        };

        Err(SahasraError::PolicyDenied(format!(
            "takeover token mismatch for hand `{hand_id}` (active owner: `{holder}`)"
        )))
    }

    /// Guards agent-initiated mutations, returning `Err(SahasraError::PolicyDenied)` while
    /// `hand_id` is locked in takeover.
    pub fn guard_agent_execution(&self, hand_id: &HandId) -> SahasraResult<()> {
        let holder = self.slots.get(hand_id).map(|slot| slot.lease.owner.clone());
        if let Some(owner) = holder {
            return Err(SahasraError::PolicyDenied(format!(
                "HAND_IN_TAKEOVER: agent execution frozen for hand `{hand_id}` during takeover by `{owner}`"
            )));
        }
        Ok(())
    }

    /// Appends an agent command to `hand_id`'s frozen FIFO queue and returns the new queue depth.
    ///
    /// Returns [`SahasraError::PolicyDenied`] if `hand_id` is not currently locked/frozen.
    pub fn enqueue_while_frozen(
        &self,
        hand_id: &HandId,
        command: QueuedAgentCommand,
    ) -> SahasraResult<usize> {
        let depth = {
            let Some(mut slot) = self.slots.get_mut(hand_id) else {
                return Err(SahasraError::PolicyDenied(format!(
                    "cannot enqueue frozen command: hand `{hand_id}` is not currently in takeover"
                )));
            };
            slot.frozen_queue.push_back(command);
            slot.frozen_queue.len()
        };

        debug!(
            hand_id = %hand_id,
            pending_commands = depth,
            "enqueued agent command while frozen"
        );
        Ok(depth)
    }

    /// Returns whether `hand_id`'s queue is frozen and how many commands are held.
    pub fn queue_status(&self, hand_id: &HandId) -> TakeoverQueueStatus {
        self.slots.get(hand_id).map_or(
            TakeoverQueueStatus {
                frozen: false,
                pending_commands: 0,
            },
            |slot| TakeoverQueueStatus {
                frozen: true,
                pending_commands: slot.frozen_queue.len(),
            },
        )
    }

    /// Releases the active takeover lock on `hand_id` and drains all queued commands in FIFO order.
    ///
    /// When `token` is `Some`, validates that it matches the active lease before releasing.
    pub fn resume(
        &self,
        hand_id: &HandId,
        token: Option<&TakeoverToken>,
        released_by: impl Into<String>,
        human_note: Option<String>,
        now: DateTime<Utc>,
    ) -> SahasraResult<TakeoverReleaseResult> {
        let released_by = released_by.into();

        let unfrozen_commands = match self.slots.entry(hand_id.clone()) {
            Entry::Vacant(_) => {
                return Err(SahasraError::PolicyDenied(format!(
                    "cannot resume takeover: hand `{hand_id}` is not currently in takeover"
                )));
            }
            Entry::Occupied(occupied) => {
                if let Some(expected_token) = token
                    && occupied.get().lease.token != *expected_token
                {
                    let current_holder = occupied.get().lease.owner.clone();
                    drop(occupied);
                    return Err(SahasraError::PolicyDenied(format!(
                        "takeover token mismatch for hand `{hand_id}` (active owner: `{current_holder}`)"
                    )));
                }
                let removed_slot = occupied.remove();
                removed_slot.frozen_queue.into_iter().collect::<Vec<_>>()
            }
        };

        info!(
            hand_id = %hand_id,
            released_by = %released_by,
            unfrozen_count = unfrozen_commands.len(),
            "takeover lease released"
        );

        Ok(TakeoverReleaseResult {
            hand_id: hand_id.clone(),
            released_by,
            human_note,
            released_at: now,
            unfrozen_commands,
        })
    }

    /// Immediately clears any active takeover lock and frozen queue when a Hand's process crashes.
    pub fn force_release_on_crash(&self, hand_id: &HandId) -> Option<TakeoverLease> {
        let released = self.slots.remove(hand_id).map(|(_, slot)| slot.lease);
        if let Some(lease) = released.as_ref() {
            warn!(
                hand_id = %hand_id,
                owner = %lease.owner,
                "force-released takeover lock after hand crash"
            );
        }
        released
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration, Utc};
    use sahasra_core::{ErrorCode, HandId, SahasraResult};

    use super::{
        QueuedAgentCommand, TakeoverCoordinator, TakeoverLease, TakeoverQueueStatus,
        TakeoverReleaseResult, TakeoverToken,
    };

    fn make_cmd(id: &str, action: &str, at: DateTime<Utc>) -> QueuedAgentCommand {
        QueuedAgentCommand::new(id, "claude-code", action, at)
    }

    #[test]
    fn token_generation_formatting_and_transparent_serde() -> Result<(), Box<dyn std::error::Error>>
    {
        let t1 = TakeoverToken::generate();
        let t2 = TakeoverToken::generate();
        assert!(t1.as_str().starts_with("tk_"));
        assert_eq!(t1.as_str().len(), 35);
        assert_ne!(t1, t2);
        assert_eq!(t1.to_string(), t1.as_str());

        let manual = TakeoverToken::new("tk_manual_01");
        assert_eq!(TakeoverToken::from("tk_manual_01"), manual);
        assert_eq!(TakeoverToken::from(String::from("tk_manual_01")), manual);
        assert_eq!(manual.as_ref(), "tk_manual_01");

        let json = serde_json::to_string(&manual)?;
        assert_eq!(json, "\"tk_manual_01\"");
        let parsed: TakeoverToken = serde_json::from_str(&json)?;
        assert_eq!(parsed, manual);
        Ok(())
    }

    #[test]
    fn unlocked_guard_enqueue_and_token_validation() -> SahasraResult<()> {
        let coord = TakeoverCoordinator::new();
        let h1 = HandId::new("h1");
        let now = Utc::now();

        assert!(!coord.is_locked(&h1));
        assert_eq!(coord.active_count(), 0);
        assert_eq!(coord.active_lease(&h1), None);
        coord.guard_agent_execution(&h1)?;
        assert_eq!(
            coord.queue_status(&h1),
            TakeoverQueueStatus {
                frozen: false,
                pending_commands: 0,
            }
        );

        let Err(not_frozen_err) = coord.enqueue_while_frozen(&h1, make_cmd("c0", "click", now))
        else {
            panic!("enqueue_while_frozen must fail when unlocked");
        };
        assert_eq!(not_frozen_err.code(), ErrorCode::PolicyDenied);

        let lease = coord.acquire(&h1, "alice", Some("2FA login".to_owned()), false, now)?;
        assert_eq!(lease.hand_id, h1);
        assert_eq!(lease.owner, "alice");
        assert_eq!(lease.reason.as_deref(), Some("2FA login"));
        assert_eq!(lease.preempted_owner, None);
        assert!(coord.is_locked(&h1));
        assert_eq!(coord.active_count(), 1);
        assert_eq!(coord.active_lease(&h1), Some(lease.clone()));

        coord.validate_token(&h1, &lease.token)?;
        let wrong_token = TakeoverToken::new("tk_wrong");
        let Err(bad_tok_err) = coord.validate_token(&h1, &wrong_token) else {
            panic!("wrong token must fail validation");
        };
        assert_eq!(bad_tok_err.code(), ErrorCode::PolicyDenied);

        let Err(guard_err) = coord.guard_agent_execution(&h1) else {
            panic!("guard_agent_execution must reject while locked");
        };
        assert_eq!(guard_err.code(), ErrorCode::PolicyDenied);
        assert!(guard_err.to_string().contains("HAND_IN_TAKEOVER"));
        assert!(guard_err.to_string().contains("alice"));
        Ok(())
    }

    #[test]
    fn frozen_fifo_queue_token_mismatch_and_resume_with_note() -> SahasraResult<()> {
        let coord = TakeoverCoordinator::new();
        let h1 = HandId::new("h1");
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(2);
        let t2 = t0 + Duration::seconds(4);
        let t3 = t0 + Duration::seconds(6);

        let lease = coord.acquire(&h1, "alice", Some("2FA login".to_owned()), false, t0)?;

        let cmd1 = make_cmd("c1", "click @h1:e2", t1);
        let cmd2 = make_cmd("c2", "type @h1:e5", t2);
        assert_eq!(coord.enqueue_while_frozen(&h1, cmd1.clone())?, 1);
        assert_eq!(coord.enqueue_while_frozen(&h1, cmd2.clone())?, 2);
        assert_eq!(
            coord.queue_status(&h1),
            TakeoverQueueStatus {
                frozen: true,
                pending_commands: 2,
            }
        );

        let wrong_token = TakeoverToken::new("tk_wrong");
        let Err(resume_err) = coord.resume(&h1, Some(&wrong_token), "alice", None, t3) else {
            panic!("resume with wrong token must fail");
        };
        assert_eq!(resume_err.code(), ErrorCode::PolicyDenied);
        assert!(coord.is_locked(&h1));
        assert_eq!(coord.queue_status(&h1).pending_commands, 2);

        let release = coord.resume(
            &h1,
            Some(&lease.token),
            "alice",
            Some("completed MFA and reached dashboard".to_owned()),
            t3,
        )?;
        assert_eq!(release.hand_id, h1);
        assert_eq!(release.released_by, "alice");
        assert_eq!(
            release.human_note.as_deref(),
            Some("completed MFA and reached dashboard")
        );
        assert_eq!(release.released_at, t3);
        assert_eq!(release.unfrozen_commands, vec![cmd1, cmd2]);

        assert!(!coord.is_locked(&h1));
        assert_eq!(coord.active_count(), 0);
        coord.guard_agent_execution(&h1)?;
        assert_eq!(
            coord.queue_status(&h1),
            TakeoverQueueStatus {
                frozen: false,
                pending_commands: 0,
            }
        );
        Ok(())
    }

    #[test]
    fn lock_contention_and_force_preemption_preserves_frozen_queue() -> SahasraResult<()> {
        let coord = TakeoverCoordinator::new();
        let h3 = HandId::new("h3");
        let t0 = Utc::now();
        let t1 = t0 + Duration::seconds(5);
        let t2 = t0 + Duration::seconds(10);

        let lease1 = coord.acquire(&h3, "operator-a", Some("captcha".to_owned()), false, t0)?;
        let queued = make_cmd("cmd-1", "snapshot", t0);
        assert_eq!(coord.enqueue_while_frozen(&h3, queued.clone())?, 1);

        // Non-force acquire from second operator is rejected, naming current holder
        let Err(contention) = coord.acquire(&h3, "operator-b", None, false, t1) else {
            panic!("duplicate non-force acquire must fail");
        };
        assert_eq!(contention.code(), ErrorCode::PolicyDenied);
        assert!(contention.to_string().contains("operator-a"));

        // Force acquire preempts lease1, issues new token, preserves frozen queue
        let lease2 = coord.acquire(
            &h3,
            "operator-b",
            Some("urgent override".to_owned()),
            true,
            t1,
        )?;
        assert_ne!(lease2.token, lease1.token);
        assert_eq!(lease2.owner, "operator-b");
        assert_eq!(lease2.preempted_owner.as_deref(), Some("operator-a"));
        assert_eq!(coord.active_count(), 1);
        assert_eq!(coord.queue_status(&h3).pending_commands, 1);

        // Old token is now invalid; new token is valid
        assert!(coord.validate_token(&h3, &lease1.token).is_err());
        coord.validate_token(&h3, &lease2.token)?;

        // Resume without explicit token (e.g. CLI local override) succeeds and drains preserved queue
        let released = coord.resume(&h3, None, "operator-b", None, t2)?;
        assert_eq!(released.unfrozen_commands, vec![queued]);
        assert!(!coord.is_locked(&h3));
        Ok(())
    }

    #[test]
    fn force_release_on_crash_clears_lock_and_queue_without_deadlock() -> SahasraResult<()> {
        let coord = TakeoverCoordinator::new();
        let h1 = HandId::new("h1");
        let h2 = HandId::new("h2");
        let now = Utc::now();

        let lease1 = coord.acquire(&h1, "alice", None, false, now)?;
        let _lease2 = coord.acquire(&h2, "bob", None, false, now)?;
        assert_eq!(
            coord.enqueue_while_frozen(&h1, make_cmd("c1", "click", now))?,
            1
        );
        assert_eq!(coord.active_count(), 2);

        // Crash on h1 clears only h1
        let cleared = coord.force_release_on_crash(&h1);
        assert_eq!(cleared, Some(lease1));
        assert!(!coord.is_locked(&h1));
        assert_eq!(
            coord.queue_status(&h1),
            TakeoverQueueStatus {
                frozen: false,
                pending_commands: 0,
            }
        );
        coord.guard_agent_execution(&h1)?;

        // Second crash cleanup is idempotent (None)
        assert_eq!(coord.force_release_on_crash(&h1), None);

        // h2 remains untouched
        assert!(coord.is_locked(&h2));
        assert_eq!(coord.active_count(), 1);

        // Resuming already-cleared h1 returns PolicyDenied
        let Err(err) = coord.resume(&h1, None, "alice", None, now) else {
            panic!("resume on unlocked hand must fail");
        };
        assert_eq!(err.code(), ErrorCode::PolicyDenied);
        Ok(())
    }

    #[test]
    fn lease_and_release_result_json_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let lease = TakeoverLease {
            hand_id: HandId::new("h9"),
            token: TakeoverToken::generate(),
            owner: "desk-ui".to_owned(),
            reason: Some("checkout".to_owned()),
            acquired_at: now,
            preempted_owner: Some("cli".to_owned()),
        };
        let lease_json = serde_json::to_string(&lease)?;
        let lease_back: TakeoverLease = serde_json::from_str(&lease_json)?;
        assert_eq!(lease_back, lease);

        let release = TakeoverReleaseResult {
            hand_id: HandId::new("h9"),
            released_by: "desk-ui".to_owned(),
            human_note: Some("approved".to_owned()),
            released_at: now,
            unfrozen_commands: vec![make_cmd("c7", "act", now)],
        };
        let release_json = serde_json::to_string(&release)?;
        let release_back: TakeoverReleaseResult = serde_json::from_str(&release_json)?;
        assert_eq!(release_back, release);
        Ok(())
    }
}
