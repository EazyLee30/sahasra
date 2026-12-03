//! Zero-Browser Script Recorder & Intelligent `ProtocolPipeline` Synthesizer.
//!
//! Records live HTTP/API network traffic from a Full Chromium Hand via Chrome DevTools Protocol
//! (`Network.enable`, `Network.requestWillBeSent`, `Network.responseReceived`,
//! `Network.loadingFinished`, `Network.getResponseBody`) — as well as deterministic exchanges on
//! the simulated backend — then synthesizes a clean, zero-browser [`ProtocolPipelineSpec`] with:
//! - Static-asset & CORS preflight filtering (`.css`, `.js`, images, fonts, `OPTIONS`, etc.)
//! - Hop-by-hop / transient header stripping & static `Authorization: Bearer` templating
//! - Cross-step dynamic JSON variable auto-wiring (`extract_json` + `{{step1_token}}`)
//! - Checkout URL & Order ID payment handoff auto-detection
//! - Authenticated cookie export into the Enclave Vault (`save_enclave_cookies`) for 0-browser replay
//! - Round-trip valid TOML output (`toml::from_str::<ProtocolPipelineSpec>`)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use sahasra_core::{HandId, SahasraError, SahasraResult};
use sahasra_proto::{CdpEvent, ChromiumCdpDriver, CookieRecord};
use sahasra_vault::SessionCheckpoint;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as TokioMutex, broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::backend::ControlPlaneBackend;
use crate::integrations::{NetPolicyGuard, VaultPersistence};
use crate::scheduler::parse_set_cookie_headers;
use crate::scripts::{
    ProtocolPipelineSpec, ProtocolPipelineStep, ScriptKind, ScriptManager, UpsertScriptRequest,
};

/// Default upper bound on captured HTTP exchanges per recording session.
pub const DEFAULT_MAX_RECORDED_ENTRIES: usize = 200;

/// Hard cap on `max_entries` accepted by `POST /v1/hands/{id}/record/start`.
pub const MAX_RECORDED_ENTRIES_CAP: usize = 1_000;

/// Maximum response body size fetched via CDP `Network.getResponseBody` (512 KiB).
pub const MAX_RECORDED_RESPONSE_BODY_BYTES: usize = 512 * 1024;

const CDP_BODY_FETCH_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_COLLECTOR_TIMEOUT: Duration = Duration::from_secs(4);
const DEFAULT_MIN_STATUS: u16 = 200;
const DEFAULT_MAX_STATUS: u16 = 399;

const STATIC_EXTENSIONS: &[&str] = &[
    ".css", ".js", ".mjs", ".png", ".jpg", ".jpeg", ".gif", ".svg", ".ico", ".webp", ".woff",
    ".woff2", ".ttf", ".otf", ".map", ".avif", ".bmp", ".mp4", ".webm", ".mp3", ".wav",
];

const STATIC_RESOURCE_TYPES: &[&str] = &[
    "stylesheet",
    "image",
    "media",
    "font",
    "script",
    "manifest",
    "other",
    "favicon",
    "texttrack",
    "cspviolationreport",
    "preflight",
];

const STRIPPED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
    "accept-encoding",
    "cookie",
    "user-agent",
    "accept-language",
    "cache-control",
    "pragma",
    "dnt",
    "priority",
    "sec-gpc",
    "upgrade-insecure-requests",
    "if-none-match",
    "if-modified-since",
];

const TRIVIAL_AUTOWIRE_LITERALS: &[&str] = &[
    "true",
    "false",
    "null",
    "none",
    "http",
    "https",
    "json",
    "html",
    "text",
    "utf-8",
    "localhost",
    "127.0.0.1",
    "application/json",
    "success",
    "error",
];

const CHECKOUT_URL_KEYS: &[&str] = &[
    "checkout_url",
    "pay_url",
    "payment_url",
    "redirect_url",
    "cashier_url",
];

const ORDER_ID_KEYS: &[&str] = &["order_id", "orderId", "order_no", "trade_no"];

const fn default_true() -> bool {
    true
}

const fn default_max_entries() -> usize {
    DEFAULT_MAX_RECORDED_ENTRIES
}

/// Request payload for `POST /v1/hands/{id}/record/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartScriptRecordingRequest {
    #[serde(default)]
    pub include_hosts: Vec<String>,
    #[serde(default = "default_true")]
    pub ignore_static_assets: bool,
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,
}

impl Default for StartScriptRecordingRequest {
    fn default() -> Self {
        Self {
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: DEFAULT_MAX_RECORDED_ENTRIES,
        }
    }
}

impl StartScriptRecordingRequest {
    /// Normalizes host filters and clamps `max_entries` into `1..=1000`.
    pub fn normalized(self) -> Self {
        let include_hosts = self
            .include_hosts
            .into_iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        let max_entries = self.max_entries.clamp(1, MAX_RECORDED_ENTRIES_CAP);
        Self {
            include_hosts,
            ignore_static_assets: self.ignore_static_assets,
            max_entries,
        }
    }
}

/// Concise preview of a single captured HTTP request exposed by `GET /v1/hands/{id}/record/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedRequestPreview {
    pub seq: usize,
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub captured_at: DateTime<Utc>,
}

/// Live recording state returned by `POST /v1/hands/{id}/record/start` and
/// `GET /v1/hands/{id}/record/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRecordingStatus {
    pub hand_id: HandId,
    pub recording: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub captured_count: usize,
    pub ignored_static_count: usize,
    #[serde(default)]
    pub include_hosts: Vec<String>,
    pub ignore_static_assets: bool,
    pub max_entries: usize,
    #[serde(default)]
    pub captured_requests: Vec<RecordedRequestPreview>,
}

impl ScriptRecordingStatus {
    /// Constructs an idle (not currently recording) status payload for an existing Hand.
    pub fn idle(hand_id: HandId) -> Self {
        Self {
            hand_id,
            recording: false,
            started_at: None,
            captured_count: 0,
            ignored_static_count: 0,
            include_hosts: Vec::new(),
            ignore_static_assets: true,
            max_entries: DEFAULT_MAX_RECORDED_ENTRIES,
            captured_requests: Vec::new(),
        }
    }
}

/// Request payload for `POST /v1/hands/{id}/record/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopScriptRecordingRequest {
    #[serde(default)]
    pub script_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub save_script: bool,
    #[serde(default = "default_true")]
    pub save_cookies_to_vault: bool,
    #[serde(default)]
    pub vault_session_key: Option<String>,
    #[serde(default)]
    pub min_status: Option<u16>,
    #[serde(default)]
    pub max_status: Option<u16>,
}

impl Default for StopScriptRecordingRequest {
    fn default() -> Self {
        Self {
            script_name: None,
            description: None,
            save_script: false,
            save_cookies_to_vault: true,
            vault_session_key: None,
            min_status: None,
            max_status: None,
        }
    }
}

/// Response payload returned by `POST /v1/hands/{id}/record/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopScriptRecordingResponse {
    pub hand_id: HandId,
    pub enclave: String,
    pub captured_count: usize,
    pub synthesized_steps: usize,
    #[serde(default)]
    pub extracted_variables: Vec<String>,
    pub cookies_captured: usize,
    pub cookies_saved_to_vault: bool,
    pub vault_session_key: String,
    pub saved_script_name: Option<String>,
    pub pipeline: ProtocolPipelineSpec,
    pub pipeline_toml: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Complete captured HTTP request/response exchange fed into [`synthesize_pipeline_from_exchanges`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedHttpExchange {
    pub seq: usize,
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub request_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default)]
    pub response_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub captured_at: DateTime<Utc>,
}

