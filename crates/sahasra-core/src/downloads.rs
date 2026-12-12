//! Controlled browser download wire types.

use serde::{Deserialize, Serialize};

use crate::HandId;

/// Maximum payload size of a controlled browser download.
pub const MAX_BROWSER_DOWNLOAD_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserDownloadCommand {
    Enable { url: String },
    Cancel { download_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserDownloadState {
    Armed,
    InProgress,
    Completed,
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownload {
    pub download_id: String,
    pub state: BrowserDownloadState,
    pub suggested_name: Option<String>,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownloadList {
    pub hand_id: HandId,
    pub entries: Vec<BrowserDownload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownloadContent {
    pub byte_len: u64,
    pub data_b64: String,
}
