//! Request detail for the current browser target of a Hand.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{HandId, NetworkEntry, SahasraError, SahasraResult};

pub const MAX_NETWORK_REQUEST_ID_BYTES: usize = 128;
pub const MAX_NETWORK_BODY_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkDetailQuery {
    pub request_id: String,
    #[serde(default)]
    pub include_body: bool,
}

impl NetworkDetailQuery {
    pub fn validate(&self) -> SahasraResult<()> {
        let id = &self.request_id;
        if id.is_empty()
            || id.len() > MAX_NETWORK_REQUEST_ID_BYTES
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
        {
            return Err(SahasraError::InvalidConfig(format!(
                "request_id must contain 1–{MAX_NETWORK_REQUEST_ID_BYTES} ASCII letters, digits, '.', '-', '_' or ':'"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkDetailResponse {
    pub hand_id: HandId,
    pub entry: NetworkEntry,
    pub request_headers: BTreeMap<String, String>,
    pub response_headers: BTreeMap<String, String>,
    pub body: NetworkBody,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NetworkBody {
    NotRequested,
    Text { text: String, truncated: bool },
    Unavailable { reason: NetworkBodyUnavailable },
}

impl fmt::Debug for NetworkBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRequested => f.write_str("NotRequested"),
            Self::Text { text, truncated } => f
                .debug_struct("Text")
                .field("byte_len", &text.len())
                .field("truncated", truncated)
                .finish(),
            Self::Unavailable { reason } => f
                .debug_struct("Unavailable")
                .field("reason", reason)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkBodyUnavailable {
    CaptureIncomplete,
    RequestFailed,
    UnsupportedResponse,
    TooLarge,
    NotRetained,
}