impl RecordedHttpExchange {
    /// Builds a concise [`RecordedRequestPreview`] for status polling.
    pub fn to_preview(&self) -> RecordedRequestPreview {
        RecordedRequestPreview {
            seq: self.seq,
            method: self.method.clone(),
            url: self.url.clone(),
            status: self.status,
            content_type: self.content_type.clone(),
            resource_type: self.resource_type.clone(),
            duration_ms: self.duration_ms,
            captured_at: self.captured_at,
        }
    }
}

/// Raw capture output returned by [`ControlPlaneBackend::stop_hand_recording`] before pipeline
/// synthesis, cookie persistence, and optional script registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedRecordingCapture {
    pub hand_id: HandId,
    pub enclave: String,
    pub ignore_static_assets: bool,
    pub exchanges: Vec<RecordedHttpExchange>,
    pub ignored_static_count: usize,
    pub warnings: Vec<String>,
}

/// Controls filtering applied during [`synthesize_pipeline_from_exchanges_with_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SynthesisOptions {
    pub min_status: u16,
    pub max_status: u16,
    pub ignore_static_assets: bool,
}

impl Default for SynthesisOptions {
    fn default() -> Self {
        Self {
            min_status: DEFAULT_MIN_STATUS,
            max_status: DEFAULT_MAX_STATUS,
            ignore_static_assets: true,
        }
    }
}

/// Result of synthesizing a zero-browser [`ProtocolPipelineSpec`] from captured exchanges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedPipelineOutput {
    pub pipeline: ProtocolPipelineSpec,
    pub pipeline_toml: String,
    pub extracted_variables: Vec<String>,
    pub warnings: Vec<String>,
}

/// Returns `true` when an HTTP request represents a static asset or CORS `OPTIONS` preflight
/// that should be omitted when `ignore_static_assets == true`.
pub fn is_static_asset_request(method: &str, url: &str, resource_type: Option<&str>) -> bool {
    if method.trim().eq_ignore_ascii_case("OPTIONS") {
        return true;
    }

    let path_lower = extract_url_path_lower(url);
    if STATIC_EXTENSIONS
        .iter()
        .any(|ext| path_lower.ends_with(ext))
    {
        return true;
    }

    if let Some(rt) = resource_type.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = rt.to_ascii_lowercase();
        if matches!(lower.as_str(), "xhr" | "fetch" | "document") {
            return false;
        }
        if STATIC_RESOURCE_TYPES.contains(&lower.as_str()) {
            return true;
        }
    }

    false
}

/// Returns `true` when `url`'s host matches `include_hosts` (or when `include_hosts` is empty).
pub fn host_matches_include_list(url: &str, include_hosts: &[String]) -> bool {
    if include_hosts.is_empty() {
        return true;
    }
    let Some((host, port)) = NetPolicyGuard::parse_url_host_port(url) else {
        return false;
    };
    let host_port = format!("{host}:{port}");
    include_hosts.iter().any(|raw| {
        let cleaned = raw
            .trim()
            .to_ascii_lowercase()
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .to_owned();
        if cleaned.is_empty() {
            return false;
        }
        host == cleaned || host_port == cleaned || host.ends_with(&format!(".{cleaned}"))
    })
}

fn is_recordable_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

fn extract_url_path_lower(url: &str) -> String {
    let trimmed = url.trim();
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let path_and_more = after_scheme
        .find('/')
        .map_or("", |slash| &after_scheme[slash..]);
    let path_only = path_and_more
        .split(['?', '#'])
        .next()
        .unwrap_or(path_and_more);
    path_only.to_ascii_lowercase()
}

/// Shared bounded recording buffer used by both `LocalDaemonBackend` and `LiveChromiumBackend`.
#[derive(Debug)]
pub(crate) struct RecordingBuffer {
    hand_id: HandId,
    enclave: String,
    started_at: DateTime<Utc>,
    include_hosts: Vec<String>,
    ignore_static_assets: bool,
    max_entries: usize,
    ignored_static_count: usize,
    next_seq: usize,
    exchanges: Vec<RecordedHttpExchange>,
    request_index: HashMap<String, usize>,
    request_start_ts: HashMap<String, f64>,
    truncated_warning_added: bool,
    warnings: Vec<String>,
}

impl RecordingBuffer {
    pub(crate) fn new(hand_id: HandId, enclave: String, req: StartScriptRecordingRequest) -> Self {
        let normalized = req.normalized();
        Self {
            hand_id,
            enclave,
            started_at: Utc::now(),
            include_hosts: normalized.include_hosts,
            ignore_static_assets: normalized.ignore_static_assets,
            max_entries: normalized.max_entries,
            ignored_static_count: 0,
            next_seq: 0,
            exchanges: Vec::new(),
            request_index: HashMap::new(),
            request_start_ts: HashMap::new(),
            truncated_warning_added: false,
            warnings: Vec::new(),
        }
    }

    /// Pushes a complete exchange (used by `LocalDaemonBackend` simulated recording).
    /// Returns `true` if captured, `false` if filtered out or over `max_entries`.
    pub(crate) fn push_exchange(&mut self, mut exchange: RecordedHttpExchange) -> bool {
        if !is_recordable_http_url(&exchange.url) {
            return false;
        }
        if !host_matches_include_list(&exchange.url, &self.include_hosts) {
            return false;
        }
        if self.ignore_static_assets
            && is_static_asset_request(
                &exchange.method,
                &exchange.url,
                exchange.resource_type.as_deref(),
            )
        {
            self.ignored_static_count = self.ignored_static_count.saturating_add(1);
            return false;
        }
        if self.exchanges.len() >= self.max_entries {
            self.record_truncation_warning();
            return false;
        }
        self.next_seq = self.next_seq.saturating_add(1);
        exchange.seq = self.next_seq;
        exchange.method = exchange.method.trim().to_ascii_uppercase();
        self.exchanges.push(exchange);
        true
    }

    pub(crate) fn status(&self) -> ScriptRecordingStatus {
        ScriptRecordingStatus {
            hand_id: self.hand_id.clone(),
            recording: true,
            started_at: Some(self.started_at),
            captured_count: self.exchanges.len(),
            ignored_static_count: self.ignored_static_count,
            include_hosts: self.include_hosts.clone(),
            ignore_static_assets: self.ignore_static_assets,
            max_entries: self.max_entries,
            captured_requests: self
                .exchanges
                .iter()
                .map(RecordedHttpExchange::to_preview)
                .collect(),
        }
    }

    pub(crate) fn into_stopped_capture(self) -> StoppedRecordingCapture {
        StoppedRecordingCapture {
            hand_id: self.hand_id,
            enclave: self.enclave,
            ignore_static_assets: self.ignore_static_assets,
            exchanges: self.exchanges,
            ignored_static_count: self.ignored_static_count,
            warnings: self.warnings,
        }
    }

    fn record_truncation_warning(&mut self) {
        if !self.truncated_warning_added {
            self.truncated_warning_added = true;
            self.warnings.push(format!(
                "recording reached max_entries limit ({}); additional requests were omitted",
                self.max_entries
            ));
        }
    }

