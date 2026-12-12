//! Page-target dialog tracking, independent of the lossy CDP event broadcast.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sahasra_core::browser_dialogs::{
    BrowserDialogAction, BrowserDialogKind, PendingBrowserDialog, ResolveBrowserDialog,
};
use sahasra_core::{SahasraError, SahasraResult};
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use crate::cdp::{CdpEvent, ChromiumCdpDriver};

const RESOLUTION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct BrowserDialogs {
    enabled: AtomicBool,
    pending: watch::Sender<Option<PendingBrowserDialog>>,
}

impl BrowserDialogs {
    pub(crate) fn enable(&self) {
        self.enabled.store(true, Ordering::Relaxed);
    }

    /// Consume dialog events on the receive loop, including sensitive `userInput` on close.
    /// Chromium handles these on the top-level page session, even for dialogs from frames.
    pub(crate) fn consume(&self, event: &CdpEvent) -> bool {
        if !self.enabled.load(Ordering::Relaxed)
            || !matches!(
                event.method.as_str(),
                "Page.javascriptDialogOpening" | "Page.javascriptDialogClosed"
            )
        {
            return false;
        }
        if event.session_id.is_none() {
            if event.method == "Page.javascriptDialogClosed" {
                self.clear();
            } else if let Some(dialog) = parse_opening(&event.params) {
                self.pending.send_replace(Some(dialog));
            }
        }
        true
    }

    pub(crate) fn clear(&self) {
        self.pending.send_replace(None);
    }

    pub(crate) async fn interrupt<T>(
        &self,
        operation: impl Future<Output = SahasraResult<T>>,
    ) -> SahasraResult<T> {
        if !self.enabled.load(Ordering::Relaxed) {
            return operation.await;
        }
        let mut pending = self.pending.subscribe();
        tokio::select! {
            biased;
            _ = pending.wait_for(Option::is_some) => Err(SahasraError::ProtocolError(
                "JavaScript dialog is pending; inspect and resolve the Hand's dialog, then check page state".to_owned(),
            )),
            result = operation => result,
        }
    }
}

impl ChromiumCdpDriver {
    /// Returns modal metadata for this page without waiting for its JavaScript execution.
    pub fn pending_dialog(&self) -> SahasraResult<Option<PendingBrowserDialog>> {
        self.ensure_open()?;
        Ok(self.client().dialogs.pending.borrow().clone())
    }

    /// Resolves the observed dialog on this exact page target.
    pub async fn resolve_dialog(&self, req: &ResolveBrowserDialog) -> SahasraResult<()> {
        let pending = self
            .pending_dialog()?
            .ok_or_else(|| SahasraError::InvalidConfig("no active JavaScript dialog".to_owned()))?;
        if pending.id != req.dialog_id {
            return Err(SahasraError::InvalidConfig(
                "JavaScript dialog ID is stale; inspect the pending dialog again".to_owned(),
            ));
        }
        let accept = req.action == BrowserDialogAction::Accept;
        let accept_prompt = accept && pending.kind == BrowserDialogKind::Prompt;
        if req.text.is_some() && !accept_prompt {
            return Err(SahasraError::InvalidConfig(
                "dialog text is only valid when accepting a prompt".to_owned(),
            ));
        }
        let mut params = json!({ "accept": accept });
        if accept_prompt
            && let Some(text) = req.text.as_deref().or(pending.default_prompt.as_deref())
        {
            params["promptText"] = json!(text);
        }

        // A resumed handler may navigate, and the original command may have
        // returned early without invalidating the previous page's handles.
        self.invalidate_snapshots().await;
        let mut changes = self.client().dialogs.pending.subscribe();
        if changes.borrow().as_ref().map(|dialog| &dialog.id) != Some(&req.dialog_id) {
            return Err(SahasraError::InvalidConfig(
                "JavaScript dialog changed; inspect the pending dialog again".to_owned(),
            ));
        }
        tokio::time::timeout(RESOLUTION_TIMEOUT, async {
            self.client()
                .call_uninterrupted(
                    None,
                    "Page.handleJavaScriptDialog",
                    params,
                    RESOLUTION_TIMEOUT,
                )
                .await
                .map_err(|_| {
                    SahasraError::ProtocolError(
                        "Chromium could not resolve the JavaScript dialog".to_owned(),
                    )
                })?;
            changes
                .wait_for(|dialog| {
                    dialog
                        .as_ref()
                        .is_none_or(|dialog| dialog.id != req.dialog_id)
                })
                .await
                .map_err(|_| {
                    SahasraError::ProtocolError("Chromium dialog tracking closed".to_owned())
                })?;
            Ok(())
        })
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(
                "timed out resolving the JavaScript dialog; inspect the pending dialog again"
                    .to_owned(),
            )
        })?
    }
}

fn parse_opening(params: &Value) -> Option<PendingBrowserDialog> {
    let kind = match params.get("type")?.as_str()? {
        "alert" => BrowserDialogKind::Alert,
        "confirm" => BrowserDialogKind::Confirm,
        "prompt" => BrowserDialogKind::Prompt,
        "beforeunload" => BrowserDialogKind::BeforeUnload,
        _ => return None,
    };
    let string = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };
    Some(PendingBrowserDialog {
        id: Uuid::new_v4().simple().to_string(),
        kind,
        message: string("message").unwrap_or_default(),
        url: string("url").unwrap_or_default(),
        default_prompt: if kind == BrowserDialogKind::Prompt {
            string("defaultPrompt")
        } else {
            None
        },
        frame_id: string("frameId"),
    })
}
