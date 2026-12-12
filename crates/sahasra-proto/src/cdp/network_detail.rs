use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use sahasra_core::network_detail::{
    MAX_NETWORK_BODY_BYTES, MAX_NETWORK_REQUEST_ID_BYTES, NetworkBody, NetworkBodyUnavailable,
    NetworkDetailQuery, NetworkDetailResponse,
};
use sahasra_core::{HandId, NetworkEntry, SahasraError, SahasraResult};
use serde_json::{Value, json};

use super::{ChromiumCdpDriver, MAX_DEVTOOLS_LOG_ENTRIES, compute_network_duration_ms};
use crate::driver::NetworkBodyAccess;

const MAX_CAPTURED_BODY_BYTES: usize = 256 * 1024;
const MAX_BROWSER_BUFFER_BYTES: u64 = 4 * 1024 * 1024;
const MAX_URL_BYTES: usize = 2048;
const MAX_HEADER_VALUE_BYTES: usize = 256;
const BODY_TIMEOUT: Duration = Duration::from_secs(3);

const REQUEST_HEADERS: &[&str] = &["accept", "content-type", "content-length"];
const RESPONSE_HEADERS: &[&str] = &[
    "cache-control",
    "content-encoding",
    "content-language",
    "content-length",
    "content-type",
];

pub(super) fn network_buffer_options() -> Value {
    json!({
        "maxTotalBufferSize": MAX_BROWSER_BUFFER_BYTES,
        "maxResourceBufferSize": MAX_CAPTURED_BODY_BYTES,
    })
}

#[derive(Clone)]
struct Capture {
    generation: u64,
    entry: NetworkEntry,
    request_headers: BTreeMap<String, String>,
    response_headers: BTreeMap<String, String>,
    request_url: Option<String>,
    response_url: Option<String>,
    started: (Option<f64>, Instant),
    finished: bool,
    decoded_bytes: usize,
}

impl Capture {
    fn body_urls(&self) -> Result<(&str, &str), NetworkBodyUnavailable> {
        use NetworkBodyUnavailable::{
            CaptureIncomplete, RequestFailed, TooLarge, UnsupportedResponse,
        };
        if self.entry.failed {
            return Err(RequestFailed);
        }
        if !self.finished {
            return Err(CaptureIncomplete);
        }
        if self.decoded_bytes > MAX_CAPTURED_BODY_BYTES {
            return Err(TooLarge);
        }
        if !matches!(self.entry.status, Some(200..=599))
            || matches!(self.entry.status, Some(204 | 205 | 304))
            || self.entry.method == "HEAD"
            || !self.entry.mime_type.as_deref().is_some_and(is_text_mime)
        {
            return Err(UnsupportedResponse);
        }
        self.request_url
            .as_deref()
            .zip(self.response_url.as_deref())
            .ok_or(UnsupportedResponse)
    }
}

#[derive(Default)]
pub(super) struct NetworkDetailStore {
    captures: VecDeque<Capture>,
    generation: u64,
}

impl NetworkDetailStore {
    pub(super) fn clear(&mut self) {
        self.captures.clear();
    }

    pub(super) fn request(&mut self, params: &Value, entry: &NetworkEntry) {
        if entry.request_id.len() > MAX_NETWORK_REQUEST_ID_BYTES {
            return;
        }
        let request_url = policy_url(&entry.url);
        let entry = NetworkEntry {
            url: request_url
                .as_deref()
                .map(|url| url.split(['?', '#']).next().unwrap_or_default().to_owned())
                .unwrap_or_default(),
            method: token(&entry.method).unwrap_or_default(),
            resource_type: entry.resource_type.as_deref().and_then(token),
            request_id: entry.request_id.clone(),
            status: None,
            mime_type: None,
            duration_ms: None,
            failed: false,
            error_text: None,
            timestamp_ms: entry.timestamp_ms,
        };
        self.captures
            .retain(|capture| capture.entry.request_id != entry.request_id);
        if self.captures.len() == MAX_DEVTOOLS_LOG_ENTRIES {
            self.captures.pop_front();
        }
        self.generation = self.generation.wrapping_add(1);
        self.captures.push_back(Capture {
            generation: self.generation,
            entry,
            request_headers: safe_headers(&params["request"]["headers"], REQUEST_HEADERS),
            response_headers: BTreeMap::new(),
            request_url,
            response_url: None,
            started: (params["timestamp"].as_f64(), Instant::now()),
            finished: false,
            decoded_bytes: 0,
        });
    }