    fn on_cdp_request_will_be_sent(&mut self, params: &Value) -> Option<(String, usize, bool)> {
        let request_id = params.get("requestId")?.as_str()?.to_owned();
        let req_obj = params.get("request")?;
        let url = req_obj.get("url")?.as_str()?.trim().to_owned();
        let method = req_obj
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase();
        let resource_type = params
            .get("type")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        // If this event is a redirect continuation for an already tracked requestId, finalize
        // the prior entry with the redirect response metadata first.
        if let Some(redirect) = params.get("redirectResponse")
            && let Some(&prev_idx) = self.request_index.get(&request_id)
            && let Some(prev) = self.exchanges.get_mut(prev_idx)
        {
            apply_cdp_response_object(
                prev,
                redirect,
                None,
                self.request_start_ts.get(&request_id).copied(),
            );
            self.request_index.remove(&request_id);
        }

        if !is_recordable_http_url(&url) {
            return None;
        }
        if !host_matches_include_list(&url, &self.include_hosts) {
            return None;
        }
        if self.ignore_static_assets
            && is_static_asset_request(&method, &url, resource_type.as_deref())
        {
            self.ignored_static_count = self.ignored_static_count.saturating_add(1);
            return None;
        }
        if self.exchanges.len() >= self.max_entries {
            self.record_truncation_warning();
            return None;
        }

        let request_headers = parse_cdp_header_map(req_obj.get("headers"));
        let request_body = req_obj
            .get("postData")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let needs_post_data_fetch = request_body.is_none()
            && req_obj
                .get("hasPostData")
                .and_then(Value::as_bool)
                .unwrap_or(false);

        self.next_seq = self.next_seq.saturating_add(1);
        let idx = self.exchanges.len();
        self.exchanges.push(RecordedHttpExchange {
            seq: self.next_seq,
            method,
            url,
            request_headers,
            request_body,
            status: None,
            response_headers: BTreeMap::new(),
            response_body: None,
            content_type: None,
            resource_type,
            duration_ms: None,
            captured_at: Utc::now(),
        });
        self.request_index.insert(request_id.clone(), idx);
        if let Some(ts) = params.get("timestamp").and_then(Value::as_f64) {
            self.request_start_ts.insert(request_id.clone(), ts);
        }

        Some((request_id, idx, needs_post_data_fetch))
    }

    fn on_cdp_request_extra_info(&mut self, params: &Value) {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let Some(&idx) = self.request_index.get(request_id) else {
            return;
        };
        if let Some(entry) = self.exchanges.get_mut(idx) {
            for (k, v) in parse_cdp_header_map(params.get("headers")) {
                entry.request_headers.entry(k).or_insert(v);
            }
        }
    }

    fn on_cdp_response_received(&mut self, params: &Value) {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let Some(&idx) = self.request_index.get(request_id) else {
            return;
        };
        let Some(resp) = params.get("response") else {
            return;
        };
        let end_ts = params.get("timestamp").and_then(Value::as_f64);
        let start_ts = self.request_start_ts.get(request_id).copied();
        if let Some(entry) = self.exchanges.get_mut(idx) {
            if entry.resource_type.is_none() {
                entry.resource_type = params
                    .get("type")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
            }
            apply_cdp_response_object(entry, resp, end_ts, start_ts);
        }
    }

    fn on_cdp_response_extra_info(&mut self, params: &Value) {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let Some(&idx) = self.request_index.get(request_id) else {
            return;
        };
        if let Some(entry) = self.exchanges.get_mut(idx) {
            for (k, v) in parse_cdp_header_map(params.get("headers")) {
                entry
                    .response_headers
                    .entry(k.to_ascii_lowercase())
                    .and_modify(|existing| {
                        if !existing.contains(&v) {
                            existing.push('\n');
                            existing.push_str(&v);
                        }
                    })
                    .or_insert(v);
            }
        }
    }

    fn on_cdp_loading_finished(&mut self, params: &Value) -> Option<(String, usize)> {
        let request_id = params.get("requestId")?.as_str()?.to_owned();
        let &idx = self.request_index.get(&request_id)?;
        let end_ts = params.get("timestamp").and_then(Value::as_f64);
        let start_ts = self.request_start_ts.get(&request_id).copied();
        let entry = self.exchanges.get_mut(idx)?;
        if let (Some(start), Some(end)) = (start_ts, end_ts) {
            entry.duration_ms = Some(seconds_delta_to_ms(start, end));
        }
        if entry.response_body.is_none() && should_fetch_cdp_body(entry) {
            Some((request_id, idx))
        } else {
            None
        }
    }

    fn pending_body_fetches(&self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        for (req_id, &idx) in &self.request_index {
            if let Some(entry) = self.exchanges.get(idx)
                && entry.response_body.is_none()
                && entry.status.is_some()
                && should_fetch_cdp_body(entry)
            {
                out.push((req_id.clone(), idx));
            }
        }
        out
    }
}

/// Active live Chrome CDP network recording session managed by `LiveChromiumBackend`.
pub(crate) struct LiveCdpRecorderSession {
    buffer: Arc<TokioMutex<RecordingBuffer>>,
    stop_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for LiveCdpRecorderSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveCdpRecorderSession")
            .finish_non_exhaustive()
    }
}

impl LiveCdpRecorderSession {
    pub(crate) async fn start(
        hand_id: HandId,
        enclave: String,
        driver: Arc<ChromiumCdpDriver>,
        req: StartScriptRecordingRequest,
    ) -> SahasraResult<Self> {
        // Subscribe BEFORE Network.enable so no early requests are missed.
        let events_rx = driver.client().subscribe_events();
        driver.client().call("Network.enable", json!({})).await?;

        let buffer = Arc::new(TokioMutex::new(RecordingBuffer::new(hand_id, enclave, req)));
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run_cdp_network_recorder(
            driver,
            events_rx,
            Arc::clone(&buffer),
            stop_rx,
        ));

        Ok(Self {
            buffer,
            stop_tx,
            task,
        })
    }

    pub(crate) async fn status(&self) -> ScriptRecordingStatus {
        self.buffer.lock().await.status()
    }

    pub(crate) async fn stop(self) -> StoppedRecordingCapture {
        let _ = self.stop_tx.send(true);
        let mut task = self.task;
        if tokio::time::timeout(STOP_COLLECTOR_TIMEOUT, &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
        let guard = self.buffer.lock().await;
        StoppedRecordingCapture {
            hand_id: guard.hand_id.clone(),
            enclave: guard.enclave.clone(),
            ignore_static_assets: guard.ignore_static_assets,
            exchanges: guard.exchanges.clone(),
            ignored_static_count: guard.ignored_static_count,
            warnings: guard.warnings.clone(),
        }
    }

    pub(crate) fn abort(&self) {
        let _ = self.stop_tx.send(true);
        self.task.abort();
    }
}

