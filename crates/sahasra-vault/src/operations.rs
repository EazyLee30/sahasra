//! Single-attempt browser operations. The row contains only the scoped identity
//! and typed progress. Do not add actions, URLs, page text, errors or credentials.

use chrono::Utc;
use sahasra_core::{
    ExecutionOutcome, ExecutionProgress, HandId, SahasraError, SahasraResult, validate_operation_id,
};

use crate::VaultStore;

/// Only successful reservations can update a row. An abandoned reservation
/// remains unknown, even if a browser managed to deliver its last event.
pub struct OperationReservation<'a> {
    store: &'a VaultStore,
    principal: &'a str,
    operation_id: &'a str,
}

impl std::fmt::Debug for OperationReservation<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperationReservation")
            .finish_non_exhaustive()
    }
}

fn journal_error(_: impl std::fmt::Display) -> SahasraError {
    SahasraError::VaultError("browser operation journal is unavailable".into())
}

impl VaultStore {
    /// Atomically reserve the caller's key before the first possible side effect.
    pub async fn reserve_operation<'a>(
        &'a self,
        principal: &'a str,
        hand_id: &HandId,
        requested_hand: &HandId,
        enclave: &str,
        operation_id: &'a str,
    ) -> SahasraResult<OperationReservation<'a>> {
        validate_operation_id(operation_id)?;
        let pending = ExecutionProgress {
            operation_id: Some(operation_id.to_owned()),
            outcome: ExecutionOutcome::Unknown,
            ..ExecutionProgress::default()
        };
        let written = sqlx::query(
            "INSERT INTO browser_operations
             (principal, operation_id, hand_id, requested_hand, enclave, progress_json, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT (principal, operation_id) DO NOTHING",
        )
        .bind(principal)
        .bind(operation_id)
        .bind(hand_id.as_str())
        .bind(requested_hand.as_str())
        .bind(enclave)
        .bind(serde_json::to_string(&pending).map_err(journal_error)?)
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await
        .map_err(journal_error)?;
        if written.rows_affected() != 1 {
            return Err(SahasraError::OperationConflict);
        }
        Ok(OperationReservation {
            store: self,
            principal,
            operation_id,
        })
    }

    /// The caller must recheck access to the original enclave before responding.
    pub async fn operation_progress(
        &self,
        principal: &str,
        hand_id: &HandId,
        operation_id: &str,
    ) -> SahasraResult<(String, ExecutionProgress)> {
        validate_operation_id(operation_id)?;
        let (enclave, raw): (String, String) = sqlx::query_as(
            "SELECT enclave, progress_json FROM browser_operations
             WHERE principal = ? AND operation_id = ? AND (hand_id = ? OR requested_hand = ?)",
        )
        .bind(principal)
        .bind(operation_id)
        .bind(hand_id.as_str())
        .bind(hand_id.as_str())
        .fetch_optional(self.pool())
        .await
        .map_err(journal_error)?
        .ok_or(SahasraError::OperationNotFound)?;
        Ok((enclave, serde_json::from_str(&raw).map_err(journal_error)?))
    }
}

impl OperationReservation<'_> {
    /// Advance the known prefix before the next step can be sent to Chromium.
    pub async fn save(&self, progress: &ExecutionProgress) -> SahasraResult<()> {
        if progress.operation_id.as_deref() != Some(self.operation_id) {
            return Err(SahasraError::OperationConflict);
        }
        let written = sqlx::query(
            "UPDATE browser_operations SET progress_json = ?, updated_at = ?
             WHERE principal = ? AND operation_id = ?",
        )
        .bind(serde_json::to_string(progress).map_err(journal_error)?)
        .bind(Utc::now().to_rfc3339())
        .bind(self.principal)
        .bind(self.operation_id)
        .execute(self.store.pool())
        .await
        .map_err(journal_error)?;
        if written.rows_affected() != 1 {
            return Err(SahasraError::OperationNotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reservations_survive_disconnect_restart_alias_and_concurrent_attempts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("browser.db");
        let hand = HandId::new("h1");
        let alias = HandId::new("orders");
        {
            let store = VaultStore::open(&path).await.unwrap();
            let first = store.reserve_operation("alice", &hand, &alias, "work", "save-1");
            let second = store.reserve_operation("alice", &hand, &hand, "work", "save-1");
            let (first, second) = tokio::join!(first, second);
            let ((Ok(reservation), Err(SahasraError::OperationConflict))
            | (Err(SahasraError::OperationConflict), Ok(reservation))) = (first, second)
            else {
                panic!("reservation must have exactly one winner")
            };
            let (_, mut progress) = store
                .operation_progress("alice", &hand, "save-1")
                .await
                .unwrap();
            assert_eq!(progress.outcome, ExecutionOutcome::Unknown);
            progress.completed_steps = 1;
            reservation.save(&progress).await.unwrap();
            store
                .reserve_operation("alice", &hand, &alias, "work", "before-close")
                .await
                .unwrap();
            store.pool().close().await;
        }
        let store = VaultStore::open(&path).await.unwrap();
        let (enclave, progress) = store
            .operation_progress("alice", &hand, "save-1")
            .await
            .unwrap();
        assert_eq!(enclave, "work");
        assert_eq!(progress.completed_steps, 1);
        assert_eq!(progress.outcome, ExecutionOutcome::Unknown);
        assert_eq!(
            store
                .operation_progress("alice", &alias, "before-close")
                .await
                .unwrap()
                .1
                .completed_steps,
            0
        );
        assert!(matches!(
            store.operation_progress("bob", &hand, "save-1").await,
            Err(SahasraError::OperationNotFound)
        ));
        assert!(matches!(
            store
                .operation_progress("alice", &HandId::new("h2"), "save-1")
                .await,
            Err(SahasraError::OperationNotFound)
        ));
        assert!(matches!(
            store
                .reserve_operation("alice", &HandId::new("h2"), &alias, "new", "save-1")
                .await,
            Err(SahasraError::OperationConflict)
        ));
        assert!(
            store
                .reserve_operation("bob", &hand, &hand, "work", "save-1")
                .await
                .is_ok()
        );
    }
}
