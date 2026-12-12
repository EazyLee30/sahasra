//! Per-Hand lookup, policy and audit for browser dialog inspection and resolution.

use sahasra_core::browser_dialogs::{
    BrowserDialogResolution, BrowserDialogStatus, ResolveBrowserDialog,
};
use sahasra_core::{AuditRecord, HandId, PolicyAction, SahasraError, SahasraResult};
use serde_json::json;

use super::{
    LiveChromiumBackend, LiveHandDriver, require_inspectable_state, require_running_state,
};
use crate::backend::{browser_dialog_unsupported, enforce_policy_or_deny};

impl LiveChromiumBackend {
    pub(super) async fn browser_dialog_inner(
        &self,
        hand_id: HandId,
    ) -> SahasraResult<BrowserDialogStatus> {
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let enclave = entry.meta.read().await.summary.enclave.clone();
        self.check_enclave_access(&auth, &enclave, None).await?;
        require_inspectable_state(entry.meta.read().await.summary.state)?;

        let LiveHandDriver::Chromium(driver) = entry.current_driver().await? else {
            return Err(browser_dialog_unsupported());
        };
        Ok(BrowserDialogStatus {
            hand_id: entry.hand_id.clone(),
            pending: driver.pending_dialog()?,
        })
    }

    pub(super) async fn resolve_browser_dialog_inner(
        &self,
        hand_id: HandId,
        req: ResolveBrowserDialog,
    ) -> SahasraResult<BrowserDialogResolution> {
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let enclave = entry.meta.read().await.summary.enclave.clone();
        let enclave_cfg = self.check_enclave_access(&auth, &enclave, None).await?;

        {
            let _op_guard = entry.op_lock.lock().await;
            if entry.cancel.is_cancelled() {
                return Err(SahasraError::HandNotFound(entry.hand_id.to_string()));
            }
            // Adopt the same running-state/takeover rules as agent browser actions.
            require_running_state(entry.meta.read().await.summary.state)?;
            let LiveHandDriver::Chromium(driver) = entry.current_driver().await? else {
                return Err(browser_dialog_unsupported());
            };
            let pending = driver.pending_dialog()?.ok_or_else(|| {
                SahasraError::InvalidConfig("no active JavaScript dialog".to_owned())
            })?;
            enforce_policy_or_deny(
                &*self.policy_hook,
                &auth.auth,
                auth.caller_source,
                &enclave_cfg,
                &PolicyAction::ExecuteAction {
                    action_name: "dialog".to_owned(),
                    url: Some(pending.url),
                },
            )
            .await?;
            driver.resolve_dialog(&req).await?;
        }

        self.record_audit(AuditRecord::new(
            &enclave,
            Some(entry.hand_id.clone()),
            &auth.auth.principal,
            "hand.dialog",
            "ok",
            json!({"dialog_id": req.dialog_id, "action": req.action}),
        ))
        .await?;
        Ok(BrowserDialogResolution {
            hand_id: entry.hand_id.clone(),
            dialog_id: req.dialog_id,
            action: req.action,
        })
    }
}