async fn run_cdp_network_recorder(
    driver: Arc<ChromiumCdpDriver>,
    mut events_rx: broadcast::Receiver<CdpEvent>,
    buffer: Arc<TokioMutex<RecordingBuffer>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut body_tasks: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            event = events_rx.recv() => {
                match event {
                    Ok(evt) => {
                        handle_cdp_network_event(&driver, &buffer, &mut body_tasks, &evt).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "CDP script recorder lagged behind event stream");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
        // Reap finished body fetch tasks opportunistically to bound memory.
        while body_tasks.try_join_next().is_some() {}
    }

    // Drain any buffered events that arrived right before stop().
    while let Ok(evt) = events_rx.try_recv() {
        handle_cdp_network_event(&driver, &buffer, &mut body_tasks, &evt).await;
    }

    // Trigger best-effort body fetch for any completed response still missing a body.
    if !driver.client().is_closed() {
        let missing = buffer.lock().await.pending_body_fetches();
        for (req_id, idx) in missing {
            spawn_response_body_fetch(
                Arc::clone(&driver),
                Arc::clone(&buffer),
                req_id,
                idx,
                &mut body_tasks,
            );
        }
    }

    // Wait for all in-flight body fetches up to a tight bounded timeout.
    let _ = tokio::time::timeout(CDP_BODY_FETCH_TIMEOUT, async {
        while body_tasks.join_next().await.is_some() {}
    })
    .await;
}

async fn handle_cdp_network_event(
    driver: &Arc<ChromiumCdpDriver>,
    buffer: &Arc<TokioMutex<RecordingBuffer>>,
    body_tasks: &mut JoinSet<()>,
    evt: &CdpEvent,
) {
    match evt.method.as_str() {
        "Network.requestWillBeSent" => {
            let maybe_post = buffer.lock().await.on_cdp_request_will_be_sent(&evt.params);
            if let Some((req_id, idx, true)) = maybe_post
                && !driver.client().is_closed()
            {
                let drv = Arc::clone(driver);
                let buf = Arc::clone(buffer);
                body_tasks.spawn(async move {
                    if let Ok(val) = drv
                        .client()
                        .call_with_timeout(
                            "Network.getRequestPostData",
                            json!({ "requestId": req_id }),
                            CDP_BODY_FETCH_TIMEOUT,
                        )
                        .await
                        && let Some(post_data) = val.get("postData").and_then(Value::as_str)
                        && let Some(entry) = buf.lock().await.exchanges.get_mut(idx)
                        && entry.request_body.is_none()
                    {
                        entry.request_body =
                            Some(truncate_utf8(post_data, MAX_RECORDED_RESPONSE_BODY_BYTES));
                    }
                });
            }
        }
        "Network.requestWillBeSentExtraInfo" => {
            buffer.lock().await.on_cdp_request_extra_info(&evt.params);
        }
        "Network.responseReceived" => {
            buffer.lock().await.on_cdp_response_received(&evt.params);
        }
        "Network.responseReceivedExtraInfo" => {
            buffer.lock().await.on_cdp_response_extra_info(&evt.params);
        }
        "Network.loadingFinished" => {
            let maybe_fetch = buffer.lock().await.on_cdp_loading_finished(&evt.params);
            if let Some((req_id, idx)) = maybe_fetch
                && !driver.client().is_closed()
            {
                spawn_response_body_fetch(
                    Arc::clone(driver),
                    Arc::clone(buffer),
                    req_id,
                    idx,
                    body_tasks,
                );
            }
        }
        _ => {}
    }
}

fn spawn_response_body_fetch(
    driver: Arc<ChromiumCdpDriver>,
    buffer: Arc<TokioMutex<RecordingBuffer>>,
    req_id: String,
    idx: usize,
    body_tasks: &mut JoinSet<()>,
) {
    body_tasks.spawn(async move {
        let Ok(val) = driver
            .client()
            .call_with_timeout(
                "Network.getResponseBody",
                json!({ "requestId": req_id }),
                CDP_BODY_FETCH_TIMEOUT,
            )
            .await
        else {
            return;
        };
        let Some(raw_body) = val.get("body").and_then(Value::as_str) else {
            return;
        };
        let base64_encoded = val
            .get("base64Encoded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let decoded = if base64_encoded {
            let Ok(bytes) = STANDARD.decode(raw_body.trim()) else {
                return;
            };
            if bytes.len() > MAX_RECORDED_RESPONSE_BODY_BYTES {
                return;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                return;
            };
            text
        } else {
            truncate_utf8(raw_body, MAX_RECORDED_RESPONSE_BODY_BYTES)
        };
        if let Some(entry) = buffer.lock().await.exchanges.get_mut(idx) {
            entry.response_body = Some(decoded);
        }
    });
}

fn apply_cdp_response_object(
    entry: &mut RecordedHttpExchange,
    resp: &Value,
    end_ts: Option<f64>,
    start_ts: Option<f64>,
) {
    if let Some(status) = resp
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|s| u16::try_from(s).ok())
    {
        entry.status = Some(status);
    }
    if let Some(mime) = resp
        .get("mimeType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        entry.content_type = Some(mime.to_owned());
    }
    for (k, v) in parse_cdp_header_map(resp.get("headers")) {
        let lower = k.to_ascii_lowercase();
        if lower == "content-type" && entry.content_type.is_none() {
            entry.content_type = Some(v.clone());
        }
        entry.response_headers.insert(lower, v);
    }
    if let (Some(start), Some(end)) = (start_ts, end_ts) {
        entry.duration_ms = Some(seconds_delta_to_ms(start, end));
    }
}

fn should_fetch_cdp_body(entry: &RecordedHttpExchange) -> bool {
    let Some(mime) = entry.content_type.as_deref() else {
        return true;
    };
    let lower = mime.to_ascii_lowercase();
    let media = lower.split(';').next().unwrap_or(&lower).trim();
    if media.is_empty() {
        return true;
    }
    media.contains("json")
        || media.starts_with("text/")
        || media.contains("xml")
        || media == "application/x-www-form-urlencoded"
}

