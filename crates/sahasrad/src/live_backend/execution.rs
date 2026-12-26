//! A single Hand serializes guard, action prefix, postcondition and first
//! observation. Concurrent Hands never share an operation lock.

use sahasra_core::{ExecutionEvidence, ExecutionOutcome, SnapshotMode, validate_operation_id};
use sahasra_vault::operations::OperationReservation;
use std::time::Duration;

use super::{
    ActKind, ActResponse, AuditRecord, ExecuteRequest, ExecuteResponse, ExecutionProgress, HandId,
    HandSummary, LiveChromiumBackend, LiveHandDriver, LiveHandEntry, RequestAuthContext,
    SahasraError, SahasraResult, SnapshotRequest, Utc, json, require_running_state,
    validate_act_actions,
};

fn remaining_admission_time(deadline: u64) -> SahasraResult<Duration> {
    let now = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(u64::MAX);
    if deadline <= now {
        return Err(admission_expired());
    }
    Ok(Duration::from_millis(deadline - now))
}

fn admission_expired() -> SahasraError {
    SahasraError::PreconditionFailed(
        "browser dispatch deadline elapsed before the first step".into(),
    )
}

async fn acquire_hand(
    entry: &LiveHandEntry,
    deadline: Option<u64>,
) -> SahasraResult<tokio::sync::MutexGuard<'_, ()>> {
    let lock = entry.op_lock.lock();
    if let Some(time) = deadline {
        tokio::time::timeout(remaining_admission_time(time)?, lock)
            .await
            .map_err(|_| admission_expired())
    } else {
        Ok(lock.await)
    }
}

/// Keep progress outside the cancellable browser future. Native dialogs can
/// interrupt that future even while the page has processed an input event.
pub(super) struct Attempt<'a> {
    pub(super) initial_rev: u64,
    journal: Option<OperationReservation<'a>>,
    progress: ExecutionProgress,
    current: Option<usize>,
}

impl<'a> Attempt<'a> {
    pub(super) fn new(
        initial_rev: u64,
        operation_id: Option<String>,
        journal: Option<OperationReservation<'a>>,
    ) -> Self {
        Self {
            initial_rev,
            journal,
            current: None,
            progress: ExecutionProgress {
                operation_id,
                ..ExecutionProgress::default()
            },
        }
    }

    pub(super) fn begin_step(&mut self, step: usize) {
        self.current = Some(step);
        self.progress.outcome = ExecutionOutcome::Unknown;
    }

    pub(super) async fn finish_step(&mut self, count: usize) -> SahasraResult<()> {
        self.current = None;
        self.progress.completed_steps = count;
        self.persist().await
    }

    async fn persist(&self) -> SahasraResult<()> {
        if let Some(journal) = &self.journal {
            journal.save(&self.progress).await?;
        }
        Ok(())
    }

    fn fail(&mut self, source: SahasraError) -> SahasraError {
        self.progress.failed_step = self.current;
        self.progress.error_code = Some(source.code());
        if self.progress.completed_steps > 0 && self.progress.evidence.is_none() {
            self.progress.outcome = ExecutionOutcome::Partial;
        } else if self.progress.completed_steps == 0 {
            match source {
                SahasraError::InputTooLong => self.progress.outcome = ExecutionOutcome::NotStarted,
                SahasraError::ValueMismatch => self.progress.outcome = ExecutionOutcome::Dispatched,
                _ => {}
            }
        }
        SahasraError::ExecutionFailed {
            source: Box::new(source),
            progress: Box::new(self.progress.clone()),
        }
    }

    fn finish_actions(&mut self, req: &ExecuteRequest) {
        let evidence = if req.expect_text.is_some() {
            Some(ExecutionEvidence::ReceiptText)
        } else {
            match req.actions.last() {
                Some(ActKind::WaitForValue { .. }) => Some(ExecutionEvidence::Value),
                Some(ActKind::WaitForText { .. }) => Some(ExecutionEvidence::Text),
                Some(ActKind::WaitForSelector { .. }) => Some(ExecutionEvidence::Selector),
                Some(ActKind::WaitForUrl { .. }) => Some(ExecutionEvidence::Url),
                _ => None,
            }
        };
        self.progress.evidence = evidence;
        self.progress.outcome = if evidence.is_some() {
            ExecutionOutcome::Confirmed
        } else {
            ExecutionOutcome::Dispatched
        };
    }
}

