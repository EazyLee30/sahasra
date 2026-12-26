//! Optimistic checks made while the daemon owns this Hand's operation lock.
//! No web protocol can make an arbitrary page script part of that lock.

use super::{
    ActKind, BrowserDriver, ChromiumCdpDriver, HandId, SahasraError, SahasraResult, SnapshotRequest,
};
use sahasra_core::{ExecuteRequest, SnapshotMode};

tokio::task_local! {
    static ORIGINAL_TARGETS: ();
    static CHECKING_OBSERVATION: ();
}

pub(super) fn checking_observation() -> bool {
    CHECKING_OBSERVATION.try_with(|()| ()).is_ok()
}

pub(super) fn strict_targets() -> bool {
    ORIGINAL_TARGETS.try_with(|()| ()).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Observation {
    pub(super) document_id: i64,
    rev: u64,
    include_text: bool,
    include_iframes: bool,
}

impl Observation {
    pub(super) fn new(document_id: Option<i64>, req: &SnapshotRequest, rev: u64) -> Option<Self> {
        // A scoped/limited observation does not identify the complete revision.
        if req.selector.is_some() || req.max_nodes.is_some() {
            return None;
        }
        Some(Self {
            document_id: document_id?,
            rev,
            include_text: req.include_text,
            include_iframes: req.include_iframes,
        })
    }
}

fn targets(action: &ActKind) -> [Option<&str>; 2] {
    let handle = match action {
        ActKind::Drag {
            handle,
            target_handle,
        } => return [Some(handle), Some(target_handle)],
        ActKind::Click { handle }
        | ActKind::PointerClick { handle, .. }
        | ActKind::Type { handle, .. }
        | ActKind::Fill { handle, .. }
        | ActKind::FillDigits { handle, .. }
        | ActKind::WaitForValue { handle, .. }
        | ActKind::Clear { handle }
        | ActKind::Check { handle }
        | ActKind::Uncheck { handle }
        | ActKind::Focus { handle }
        | ActKind::DoubleClick { handle }
        | ActKind::Hover { handle }
        | ActKind::Select { handle, .. }
        | ActKind::Upload { handle, .. } => Some(handle.as_str()),
        ActKind::Scroll { handle, .. } => handle.as_deref(),
        _ => None,
    };
    [handle, None]
}

fn stale() -> SahasraError {
    SahasraError::PreconditionFailed(
        "snapshot, document or target has changed. Request a fresh unlimited full-page snapshot"
            .into(),
    )
}

impl ChromiumCdpDriver {
    async fn original_nodes(
        &self,
        hand: &HandId,
        rev: u64,
        actions: &[ActKind],
    ) -> SahasraResult<Vec<i64>> {
        let snapshots = self.snapshots.lock().await;
        actions
            .iter()
            .flat_map(targets)
            .flatten()
            .map(|handle| {
                snapshots
                    .resolve_handle_for_hand(hand, handle, Some(rev))
                    .ok()
                    .and_then(|node| node.backend_dom_node_id)
                    .ok_or_else(stale)
            })
            .collect()
    }

    async fn check_observation(
        &self,
        hand: &HandId,
        rev: u64,
        actions: &[ActKind],
    ) -> SahasraResult<()> {
        let old = self
            .last_observation
            .lock()
            .await
            .filter(|obs| obs.rev == rev)
            .ok_or_else(stale)?;
        let before = self.original_nodes(hand, rev, actions).await?;
        let fresh = CHECKING_OBSERVATION
            .scope(
                (),
                self.snapshot(
                    hand,
                    &SnapshotRequest {
                        mode: SnapshotMode::Diff,
                        since_rev: Some(rev),
                        include_text: old.include_text,
                        include_iframes: old.include_iframes,
                        ..SnapshotRequest::default()
                    },
                ),
            )
            .await?;
        if fresh.rev != rev || fresh.changed {
            // This internal validation never gives the client a new write
            // token. Require an explicit observation before the next write.
            self.last_observation.lock().await.take();
            return Err(stale());
        }
        if *self.last_observation.lock().await != Some(old)
            || self.original_nodes(hand, rev, actions).await? != before
        {
            // Identically named replacements can share an AX handle. Never
            // let the next request reuse the rejected token in that case.
            self.invalidate_snapshots().await;
            return Err(stale());
        }
        Ok(())
    }

    /// Verify a freshly observed document and any explicit tab, URL and
    /// receipt preconditions. Run under the caller's per-Hand lock.
    pub async fn check_execution_guards(
        &self,
        hand: &HandId,
        req: &ExecuteRequest,
    ) -> SahasraResult<()> {
        if let Some(tab) = req.if_tab_id.as_deref()
            && self
                .client
                .ws_url()
                .rsplit_once("/devtools/page/")
                .map(|(_, id)| id)
                != Some(tab)
        {
            return Err(SahasraError::PreconditionFailed(
                "active tab does not match".into(),
            ));
        }
        if let Some(rev) = req.if_rev {
            self.check_observation(hand, rev, &req.actions).await?;
        }
        if let Some(url) = req.if_url.as_deref()
            && self.evaluate_js("location.href").await?.as_str() != Some(url)
        {
            return Err(SahasraError::PreconditionFailed(
                "page URL does not match".into(),
            ));
        }
        if let Some(receipt) = req.expect_text.as_deref() {
            let visible = self
                .evaluate_js("(document.body && document.body.innerText) || ''")
                .await?;
            if visible.as_str().is_none_or(|text| text.contains(receipt)) {
                return Err(SahasraError::PreconditionFailed(
                    "receipt must be new and unique".into(),
                ));
            }
        }
        Ok(())
    }

    /// Disable name-based recovery only inside this guarded operation.
    pub async fn with_original_targets<F: std::future::Future>(&self, work: F) -> F::Output {
        ORIGINAL_TARGETS.scope((), work).await
    }

    /// Require a new visible receipt, without copying its text into diagnostics.
    pub async fn confirm_receipt(&self, text: &str, timeout_ms: u64) -> SahasraResult<()> {
        tokio::time::timeout(
            std::time::Duration::from_millis(timeout_ms),
            self.wait_for_text(text, false, timeout_ms),
        )
        .await
        .map_err(|_| SahasraError::ConfirmationFailed)?
        .map_err(|_| SahasraError::ConfirmationFailed)
    }
}