fn parse_cdp_header_map(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        let rendered = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        out.insert(k.clone(), rendered);
    }
    out
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn seconds_delta_to_ms(start_s: f64, end_s: f64) -> u64 {
    let delta = (end_s - start_s).max(0.0);
    if !delta.is_finite() {
        return 0;
    }
    let ms = (delta * 1_000.0).round();
    if ms >= 1e15 { u64::MAX } else { ms as u64 }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

// -----------------------------------------------------------------------------
// Intelligent Pipeline Synthesizer
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct JsonLeaf {
    dot_path: String,
    leaf_key: String,
    value: String,
}

/// Synthesizes a zero-browser [`ProtocolPipelineSpec`] and round-trip valid TOML from recorded
/// HTTP exchanges using default static-asset filtering and `min_status..=max_status`.
pub fn synthesize_pipeline_from_exchanges(
    exchanges: &[RecordedHttpExchange],
    min_status: u16,
    max_status: u16,
) -> SahasraResult<SynthesizedPipelineOutput> {
    synthesize_pipeline_from_exchanges_with_options(
        exchanges,
        SynthesisOptions {
            min_status,
            max_status,
            ignore_static_assets: true,
        },
    )
}

/// Synthesizes a zero-browser [`ProtocolPipelineSpec`] and round-trip valid TOML with explicit
/// [`SynthesisOptions`].
pub fn synthesize_pipeline_from_exchanges_with_options(
    exchanges: &[RecordedHttpExchange],
    options: SynthesisOptions,
) -> SahasraResult<SynthesizedPipelineOutput> {
    if options.min_status < 100
        || options.max_status > 599
        || options.min_status > options.max_status
    {
        return Err(SahasraError::InvalidConfig(format!(
            "invalid recording status filter range {}..={}",
            options.min_status, options.max_status
        )));
    }

    let mut warnings = Vec::new();
    let mut eligible: Vec<&RecordedHttpExchange> = Vec::new();
    for ex in exchanges {
        if !is_recordable_http_url(&ex.url) {
            continue;
        }
        if options.ignore_static_assets
            && is_static_asset_request(&ex.method, &ex.url, ex.resource_type.as_deref())
        {
            continue;
        }
        let Some(status) = ex.status else {
            warnings.push(format!(
                "skipped incomplete exchange #{} (`{} {}`): no HTTP status recorded",
                ex.seq, ex.method, ex.url
            ));
            continue;
        };
        if status < options.min_status || status > options.max_status {
            continue;
        }
        eligible.push(ex);
    }

    let mut steps: Vec<ProtocolPipelineStep> = Vec::with_capacity(eligible.len());
    let mut parsed_responses: Vec<Option<Value>> = Vec::with_capacity(eligible.len());

    for (idx, ex) in eligible.iter().enumerate() {
        let status = ex.status.unwrap_or(200);
        let (expect_min, expect_max) = if (200..=299).contains(&status) {
            (
                200_u16.max(options.min_status),
                299_u16.min(options.max_status).max(200),
            )
        } else {
            (options.min_status, options.max_status)
        };
        let method = ex.method.trim().to_ascii_uppercase();
        let step_name = build_step_name(idx + 1, &method, &ex.url);
        let headers = sanitize_request_headers(&ex.request_headers);
        let parsed_json = ex
            .response_body
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw.trim()).ok());

        steps.push(ProtocolPipelineStep {
            name: step_name,
            method,
            url: ex.url.clone(),
            body: ex.request_body.clone(),
            expect_status_min: expect_min.min(expect_max),
            expect_status_max: expect_max.max(expect_min),
            timeout_ms: Some(10_000),
            headers,
            extract_json: BTreeMap::new(),
            extract_header: BTreeMap::new(),
            extract_cookie: BTreeMap::new(),
        });
        parsed_responses.push(parsed_json);
    }

    let mut extracted_variables: Vec<String> = Vec::new();

    // 1. Cross-step dynamic JSON variable auto-wiring (runs BEFORE static Bearer redaction so
    //    dynamically issued Bearer tokens wire cleanly as `Bearer {{step1_token}}`).
    autowire_dynamic_variables(&mut steps, &parsed_responses, &mut extracted_variables);

    // 2. Redact any remaining static Authorization secrets into `{{env:AUTH_TOKEN}}`.
    redact_static_authorization_headers(&mut steps, &mut warnings);

    // 3. Payment handoff auto-detection (checkout URL + order ID from final step responses).
    let (handoff_checkout_var, handoff_order_id_var) =
        detect_payment_handoff(&mut steps, &parsed_responses, &mut extracted_variables);

    if steps.is_empty() {
        warnings.push(format!(
            "no eligible HTTP exchanges captured in status range {}..={}",
            options.min_status, options.max_status
        ));
    }

    let pipeline = ProtocolPipelineSpec {
        handoff_checkout_var,
        handoff_order_id_var,
        materialize_browser_on_handoff: true,
        vars: BTreeMap::new(),
        steps,
    };

    let body_toml = toml::to_string_pretty(&pipeline).map_err(|err| {
        SahasraError::Internal(format!(
            "failed to serialize synthesized ProtocolPipelineSpec to TOML: {err}"
        ))
    })?;
    let pipeline_toml = format!("# Generated by Sahasra Zero-Browser Recorder\n{body_toml}");

    Ok(SynthesizedPipelineOutput {
        pipeline,
        pipeline_toml,
        extracted_variables,
        warnings,
    })
}

fn sanitize_request_headers(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut cleaned = BTreeMap::new();
    for (name, val) in raw {
        let lower = name.trim().to_ascii_lowercase();
        if should_strip_request_header(&lower) {
            continue;
        }
        let val_trimmed = val.trim();
        if val_trimmed.is_empty() {
            continue;
        }
        cleaned.insert(lower, val_trimmed.to_owned());
    }
    cleaned
}

fn should_strip_request_header(lower_name: &str) -> bool {
    lower_name.is_empty()
        || lower_name.starts_with(':')
        || lower_name.starts_with("sec-ch-")
        || lower_name.starts_with("sec-fetch-")
        || lower_name.starts_with("proxy-")
        || STRIPPED_HEADERS.contains(&lower_name)
}

fn autowire_dynamic_variables(
    steps: &mut [ProtocolPipelineStep],
    parsed_responses: &[Option<Value>],
    extracted_variables: &mut Vec<String>,
) {
    let mut used_var_names: HashSet<String> = HashSet::new();

    for producer_idx in 0..steps.len() {
        let Some(ref json_val) = parsed_responses[producer_idx] else {
            continue;
        };
        let mut leaves = Vec::new();
        collect_json_leaves(json_val, "", &mut leaves);

        // Sort longest value first so specific tokens match before shorter substrings.
        leaves.sort_by(|a, b| {
            b.value
                .len()
                .cmp(&a.value.len())
                .then_with(|| a.dot_path.cmp(&b.dot_path))
        });

        let mut extracted_for_step: HashMap<String, String> = HashMap::new();

        for leaf in leaves {
            if !is_autowire_candidate(&leaf.value) {
                continue;
            }

            let mut matched_any = false;
            for consumer in steps.iter().skip(producer_idx + 1) {
                if step_contains_literal(consumer, &leaf.value) {
                    matched_any = true;
                    break;
                }
            }
            if !matched_any {
                continue;
            }

            let var_name = if let Some(existing) = extracted_for_step.get(&leaf.dot_path) {
                existing.clone()
            } else {
                let candidate =
                    allocate_step_var_name(producer_idx + 1, &leaf.leaf_key, &mut used_var_names);
                steps[producer_idx]
                    .extract_json
                    .insert(candidate.clone(), leaf.dot_path.clone());
                extracted_for_step.insert(leaf.dot_path.clone(), candidate.clone());
                push_unique_var(extracted_variables, &candidate);
                candidate
            };

            let placeholder = format!("{{{{{var_name}}}}}");
            for consumer in steps.iter_mut().skip(producer_idx + 1) {
                replace_literal_in_step(consumer, &leaf.value, &placeholder);
            }
        }
    }
}

fn collect_json_leaves(value: &Value, prefix: &str, out: &mut Vec<JsonLeaf>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key.is_empty() || key.contains('.') {
                    continue;
                }
                let next_path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                match child {
                    Value::String(s) => out.push(JsonLeaf {
                        dot_path: next_path,
                        leaf_key: key.clone(),
                        value: s.clone(),
                    }),
                    Value::Number(n) => out.push(JsonLeaf {
                        dot_path: next_path,
                        leaf_key: key.clone(),
                        value: n.to_string(),
                    }),
                    Value::Object(_) | Value::Array(_) => {
                        collect_json_leaves(child, &next_path, out);
                    }
                    Value::Bool(_) | Value::Null => {}
                }
            }
        }
        Value::Array(items) => {
            for (idx, child) in items.iter().enumerate() {
                let next_path = if prefix.is_empty() {
                    idx.to_string()
                } else {
                    format!("{prefix}.{idx}")
                };
                let leaf_key = prefix
                    .rsplit('.')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("item")
                    .to_owned();
                match child {
                    Value::String(s) => out.push(JsonLeaf {
                        dot_path: next_path,
                        leaf_key,
                        value: s.clone(),
                    }),
                    Value::Number(n) => out.push(JsonLeaf {
                        dot_path: next_path,
                        leaf_key,
                        value: n.to_string(),
                    }),
                    Value::Object(_) | Value::Array(_) => {
                        collect_json_leaves(child, &next_path, out);
                    }
                    Value::Bool(_) | Value::Null => {}
                }
            }
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => {}
    }
}