impl LiveChromiumBackend {
    pub(super) async fn operation_progress_inner(
        &self,
        hand: HandId,
        id: String,
    ) -> SahasraResult<ExecutionProgress> {
        validate_operation_id(&id)?;
        let auth = self.resolve_request_auth().await?;
        // The original Hand may have been closed. Authorize against the
        // persisted enclave, independently of any new Hand with the same name.
        let (enclave, mut progress) = self
            .vault
            .as_ref()
            .ok_or(SahasraError::OperationNotFound)?
            .store()
            .operation_progress(&auth.auth.principal, &hand, &id)
            .await?;
        self.check_enclave_access(&auth, &enclave, None).await?;
        progress.enclave = Some(enclave);
        Ok(progress)
    }

    pub(super) async fn execute_inner(
        &self,
        hand: HandId,
        req: ExecuteRequest,
    ) -> SahasraResult<ExecuteResponse> {
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand).await?;
        let enclave = entry.meta.read().await.summary.enclave.clone();
        auth.require_enclave(&enclave)?;
        req.validate()?;
        validate_act_actions(&req.actions)?;
        let journal = if let Some(id) = &req.operation_id {
            let vault = self.vault.as_ref().ok_or_else(|| {
                SahasraError::VaultError("operation_id requires an active vault".into())
            })?;
            Some(
                vault
                    .store()
                    .reserve_operation(&auth.auth.principal, &entry.hand_id, &hand, &enclave, id)
                    .await?,
            )
        } else {
            None
        };
        let mut attempt = Attempt::new(0, req.operation_id.clone(), journal);
        if req.operation_id.is_some() {
            attempt.progress.enclave = Some(enclave.clone());
        }
        let _lock = match acquire_hand(&entry, req.dispatch_before_unix_ms).await {
            Ok(guard) => guard,
            Err(error) => {
                let failure = attempt.fail(error);
                attempt.persist().await.map_err(|e| attempt.fail(e))?;
                return Err(failure);
            }
        };
        let summary = entry.meta.read().await.summary.clone();
        attempt.initial_rev = summary.snapshot_rev;
        let result = if summary.enclave == enclave {
            Box::pin(self.execute_locked(&auth, &entry, &summary, &req, &mut attempt)).await
        } else {
            Err(SahasraError::PreconditionFailed(
                "Hand enclave changed".into(),
            ))
        };
        match result {
            Ok(response) => {
                attempt
                    .persist()
                    .await
                    .map_err(|error| attempt.fail(error))?;
                Ok(response)
            }
            Err(error) => {
                let failure = attempt.fail(error);
                if attempt.persist().await.is_err() {
                    tracing::warn!(
                        "could not finalize browser operation. Reconcile using read-only evidence"
                    );
                }
                if attempt.progress.outcome != ExecutionOutcome::NotStarted {
                    let _ = self.record_audit(AuditRecord::new(
                        &enclave, Some(entry.hand_id.clone()), &auth.auth.principal, "hand.act", "error",
                        json!({"completed_steps": attempt.progress.completed_steps,
                               "failed_step": attempt.progress.failed_step, "code": failure.code()}),
                    )).await;
                }
                Err(failure)
            }
        }
    }

    async fn preflight_execution(
        &self,
        auth: &RequestAuthContext,
        entry: &LiveHandEntry,
        summary: &HandSummary,
        req: &ExecuteRequest,
    ) -> SahasraResult<LiveHandDriver> {
        entry.ensure_open()?;
        require_running_state(summary.state)?;
        let principal = &auth.auth.principal;
        let hand = &entry.hand_id;
        let actions = req.actions.as_slice();
        let enclave = &summary.enclave;
        let config = if req.return_diff || req.if_rev.is_some() || req.expect_text.is_some() {
            self.check_enclave_access(auth, enclave, None).await?
        } else {
            self.net_guard.resolve_enclave(enclave).await
        };
        self.enforce_action_policies(auth, &config, summary.url.clone(), actions)
            .await?;
        self.enforce_act_network_urls(enclave, hand, principal, actions)
            .await?;
        let driver = entry.current_driver().await?;
        if let LiveHandDriver::Chromium(cdp) = &driver {
            if req.if_rev.is_some_and(|rev| rev != summary.snapshot_rev) {
                return Err(SahasraError::PreconditionFailed(
                    "Hand snapshot revision changed".into(),
                ));
            }
            tokio::select! {
                biased;
                () = entry.cancel.cancelled() => {
                    return Err(SahasraError::HandNotFound(format!("hand `{hand}` closed during preflight")));
                }
                result = cdp.client().while_no_dialog(cdp.check_execution_guards(hand, req)) => result?,
            }
        } else if req.if_rev.is_some()
            || req.if_tab_id.is_some()
            || req.if_url.is_some()
            || req.expect_text.is_some()
            || actions.iter().any(|a| {
                matches!(
                    a,
                    ActKind::PointerClick { .. }
                        | ActKind::FillDigits { .. }
                        | ActKind::WaitForValue { .. }
                )
            })
        {
            return Err(SahasraError::TargetNotActionable(
                "guarded browser controls require Chromium".into(),
            ));
        }

        Ok(driver)
    }

    async fn execute_locked(
        &self,
        auth: &RequestAuthContext,
        entry: &LiveHandEntry,
        summary: &HandSummary,
        req: &ExecuteRequest,
        attempt: &mut Attempt<'_>,
    ) -> SahasraResult<ExecuteResponse> {
        let driver = self.preflight_execution(auth, entry, summary, req).await?;
        // Policy and DOM checks can consume the final milliseconds. Once the
        // batch starts, this deadline is no longer a cancellation mechanism.
        if let Some(time) = req.dispatch_before_unix_ms {
            remaining_admission_time(time)?;
        }
        let principal = &auth.auth.principal;
        let hand = &entry.hand_id;
        let actions = req.actions.as_slice();
        let enclave = &summary.enclave;
        let (applied, last_rev, eval_results) = {
            let batch = Box::pin(self.execute_act_batch(
                &driver,
                hand,
                principal,
                actions,
                attempt,
                &entry.cancel,
            ));
            match &driver {
                LiveHandDriver::Chromium(cdp) => {
                    let guarded = cdp.client().while_no_dialog(batch);
                    if req.if_rev.is_some() {
                        cdp.with_original_targets(guarded).await?
                    } else {
                        guarded.await?
                    }
                }
                _ => batch.await?,
            }
        };
        if let (Some(text), LiveHandDriver::Chromium(cdp)) = (&req.expect_text, &driver) {
            let receipt = cdp.confirm_receipt(text, req.expect_timeout_ms.unwrap_or(5_000));
            tokio::select! {
                biased;
                () = entry.cancel.cancelled() => {
                    return Err(SahasraError::HandNotFound(format!("hand `{hand}` closed during confirmation")));
                }
                result = cdp.client().while_no_dialog(receipt) => result?,
            }
        }
        attempt.finish_actions(req);
        let mut structured = None;
        let (url, snapshot_rev, diff) = if req.return_diff {
            let snapshot = Self::snapshot_locked(
                entry,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: req.expected_rev,
                    include_text: req.include_text || req.expect_text.is_some(),
                    include_iframes: req.include_iframes,
                    ..SnapshotRequest::default()
                },
            )
            .await?;
            attempt.progress.snapshot_rev = Some(snapshot.rev);
            if req.return_snapshot {
                structured = Some(snapshot.clone());
            }
            (snapshot.url, snapshot.rev, Some(snapshot.text))
        } else {
            let (url, title) = driver.action_metadata().await;
            let mut meta = entry.meta.write().await;
            meta.summary.url = Some(url.clone());
            meta.summary.title = Some(title);
            meta.summary.snapshot_rev = last_rev;
            meta.summary.updated_at = Utc::now();
            (url, last_rev, None)
        };
        let updated = entry.meta.read().await.summary.clone();
        self.persist_hand_and_checkpoint(
            &updated, &url,
            json!({"event":"act","applied":applied,"state":updated.state,"snapshot_rev":snapshot_rev}),
        ).await?;
        self.record_audit(AuditRecord::new(
            enclave,
            Some(hand.clone()),
            principal,
            "hand.act",
            "ok",
            json!({"applied":applied,"url":url,"snapshot_rev":snapshot_rev}),
        ))
        .await?;
        Ok(ExecuteResponse {
            act: ActResponse {
                hand_id: hand.clone(),
                applied,
                url,
                snapshot_rev,
                eval_results,
            },
            execution: attempt.progress.clone(),
            diff,
            snapshot: structured,
        })
    }
}
