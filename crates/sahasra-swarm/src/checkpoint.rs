//! Crash-recovery checkpointing and human-approval persistence for [`crate::dag::WorkflowDag`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sahasra_core::HandId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{SwarmError, SwarmResult};

/// Current on-disk JSON schema version for [`DagCheckpoint`].
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

/// Execution lifecycle state of a single node within a DAG run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagNodeStatus {
    /// Queued and waiting for upstream dependencies or runner scheduling.
    Pending,
    /// Actively executing via a Hand executor.
    Running,
    /// Paused at an approval gate awaiting a human reviewer decision.
    WaitingApproval,
    /// Approval gate explicitly approved by a reviewer; ready to complete on resume.
    Approved,
    /// Approval gate explicitly rejected by a reviewer.
    Rejected,
    /// Node completed successfully; skipped on subsequent checkpoint resumes.
    Succeeded,
    /// Node execution failed after exhausting configured retries.
    Failed,
    /// Node was bypassed in an earlier run and may be re-evaluated on resume.
    Skipped,
}

impl DagNodeStatus {
    /// Returns the canonical `snake_case` string representation of this status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::WaitingApproval => "waiting_approval",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

impl fmt::Display for DagNodeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Persisted execution state, outputs, and artifacts for a single DAG node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodeCheckpoint {
    pub node_id: String,
    pub status: DagNodeStatus,
    #[serde(default)]
    pub hand_id: Option<HandId>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub artifacts: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
}

impl DagNodeCheckpoint {
    /// Creates a new [`DagNodeStatus::Pending`] checkpoint record for `node_id`.
    pub fn pending(node_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            status: DagNodeStatus::Pending,
            hand_id: None,
            output: None,
            artifacts: BTreeMap::new(),
            error: None,
            attempts: 0,
            started_at: None,
            finished_at: None,
        }
    }
}

/// Recorded human reviewer decision for a workflow approval gate node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionRecord {
    pub node_id: String,
    pub approved: bool,
    pub reviewer: String,
    #[serde(default)]
    pub note: Option<String>,
    pub decided_at: DateTime<Utc>,
}

/// Serializable crash-recovery checkpoint capturing the full state of a workflow DAG run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagCheckpoint {
    pub schema_version: u32,
    pub run_id: String,
    pub workflow_name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub nodes: BTreeMap<String, DagNodeCheckpoint>,
    #[serde(default)]
    pub approvals: BTreeMap<String, ApprovalDecisionRecord>,
}

impl DagCheckpoint {
    /// Initializes a new checkpoint with all provided `node_ids` in [`DagNodeStatus::Pending`].
    pub fn new(
        run_id: impl Into<String>,
        workflow_name: impl Into<String>,
        node_ids: impl IntoIterator<Item = String>,
    ) -> Self {
        let now = Utc::now();
        let mut nodes = BTreeMap::new();
        for node_id in node_ids {
            nodes.insert(node_id.clone(), DagNodeCheckpoint::pending(node_id));
        }

        Self {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            run_id: run_id.into(),
            workflow_name: workflow_name.into(),
            created_at: now,
            updated_at: now,
            nodes,
            approvals: BTreeMap::new(),
        }
    }

    /// Serializes this checkpoint to indented JSON suitable for persistent storage.
    pub fn to_json_pretty(&self) -> SwarmResult<String> {
        serde_json::to_string_pretty(self).map_err(|err| {
            SwarmError::CheckpointError(format!(
                "failed to serialize checkpoint `{}` to pretty JSON: {err}",
                self.run_id
            ))
        })
    }

    /// Serializes this checkpoint to compact single-line JSON.
    pub fn to_json_compact(&self) -> SwarmResult<String> {
        serde_json::to_string(self).map_err(|err| {
            SwarmError::CheckpointError(format!(
                "failed to serialize checkpoint `{}` to compact JSON: {err}",
                self.run_id
            ))
        })
    }

    /// Deserializes a checkpoint from JSON and validates [`CHECKPOINT_SCHEMA_VERSION`].
    pub fn from_json(raw: &str) -> SwarmResult<Self> {
        let checkpoint: Self = serde_json::from_str(raw).map_err(|err| {
            SwarmError::CheckpointError(format!("failed to deserialize checkpoint JSON: {err}"))
        })?;

        if checkpoint.schema_version != CHECKPOINT_SCHEMA_VERSION {
            return Err(SwarmError::CheckpointError(format!(
                "unsupported checkpoint schema version {}: expected {CHECKPOINT_SCHEMA_VERSION}",
                checkpoint.schema_version
            )));
        }

        Ok(checkpoint)
    }