fn is_autowire_candidate(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.len() < 4 || trimmed.contains("{{") || trimmed.contains("}}") {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !TRIVIAL_AUTOWIRE_LITERALS.contains(&lower.as_str())
}

fn split_url_origin_and_rest(url: &str) -> (&str, &str) {
    let Some(scheme_end) = url.find("://") else {
        return ("", url);
    };
    let after_scheme = scheme_end + 3;
    match url[after_scheme..].find('/') {
        Some(rel_slash) => url.split_at(after_scheme + rel_slash),
        None => (url, ""),
    }
}

fn step_contains_literal(step: &ProtocolPipelineStep, needle: &str) -> bool {
    if step.url == needle {
        return true;
    }
    let (_, url_rest) = split_url_origin_and_rest(&step.url);
    if url_rest.contains(needle) {
        return true;
    }
    if step.headers.values().any(|val| val.contains(needle)) {
        return true;
    }
    step.body
        .as_deref()
        .is_some_and(|body| body.contains(needle))
}

fn replace_literal_in_step(step: &mut ProtocolPipelineStep, needle: &str, replacement: &str) {
    if step.url == needle {
        replacement.clone_into(&mut step.url);
    } else {
        let (origin, rest) = split_url_origin_and_rest(&step.url);
        if rest.contains(needle) {
            let replaced_rest = replace_outside_templates(rest, needle, replacement);
            step.url = format!("{origin}{replaced_rest}");
        }
    }

    for val in step.headers.values_mut() {
        if val.contains(needle) {
            *val = replace_outside_templates(val, needle, replacement);
        }
    }

    if let Some(ref mut body) = step.body
        && body.contains(needle)
    {
        *body = replace_outside_templates(body, needle, replacement);
    }
}

fn replace_outside_templates(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;

    while cursor < haystack.len() {
        if let Some(rel_open) = haystack[cursor..].find("{{") {
            let open_pos = cursor + rel_open;
            out.push_str(&haystack[cursor..open_pos].replace(needle, replacement));
            if let Some(rel_close) = haystack[open_pos + 2..].find("}}") {
                let end_pos = open_pos + 2 + rel_close + 2;
                out.push_str(&haystack[open_pos..end_pos]);
                cursor = end_pos;
            } else {
                out.push_str(&haystack[open_pos..]);
                break;
            }
        } else {
            out.push_str(&haystack[cursor..].replace(needle, replacement));
            break;
        }
    }
    out
}

fn redact_static_authorization_headers(
    steps: &mut [ProtocolPipelineStep],
    warnings: &mut Vec<String>,
) {
    for step in steps {
        if let Some(auth_val) = step.headers.get_mut("authorization") {
            if auth_val.contains("{{") {
                continue;
            }
            let trimmed = auth_val.trim();
            if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                "Bearer {{env:AUTH_TOKEN}}".clone_into(auth_val);
                warnings.push(format!(
                    "step `{}`: templated static Authorization Bearer secret as `Bearer {{{{env:AUTH_TOKEN}}}}`; set AUTH_TOKEN before replay",
                    step.name
                ));
            } else if !trimmed.is_empty() {
                "{{env:AUTH_TOKEN}}".clone_into(auth_val);
                warnings.push(format!(
                    "step `{}`: templated static Authorization header as `{{{{env:AUTH_TOKEN}}}}`; set AUTH_TOKEN before replay",
                    step.name
                ));
            }
        }
    }
}

fn detect_payment_handoff(
    steps: &mut [ProtocolPipelineStep],
    parsed_responses: &[Option<Value>],
    extracted_variables: &mut Vec<String>,
) -> (Option<String>, Option<String>) {
    let mut handoff_checkout_var = None;
    let mut handoff_order_id_var = None;

    for idx in (0..steps.len()).rev() {
        let Some(ref json_val) = parsed_responses[idx] else {
            continue;
        };
        let mut leaves = Vec::new();
        collect_json_leaves(json_val, "", &mut leaves);

        if handoff_checkout_var.is_none()
            && let Some(dot_path) = find_preferred_leaf_path(&leaves, CHECKOUT_URL_KEYS)
        {
            steps[idx]
                .extract_json
                .insert("checkout_url".to_owned(), dot_path);
            push_unique_var(extracted_variables, "checkout_url");
            handoff_checkout_var = Some("checkout_url".to_owned());
        }

        if handoff_order_id_var.is_none()
            && let Some(dot_path) = find_preferred_leaf_path(&leaves, ORDER_ID_KEYS)
        {
            steps[idx]
                .extract_json
                .insert("order_id".to_owned(), dot_path);
            push_unique_var(extracted_variables, "order_id");
            handoff_order_id_var = Some("order_id".to_owned());
        }

        if handoff_checkout_var.is_some() && handoff_order_id_var.is_some() {
            break;
        }
    }

    (handoff_checkout_var, handoff_order_id_var)
}

fn find_preferred_leaf_path(leaves: &[JsonLeaf], preferred_keys: &[&str]) -> Option<String> {
    for wanted in preferred_keys {
        if let Some(found) = leaves
            .iter()
            .find(|leaf| leaf.leaf_key == *wanted && !leaf.value.trim().is_empty())
        {
            return Some(found.dot_path.clone());
        }
    }
    for wanted in preferred_keys {
        if let Some(found) = leaves.iter().find(|leaf| {
            leaf.leaf_key.eq_ignore_ascii_case(wanted) && !leaf.value.trim().is_empty()
        }) {
            return Some(found.dot_path.clone());
        }
    }
    None
}

fn build_step_name(step_num: usize, method: &str, url: &str) -> String {
    let path_lower = extract_url_path_lower(url);
    let segments: Vec<String> = path_lower
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(sanitize_ident)
        .filter(|seg| !seg.is_empty())
        .collect();
    let tail = if segments.is_empty() {
        "root".to_owned()
    } else {
        let start = segments.len().saturating_sub(2);
        segments[start..].join("_")
    };
    let mut name = format!("step{step_num}_{}_{tail}", method.to_ascii_lowercase());
    if name.len() > 48 {
        name.truncate(48);
        while name.ends_with('_') {
            name.pop();
        }
    }
    name
}

