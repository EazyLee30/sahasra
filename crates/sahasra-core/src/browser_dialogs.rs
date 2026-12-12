//! Shared control-plane types for JavaScript dialogs on a browser Hand.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::HandId;

/// JavaScript dialog types emitted by Chromium.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserDialogKind {
    Alert,
    Confirm,
    Prompt,
    #[serde(rename = "beforeunload")]
    BeforeUnload,
}

/// Metadata for one opening of a modal on the current page target.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBrowserDialog {
    pub id: String,
    pub kind: BrowserDialogKind,
    pub message: String,
    pub url: String,
    pub default_prompt: Option<String>,
    pub frame_id: Option<String>,
}

impl fmt::Debug for PendingBrowserDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingBrowserDialog")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Response to `GET /v1/hands/{id}/dialog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDialogStatus {
    pub hand_id: HandId,
    pub pending: Option<PendingBrowserDialog>,
}

/// Explicit decision about a pending dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserDialogAction {
    Accept,
    Dismiss,
}

/// Request to `POST /v1/hands/{id}/dialog`. Prompt text is write-only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveBrowserDialog {
    pub dialog_id: String,
    pub action: BrowserDialogAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl fmt::Debug for ResolveBrowserDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolveBrowserDialog")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

/// Successful resolution. The entered text stays out of the response and audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDialogResolution {
    pub hand_id: HandId,
    pub dialog_id: String,
    pub action: BrowserDialogAction,
}