    /// Persists this checkpoint atomically via a temporary sibling file and rename,
    /// creating missing parent directories as needed.
    pub fn save_to_path(&self, path: &Path) -> SwarmResult<()> {
        let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
        if let Some(dir) = parent {
            fs::create_dir_all(dir).map_err(|err| {
                SwarmError::CheckpointError(format!(
                    "failed to create checkpoint directory `{}`: {err}",
                    dir.display()
                ))
            })?;
        }

        let payload = self.to_json_pretty()?;
        let base_name = path.file_name().map_or_else(
            || String::from("checkpoint"),
            |name| name.to_string_lossy().into_owned(),
        );
        let tmp_name = format!(".{base_name}.tmp-{}", Uuid::new_v4().simple());
        let tmp_path = parent.map_or_else(|| PathBuf::from(&tmp_name), |dir| dir.join(&tmp_name));

        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(payload.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(SwarmError::CheckpointError(format!(
                "failed to write temporary checkpoint `{}`: {err}",
                tmp_path.display()
            )));
        }

        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(SwarmError::CheckpointError(format!(
                "failed to atomically replace checkpoint `{}`: {err}",
                path.display()
            )));
        }

        Ok(())
    }

    /// Loads and validates a checkpoint JSON file from `path`.
    pub fn load_from_path(path: &Path) -> SwarmResult<Self> {
        let raw = fs::read_to_string(path).map_err(|err| {
            SwarmError::CheckpointError(format!(
                "failed to read checkpoint file `{}`: {err}",
                path.display()
            ))
        })?;
        Self::from_json(&raw)
    }

    /// Returns `true` if `node_id` exists in the checkpoint and has status [`DagNodeStatus::Succeeded`].
    pub fn is_succeeded(&self, node_id: &str) -> bool {
        self.nodes
            .get(node_id)
            .is_some_and(|node| node.status == DagNodeStatus::Succeeded)
    }

    /// Resets `Running`, `Failed`, and `Skipped` nodes back to [`DagNodeStatus::Pending`]
    /// for crash-recovery resume while preserving `Succeeded`, `Approved`, `Rejected`, and
    /// `WaitingApproval` nodes together with all outputs and artifacts of completed nodes.
    pub fn reset_incomplete_for_resume(&mut self) {
        let mut reset_any = false;
        for node in self.nodes.values_mut() {
            if matches!(
                node.status,
                DagNodeStatus::Running | DagNodeStatus::Failed | DagNodeStatus::Skipped
            ) {
                node.status = DagNodeStatus::Pending;
                node.error = None;
                node.finished_at = None;
                reset_any = true;
            }
        }
        if reset_any {
            self.updated_at = Utc::now();
        }
    }

    /// Records a human approval or rejection decision for `node_id`, transitioning its
    /// checkpoint status to [`DagNodeStatus::Approved`] or [`DagNodeStatus::Rejected`].
    pub fn record_approval(
        &mut self,
        node_id: &str,
        approved: bool,
        reviewer: impl Into<String>,
        note: Option<String>,
    ) -> SwarmResult<()> {
        let Some(node_cp) = self.nodes.get_mut(node_id) else {
            return Err(SwarmError::DagNodeNotFound(node_id.to_owned()));
        };

        let now = Utc::now();
        let reviewer_name = reviewer.into();
        let record = ApprovalDecisionRecord {
            node_id: node_id.to_owned(),
            approved,
            reviewer: reviewer_name,
            note: note.clone(),
            decided_at: now,
        };

        if approved {
            node_cp.status = DagNodeStatus::Approved;
            node_cp.error = None;
        } else {
            node_cp.status = DagNodeStatus::Rejected;
            node_cp.error = Some(note.unwrap_or_else(|| "approval rejected".to_owned()));
        }
        node_cp.finished_at = Some(now);

        self.approvals.insert(node_id.to_owned(), record);
        self.updated_at = now;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip_and_schema_version_check() -> SwarmResult<()> {
        let mut ckpt = DagCheckpoint::new(
            "run-001",
            "price-pipeline",
            ["fetch".to_owned(), "gate".to_owned(), "publish".to_owned()],
        );
        ckpt.record_approval("gate", true, "alice", Some("looks good".to_owned()))?;

        let pretty = ckpt.to_json_pretty()?;
        let from_pretty = DagCheckpoint::from_json(&pretty)?;
        assert_eq!(from_pretty, ckpt);

        let compact = ckpt.to_json_compact()?;
        let from_compact = DagCheckpoint::from_json(&compact)?;
        assert_eq!(from_compact, ckpt);

        let mut bad_version = ckpt;
        bad_version.schema_version = CHECKPOINT_SCHEMA_VERSION + 99;
        let bad_raw = serde_json::to_string(&bad_version)
            .map_err(|err| SwarmError::CheckpointError(err.to_string()))?;
        let err = DagCheckpoint::from_json(&bad_raw);
        assert!(matches!(err, Err(SwarmError::CheckpointError(_))));

        Ok(())
    }

    #[test]
    fn atomic_save_and_load_creates_parent_directories() -> SwarmResult<()> {
        let base_dir = std::env::temp_dir().join(format!(
            "sahasra-swarm-ckpt-test-{}",
            Uuid::new_v4().simple()
        ));
        let nested_path = base_dir.join("nested").join("dir").join("checkpoint.json");

        let ckpt = DagCheckpoint::new("run-fs", "fs-workflow", ["a".to_owned(), "b".to_owned()]);
        ckpt.save_to_path(&nested_path)?;

        let loaded = DagCheckpoint::load_from_path(&nested_path)?;
        assert_eq!(loaded, ckpt);

        let _ = fs::remove_dir_all(&base_dir);
        Ok(())
    }

    #[test]
    fn reset_incomplete_preserves_succeeded_and_decisions() -> SwarmResult<()> {
        let mut ckpt = DagCheckpoint::new(
            "run-resume",
            "resume-wf",
            [
                "done".to_owned(),
                "running".to_owned(),
                "failed".to_owned(),
                "skipped".to_owned(),
                "approved".to_owned(),
                "rejected".to_owned(),
            ],
        );

        if let Some(done) = ckpt.nodes.get_mut("done") {
            done.status = DagNodeStatus::Succeeded;
            done.output = Some("ok-output".to_owned());
            done.artifacts
                .insert("count".to_owned(), serde_json::json!(42));
            done.attempts = 1;
        }
        if let Some(running) = ckpt.nodes.get_mut("running") {
            running.status = DagNodeStatus::Running;
            running.error = Some("crashed mid-flight".to_owned());
        }
        if let Some(failed) = ckpt.nodes.get_mut("failed") {
            failed.status = DagNodeStatus::Failed;
            failed.error = Some("timeout".to_owned());
            failed.attempts = 2;
        }
        if let Some(skipped) = ckpt.nodes.get_mut("skipped") {
            skipped.status = DagNodeStatus::Skipped;
            skipped.error = Some("upstream failed".to_owned());
        }

        ckpt.record_approval("approved", true, "bob", Some("ship it".to_owned()))?;
        ckpt.record_approval("rejected", false, "carol", Some("bad diff".to_owned()))?;

        ckpt.reset_incomplete_for_resume();

        assert!(ckpt.is_succeeded("done"));
        let Some(done_node) = ckpt.nodes.get("done") else {
            return Err(SwarmError::DagNodeNotFound("done".to_owned()));
        };
        assert_eq!(done_node.output.as_deref(), Some("ok-output"));
        assert_eq!(
            done_node.artifacts.get("count"),
            Some(&serde_json::json!(42))
        );

        for id in ["running", "failed", "skipped"] {
            let Some(node) = ckpt.nodes.get(id) else {
                return Err(SwarmError::DagNodeNotFound(id.to_owned()));
            };
            assert_eq!(node.status, DagNodeStatus::Pending);
            assert!(node.error.is_none());
        }

        let Some(approved_node) = ckpt.nodes.get("approved") else {
            return Err(SwarmError::DagNodeNotFound("approved".to_owned()));
        };
        assert_eq!(approved_node.status, DagNodeStatus::Approved);

        let Some(rejected_node) = ckpt.nodes.get("rejected") else {
            return Err(SwarmError::DagNodeNotFound("rejected".to_owned()));
        };
        assert_eq!(rejected_node.status, DagNodeStatus::Rejected);

        let missing = ckpt.record_approval("does-not-exist", true, "bob", None);
        assert!(matches!(missing, Err(SwarmError::DagNodeNotFound(_))));

        Ok(())
    }
}