fn allocate_step_var_name(step_num: usize, leaf_key: &str, used: &mut HashSet<String>) -> String {
    let clean_key = sanitize_ident(leaf_key);
    let suffix = if clean_key.is_empty() {
        "value".to_owned()
    } else {
        clean_key
    };
    let base = format!("step{step_num}_{suffix}");
    if used.insert(base.clone()) {
        return base;
    }
    let mut counter = 2usize;
    loop {
        let candidate = format!("{base}_{counter}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter = counter.saturating_add(1);
    }
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn push_unique_var(vars: &mut Vec<String>, name: &str) {
    if !vars.iter().any(|existing| existing == name) {
        vars.push(name.to_owned());
    }
}

fn generate_recorded_script_name(hand_id: &HandId) -> String {
    let clean_hand = sanitize_ident(hand_id.as_str()).replace('_', "-");
    let slug = if clean_hand.is_empty() {
        "hand".to_owned()
    } else {
        clean_hand
    };
    format!("recorded-{slug}-{}", Utc::now().timestamp())
}

fn collect_exchange_set_cookies(exchanges: &[RecordedHttpExchange]) -> Vec<CookieRecord> {
    let mut out = Vec::new();
    for ex in exchanges {
        if let Some(raw) = ex.response_headers.get("set-cookie") {
            let lines: Vec<String> = raw
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if !lines.is_empty() {
                let parsed = parse_set_cookie_headers(&ex.url, &lines);
                merge_cookies(&mut out, parsed);
            }
        }
    }
    out
}

const ENCLAVE_COOKIE_VAULT_PREFIX: &str = "__enclave_vault_cookies__:";

/// Persists enclave-level cookies inside the SQLite WAL Vault (`session_checkpoints` table) so
/// zero-browser `ProtocolPipeline` replays survive Hand deletion and daemon restarts.
pub(crate) async fn save_vault_enclave_cookies(
    vault: &VaultPersistence,
    enclave: &str,
    cookies: &[CookieRecord],
) -> SahasraResult<()> {
    let cookies_json = serde_json::to_value(cookies).map_err(|err| {
        SahasraError::VaultError(format!("failed to serialize enclave vault cookies: {err}"))
    })?;
    let checkpoint = SessionCheckpoint::new(
        HandId::new(format!("{ENCLAVE_COOKIE_VAULT_PREFIX}{enclave}")),
        enclave,
        "sahasra://vault-cookies",
        cookies_json,
        json!({}),
        json!({ "kind": "enclave_cookies", "count": cookies.len() }),
    );
    vault.store().save_checkpoint(&checkpoint).await
}

/// Loads persisted enclave-level cookies from the SQLite WAL Vault, if present.
pub(crate) async fn load_vault_enclave_cookies(
    vault: &VaultPersistence,
    enclave: &str,
) -> Vec<CookieRecord> {
    let key = HandId::new(format!("{ENCLAVE_COOKIE_VAULT_PREFIX}{enclave}"));
    match vault.load_hand_checkpoint(&key).await {
        Ok(Some(cp)) => serde_json::from_value(cp.cookies).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Upserts `incoming` cookies into `target`, deduplicating by `(name, domain, path)`.
pub(crate) fn merge_cookies(target: &mut Vec<CookieRecord>, incoming: Vec<CookieRecord>) {
    for cookie in incoming {
        if let Some(existing) = target
            .iter_mut()
            .find(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        {
            *existing = cookie;
        } else {
            target.push(cookie);
        }
    }
}

async fn bridge_recorded_cookies_to_vault(
    backend: &dyn ControlPlaneBackend,
    hand_id: &HandId,
    enclave: &str,
    exchanges: &[RecordedHttpExchange],
    save_cookies_to_vault: bool,
    vault_session_key: &str,
) -> SahasraResult<(usize, bool)> {
    let mut cookies = backend
        .export_hand_cookies(hand_id)
        .await
        .unwrap_or_default();
    merge_cookies(&mut cookies, collect_exchange_set_cookies(exchanges));
    let cookies_captured = cookies.len();
    let cookies_saved_to_vault = if save_cookies_to_vault && !cookies.is_empty() {
        let _ = backend
            .save_enclave_cookies(enclave, cookies.clone())
            .await?;
        if vault_session_key != "default" && vault_session_key != enclave {
            let _ = backend
                .save_enclave_cookies(vault_session_key, cookies)
                .await?;
        }
        true
    } else {
        false
    };
    Ok((cookies_captured, cookies_saved_to_vault))
}

async fn save_recorded_script_if_requested(
    scripts: &ScriptManager,
    hand_id: &HandId,
    req: &StopScriptRecordingRequest,
    synthesized: &SynthesizedPipelineOutput,
) -> SahasraResult<Option<String>> {
    if !req.save_script {
        return Ok(None);
    }
    if synthesized.pipeline.steps.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "cannot save recorded script: no eligible HTTP exchanges were captured".to_owned(),
        ));
    }
    let name = req
        .script_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| generate_recorded_script_name(hand_id), ToOwned::to_owned);
    let description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("Recorded zero-browser pipeline from Hand `{hand_id}`"),
            ToOwned::to_owned,
        );
    let saved = scripts
        .upsert_script(UpsertScriptRequest {
            name,
            kind: ScriptKind::ProtocolPipeline,
            description: Some(description),
            content: Some(synthesized.pipeline_toml.clone()),
            pipeline: Some(synthesized.pipeline.clone()),
            tags: vec!["recorded".to_owned()],
        })
        .await?;
    Ok(Some(saved.name))
}