    pub(super) fn update(&mut self, method: &str, params: &Value) {
        let Some(id) = params["requestId"].as_str() else {
            return;
        };
        let Some(capture) = self
            .captures
            .iter_mut()
            .rev()
            .find(|capture| capture.entry.request_id == id && !capture.finished)
        else {
            return;
        };
        match method {
            "Network.responseReceived" => {
                let response = &params["response"];
                capture.entry.status = response["status"]
                    .as_u64()
                    .and_then(|status| u16::try_from(status).ok());
                capture.entry.mime_type = response["mimeType"].as_str().and_then(token);
                capture.response_headers = safe_headers(&response["headers"], RESPONSE_HEADERS);
                capture.response_url = response["url"].as_str().and_then(policy_url);
                if capture.entry.resource_type.is_none() {
                    capture.entry.resource_type = params["type"].as_str().and_then(token);
                }
            }
            "Network.dataReceived" => {
                capture.decoded_bytes = capture.decoded_bytes.saturating_add(
                    params["dataLength"]
                        .as_u64()
                        .and_then(|len| usize::try_from(len).ok())
                        .unwrap_or(MAX_CAPTURED_BODY_BYTES + 1),
                );
                return;
            }
            "Network.loadingFinished" => {
                capture.finished = true;
                capture.decoded_bytes = capture.decoded_bytes.max(
                    params["encodedDataLength"]
                        .as_u64()
                        .and_then(|len| usize::try_from(len).ok())
                        .unwrap_or_default(),
                );
            }
            "Network.loadingFailed" => {
                capture.finished = true;
                capture.entry.failed = true;
                capture.entry.error_text = params["errorText"]
                    .as_str()
                    .and_then(|text| text.strip_prefix("net::"))
                    .and_then(token)
                    .map(|name| format!("net::{name}"));
            }
            _ => return,
        }
        capture.entry.duration_ms =
            compute_network_duration_ms(Some(&capture.started), params["timestamp"].as_f64());
    }

    fn get(&self, id: &str) -> Option<&Capture> {
        self.captures
            .iter()
            .rev()
            .find(|capture| capture.entry.request_id == id)
    }
}

impl ChromiumCdpDriver {
    pub(super) async fn inspect_network_request(
        &self,
        hand_id: &HandId,
        query: &NetworkDetailQuery,
        access: &dyn NetworkBodyAccess,
    ) -> SahasraResult<NetworkDetailResponse> {
        self.ensure_open()?;
        query.validate()?;
        let capture = self.captured_request(&query.request_id)?;
        let body = if query.include_body {
            match capture.body_urls() {
                Ok((request_url, response_url)) => {
                    access.authorize(request_url, response_url).await?;
                    self.ensure_same_capture(&capture)?;
                    let result = self
                        .client()
                        .call_with_timeout(
                            "Network.getResponseBody",
                            json!({ "requestId": query.request_id }),
                            BODY_TIMEOUT,
                        )
                        .await;
                    self.ensure_same_capture(&capture)?;
                    result.as_ref().map_or_else(
                        |_| unavailable(NetworkBodyUnavailable::NotRetained),
                        text_body,
                    )
                }
                Err(reason) => unavailable(reason),
            }
        } else {
            NetworkBody::NotRequested
        };
        Ok(NetworkDetailResponse {
            hand_id: hand_id.clone(),
            entry: capture.entry,
            request_headers: capture.request_headers,
            response_headers: capture.response_headers,
            body,
        })
    }

    fn captured_request(&self, request_id: &str) -> SahasraResult<Capture> {
        self.devtools_logs
            .lock()
            .map_err(|_| {
                SahasraError::ProtocolError("network log buffer lock poisoned".to_owned())
            })?
            .network_detail
            .get(request_id)
            .cloned()
            .ok_or(SahasraError::NetworkRequestNotFound)
    }

    fn ensure_same_capture(&self, expected: &Capture) -> SahasraResult<()> {
        if self
            .captured_request(&expected.entry.request_id)?
            .generation
            != expected.generation
        {
            return Err(SahasraError::NetworkRequestNotFound);
        }
        Ok(())
    }
}

fn unavailable(reason: NetworkBodyUnavailable) -> NetworkBody {
    NetworkBody::Unavailable { reason }
}

fn text_body(result: &Value) -> NetworkBody {
    if result["base64Encoded"].as_bool() != Some(false) {
        return unavailable(NetworkBodyUnavailable::UnsupportedResponse);
    }
    let Some(text) = result["body"].as_str() else {
        return unavailable(NetworkBodyUnavailable::NotRetained);
    };
    if text.len() > MAX_CAPTURED_BODY_BYTES {
        return unavailable(NetworkBodyUnavailable::TooLarge);
    }
    NetworkBody::Text {
        text: bounded(text, MAX_NETWORK_BODY_BYTES).to_owned(),
        truncated: text.len() > MAX_NETWORK_BODY_BYTES,
    }
}

fn is_text_mime(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/javascript"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
}

fn bounded(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes)]
}

fn token(text: &str) -> Option<String> {
    (!text.is_empty()
        && text.len() <= 96
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'+' | b'.')))
    .then(|| text.to_owned())
}

fn safe_headers(headers: &Value, allowed: &[&str]) -> BTreeMap<String, String> {
    let Some(headers) = headers.as_object() else {
        return BTreeMap::new();
    };
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name = allowed
                .iter()
                .find(|item| name.eq_ignore_ascii_case(item))?;
            let value = bounded(value.as_str()?, MAX_HEADER_VALUE_BYTES);
            // CDP can combine repeated values with newlines. Expose ordinary single-line values.
            (!value.chars().any(char::is_control)).then(|| ((*name).to_owned(), value.to_owned()))
        })
        .collect()
}

// Only accept canonical HTTP(S) URLs from the target. Strip userinfo before storing
// the bounded URL used for policy checks, and omit queries/fragments from the DTO.
fn policy_url(url: &str) -> Option<String> {
    if url.len() > MAX_URL_BYTES || url.contains('\\') || url.chars().any(char::is_control) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let (authority, suffix) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let authority = authority.rsplit('@').next()?;
    let host: hyper::http::uri::Authority = authority.parse().ok()?;
    if host.host().is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}{suffix}"))
}

#[cfg(test)]
#[path = "network_detail_tests.rs"]
mod tests;
