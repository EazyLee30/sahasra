//! Browser tab control-plane request and response types.

use serde::{Deserialize, Serialize};

use crate::HandId;

/// Changes the active page or the set of pages owned by a Hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TabRequest {
    Select { tab_id: String },
    Open { url: Option<String> },
    Close { tab_id: String },
}

/// A live browser page owned by the Hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTab {
    pub tab_id: String,
    pub url: String,
    pub title: String,
}

/// Tab inventory and selection at the time of the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandTabs {
    pub hand_id: HandId,
    /// Absent when the active page has closed outside the daemon.
    pub active_tab_id: Option<String>,
    pub tabs: Vec<BrowserTab>,
}