/// Stops an active recording on `hand_id`, synthesizes the zero-browser [`ProtocolPipelineSpec`],
/// bridges captured cookies into the Enclave Vault when requested, and optionally saves the
/// pipeline into [`ScriptManager`].
pub async fn stop_recording_and_synthesize(
    backend: &dyn ControlPlaneBackend,
    scripts: &ScriptManager,
    hand_id: &HandId,
    req: StopScriptRecordingRequest,
) -> SahasraResult<StopScriptRecordingResponse> {
    let capture = backend.stop_hand_recording(hand_id).await?;
    let min_status = req.min_status.unwrap_or(DEFAULT_MIN_STATUS);
    let max_status = req.max_status.unwrap_or(DEFAULT_MAX_STATUS);

    let synthesized = synthesize_pipeline_from_exchanges_with_options(
        &capture.exchanges,
        SynthesisOptions {
            min_status,
            max_status,
            ignore_static_assets: capture.ignore_static_assets,
        },
    )?;

    let mut warnings = capture.warnings;
    warnings.extend(synthesized.warnings.clone());

    let vault_session_key = req
        .vault_session_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();

    let (cookies_captured, cookies_saved_to_vault) = bridge_recorded_cookies_to_vault(
        backend,
        hand_id,
        &capture.enclave,
        &capture.exchanges,
        req.save_cookies_to_vault,
        &vault_session_key,
    )
    .await?;

    let saved_script_name =
        save_recorded_script_if_requested(scripts, hand_id, &req, &synthesized).await?;

    let synthesized_steps = synthesized.pipeline.steps.len();
    let captured_count = capture.exchanges.len();

    let _ = backend
        .record_system_audit(
            "hand.record.stop".to_owned(),
            capture.enclave.clone(),
            json!({
                "hand_id": hand_id,
                "captured_count": captured_count,
                "synthesized_steps": synthesized_steps,
                "cookies_captured": cookies_captured,
                "cookies_saved_to_vault": cookies_saved_to_vault,
                "vault_session_key": vault_session_key,
                "saved_script_name": saved_script_name,
            }),
        )
        .await;

    Ok(StopScriptRecordingResponse {
        hand_id: capture.hand_id,
        enclave: capture.enclave,
        captured_count,
        synthesized_steps,
        extracted_variables: synthesized.extracted_variables,
        cookies_captured,
        cookies_saved_to_vault,
        vault_session_key,
        saved_script_name,
        pipeline: synthesized.pipeline,
        pipeline_toml: synthesized.pipeline_toml,
        warnings,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
mod tests {
    use super::*;

    #[test]
    fn static_asset_and_host_filters_match_expected_rules() {
        assert!(is_static_asset_request(
            "OPTIONS",
            "https://api.example.com/v1/order",
            Some("Fetch")
        ));
        assert!(is_static_asset_request(
            "GET",
            "https://shop.example.com/app.css?v=1",
            Some("Stylesheet")
        ));
        assert!(is_static_asset_request(
            "GET",
            "https://shop.example.com/bundle.mjs",
            Some("Script")
        ));
        assert!(is_static_asset_request(
            "GET",
            "https://shop.example.com/logo.webp",
            Some("Image")
        ));
        assert!(is_static_asset_request(
            "GET",
            "https://shop.example.com/font.woff2",
            Some("Font")
        ));
        assert!(is_static_asset_request(
            "GET",
            "https://shop.example.com/misc",
            Some("Other")
        ));

        assert!(!is_static_asset_request(
            "GET",
            "https://shop.example.com/api/token",
            Some("Fetch")
        ));
        assert!(!is_static_asset_request(
            "POST",
            "https://shop.example.com/api/order",
            Some("XHR")
        ));
        assert!(!is_static_asset_request(
            "GET",
            "https://shop.example.com/checkout",
            Some("Document")
        ));

        assert!(host_matches_include_list(
            "https://shop.example.com/api",
            &[]
        ));
        assert!(host_matches_include_list(
            "https://api.shop.example.com/order",
            &["shop.example.com".to_owned()]
        ));
        assert!(host_matches_include_list(
            "http://127.0.0.1:8080/api/order",
            &["127.0.0.1:8080".to_owned()]
        ));
        assert!(!host_matches_include_list(
            "https://analytics.other.com/ping",
            &["shop.example.com".to_owned()]
        ));
    }

    #[test]
    fn synthesizer_autowires_variables_strips_headers_templates_bearer_and_roundtrips_toml() {
        let mut h1 = BTreeMap::new();
        h1.insert("Host".to_owned(), "shop.example.com".to_owned());
        h1.insert("Cookie".to_owned(), "sid=secret".to_owned());
        h1.insert("Sec-Fetch-Mode".to_owned(), "cors".to_owned());
        h1.insert("User-Agent".to_owned(), "Mozilla/5.0".to_owned());
        h1.insert("Accept".to_owned(), "application/json".to_owned());
        h1.insert(
            "Authorization".to_owned(),
            "Bearer static-secret-9999".to_owned(),
        );

        let mut h2 = BTreeMap::new();
        h2.insert(":method".to_owned(), "POST".to_owned());
        h2.insert("Content-Type".to_owned(), "application/json".to_owned());
        h2.insert("X-Csrf-Token".to_owned(), "csrf-dyn-882211".to_owned());

        let exchanges = vec![
            RecordedHttpExchange {
                seq: 1,
                method: "GET".to_owned(),
                url: "https://shop.example.com/static/site.css".to_owned(),
                request_headers: BTreeMap::new(),
                request_body: None,
                status: Some(200),
                response_headers: BTreeMap::new(),
                response_body: Some("body{}".to_owned()),
                content_type: Some("text/css".to_owned()),
                resource_type: Some("Stylesheet".to_owned()),
                duration_ms: Some(2),
                captured_at: Utc::now(),
            },
            RecordedHttpExchange {
                seq: 2,
                method: "GET".to_owned(),
                url: "https://shop.example.com/api/token".to_owned(),
                request_headers: h1,
                request_body: None,
                status: Some(200),
                response_headers: BTreeMap::new(),
                response_body: Some(r#"{"ok":true,"data":{"token":"csrf-dyn-882211"}}"#.to_owned()),
                content_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(12),
                captured_at: Utc::now(),
            },
            RecordedHttpExchange {
                seq: 3,
                method: "POST".to_owned(),
                url: "https://shop.example.com/api/order?tok=csrf-dyn-882211".to_owned(),
                request_headers: h2,
                request_body: Some(r#"{"sku":"GPU-5090","csrf":"csrf-dyn-882211"}"#.to_owned()),
                status: Some(200),
                response_headers: BTreeMap::new(),
                response_body: Some(
                    r#"{"data":{"order_id":"ORD-555","checkout_url":"/cashier?o=ORD-555"}}"#
                        .to_owned(),
                ),
                content_type: Some("application/json".to_owned()),
                resource_type: Some("Fetch".to_owned()),
                duration_ms: Some(19),
                captured_at: Utc::now(),
            },
        ];

        let out = synthesize_pipeline_from_exchanges(&exchanges, 200, 399).expect("synthesize");
        assert_eq!(out.pipeline.steps.len(), 2);

        let step1 = &out.pipeline.steps[0];
        assert!(!step1.headers.contains_key("host"));
        assert!(!step1.headers.contains_key("cookie"));
        assert!(!step1.headers.contains_key("sec-fetch-mode"));
        assert!(!step1.headers.contains_key("user-agent"));
        assert_eq!(
            step1.headers.get("accept").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            step1.headers.get("authorization").map(String::as_str),
            Some("Bearer {{env:AUTH_TOKEN}}")
        );
        assert!(
            out.warnings.iter().any(|w| w.contains("AUTH_TOKEN")),
            "expected AUTH_TOKEN warning, got {:?}",
            out.warnings
        );
        assert_eq!(
            step1.extract_json.get("step1_token").map(String::as_str),
            Some("data.token")
        );

        let step2 = &out.pipeline.steps[1];
        assert!(!step2.headers.contains_key(":method"));
        assert_eq!(
            step2.url,
            "https://shop.example.com/api/order?tok={{step1_token}}"
        );
        assert_eq!(
            step2.headers.get("x-csrf-token").map(String::as_str),
            Some("{{step1_token}}")
        );
        assert_eq!(
            step2.body.as_deref(),
            Some(r#"{"sku":"GPU-5090","csrf":"{{step1_token}}"}"#)
        );
        assert_eq!(
            step2.extract_json.get("order_id").map(String::as_str),
            Some("data.order_id")
        );
        assert_eq!(
            step2.extract_json.get("checkout_url").map(String::as_str),
            Some("data.checkout_url")
        );
        assert_eq!(
            out.pipeline.handoff_checkout_var.as_deref(),
            Some("checkout_url")
        );
        assert_eq!(
            out.pipeline.handoff_order_id_var.as_deref(),
            Some("order_id")
        );
        assert!(out.extracted_variables.contains(&"step1_token".to_owned()));
        assert!(out.extracted_variables.contains(&"order_id".to_owned()));
        assert!(out.extracted_variables.contains(&"checkout_url".to_owned()));

        // Guaranteed round-trip TOML parseability!
        assert!(
            out.pipeline_toml
                .starts_with("# Generated by Sahasra Zero-Browser Recorder\n")
        );
        let parsed: ProtocolPipelineSpec =
            toml::from_str(&out.pipeline_toml).expect("roundtrip parse synthesized TOML");
        assert_eq!(parsed, out.pipeline);
    }
}
