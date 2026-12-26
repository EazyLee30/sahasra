//! Pure-Rust, zero-Chromium ultra-lightweight Eco [`BrowserDriver`] backed by
//! native HTTP/1.1 (`hyper` / `hyper-util`), an RFC 6265 cookie jar, per-origin
//! `localStorage` / `sessionStorage`, and a deterministic single-pass HTML-to-AXTree
//! parser feeding [`SnapshotEngine`].

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fmt::Write as _;
use std::io::Read as _;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use encoding_rs::Encoding;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode, Uri, header};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, BrowserEngine, HandId, NetworkEntry, NetworkLogResponse,
    NetworkQuery, SahasraError, SahasraResult, SnapshotRequest, SnapshotResponse,
};
use sahasra_net::{
    EnvProxyConfig, EnvProxyHttpsClient, apply_http_proxy_auth_if_needed,
    build_env_proxy_https_client, build_env_proxy_https_client_with_config, format_error_chain,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, broadcast};
use tracing::debug;

use crate::axtree::{RawAxNode, SnapshotEngine, SnapshotSequence, has_compactable_nodes};
use crate::cdp::{MAX_DEVTOOLS_LOG_ENTRIES, MAX_IFRAMES_PER_SNAPSHOT, filter_network_entries};
use crate::driver::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyInputEvent, NavigationResult,
    PointerInputEvent, ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};

mod multipart;
use multipart::{MultipartForm, UploadFile, UploadOrigin, read_selection};

const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 10;
const DEFAULT_MAX_REDIRECTS: usize = 5;
const DEFAULT_MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_USER_AGENT: &str = concat!("Sahasra-NativeHttpEco/", env!("CARGO_PKG_VERSION"));
const NATIVE_ECO_ESTIMATED_RSS_MB: u64 = 2;
const TOP_DOCUMENT_ID: i64 = 1;

/// Configuration for [`NativeHttpEcoDriver`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NativeHttpEcoConfig {
    /// Maximum time allowed per outbound HTTP request and response body read.
    pub request_timeout: Duration,
    /// Maximum number of HTTP `301`/`302`/`303`/`307`/`308` redirects to follow.
    pub max_redirects: usize,
    /// Maximum response body size in bytes accepted per navigation.
    pub max_body_bytes: usize,
    /// `User-Agent` header transmitted on HTTP requests.
    pub user_agent: String,
}

impl Default for NativeHttpEcoConfig {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS),
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
        }
    }
}

/// Synchronous URL policy callback invoked before every outbound HTTP/HTTPS request
/// (initial navigations, HTTP redirects, link clicks, and form submissions).
///
/// Returning `Err(reason)` blocks the outbound request with [`SahasraError::NetworkBlocked`].
pub type UrlPolicyValidator = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Pure-Rust, zero-Chromium ultra-lightweight Eco [`BrowserDriver`].
///
/// Executes real HTTP/1.1 navigations (`http://`), `data:text/html,...`, and
/// `about:blank` in-process with an estimated ~2 MiB footprint, an RFC 6265
/// cookie jar, per-origin `localStorage` and `sessionStorage`, HTML form
/// submission, and compact AXTree snapshot generation via [`SnapshotEngine`].
pub struct NativeHttpEcoDriver {
    config: NativeHttpEcoConfig,
    proxy_config: Option<EnvProxyConfig>,
    url_policy: Option<UrlPolicyValidator>,
    http_client: EnvProxyHttpsClient<Full<Bytes>>,
    state: Mutex<NativeDriverState>,
}

impl fmt::Debug for NativeHttpEcoDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeHttpEcoDriver")
            .field("config", &self.config)
            .field("has_url_policy", &self.url_policy.is_some())
            .field("memory_rss_mb", &Self::memory_rss_mb(self))
            .finish_non_exhaustive()
    }
}

impl Default for NativeHttpEcoDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeHttpEcoDriver {
    /// Capture the counters before hibernating or migrating this Hand.
    pub async fn snapshot_sequence(&self, hand: &HandId) -> SnapshotSequence {
        self.state.lock().await.snapshots.sequence(hand)
    }

    /// Initialize a fresh replacement driver before exposing it to any callers.
    pub async fn continue_snapshot_sequence(&self, hand: &HandId, sequence: SnapshotSequence) {
        self.state
            .lock()
            .await
            .snapshots
            .continue_sequence(hand, sequence);
    }

    /// Creates a new [`NativeHttpEcoDriver`] with [`NativeHttpEcoConfig::default`].
    pub fn new() -> Self {
        Self::with_config(NativeHttpEcoConfig::default())
    }

    /// Creates a new [`NativeHttpEcoDriver`] with explicit `config` and dynamic
    /// environment proxy discovery (`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`).
    pub fn with_config(config: NativeHttpEcoConfig) -> Self {
        let http_client = build_env_proxy_https_client::<Full<Bytes>>();
        Self {
            config,
            proxy_config: None,
            url_policy: None,
            http_client,
            state: Mutex::new(NativeDriverState::new()),
        }
    }

    /// Creates a new [`NativeHttpEcoDriver`] with explicit `config` and an explicit
    /// [`EnvProxyConfig`] (useful for deterministic tests and explicit proxy enclaves).
    pub fn with_proxy_config(config: NativeHttpEcoConfig, proxy_config: EnvProxyConfig) -> Self {
        let http_client =
            build_env_proxy_https_client_with_config::<Full<Bytes>>(proxy_config.clone());
        Self {
            config,
            proxy_config: Some(proxy_config),
            url_policy: None,
            http_client,
            state: Mutex::new(NativeDriverState::new()),
        }
    }

    /// Attaches a URL policy validator callback enforced before every outbound HTTP/HTTPS
    /// request (including initial navigations, redirects, link clicks, and form submissions).
    pub fn with_url_policy(mut self, validator: UrlPolicyValidator) -> Self {
        self.url_policy = Some(validator);
        self
    }

    /// Returns the immutable configuration for this driver.
    pub const fn config(&self) -> &NativeHttpEcoConfig {
        &self.config
    }

    /// Returns the estimated in-process memory footprint in MiB (`Some(2)`).
    pub const fn memory_rss_mb(&self) -> Option<u64> {
        Some(NATIVE_ECO_ESTIMATED_RSS_MB)
    }

    /// Returns `true` if [`BrowserDriver::close`] has been called on this driver.
    pub async fn is_closed(&self) -> bool {
        self.state.lock().await.closed
    }

    /// Parses an HTML document into `(title, Vec<RawAxNode>)` using the pure-Rust
    /// deterministic single-pass scanner.
    pub fn parse_html_to_ax_nodes(html: &str) -> (String, Vec<RawAxNode>) {
        parse_html_to_ax_nodes(html)
    }

    /// Reloads the active URL, refreshes the DOM/AXTree, and invalidates all prior handles.
    pub async fn reload(&self) -> SahasraResult<NavigationResult> {
        let (target_url, fallback_entry) = {
            let st = self.state.lock().await;
            st.ensure_open()?;
            let entry = st
                .history_index
                .and_then(|idx| st.history.get(idx))
                .cloned();
            (st.current_url.clone(), entry)
        };

        if is_fetchable_url(&target_url) {
            let fetched = self.fetch_url(&target_url, Method::GET, None).await?;
            let mut st = self.state.lock().await;
            st.ensure_open()?;
            return Ok(st.commit_fetched_page(&fetched, HistoryCommitMode::ReplaceCurrent));
        }

        let mut st = self.state.lock().await;
        st.ensure_open()?;
        if let Some(entry) = fallback_entry {
            return Ok(st.apply_history_entry(&entry));
        }
        let html = st.current_html.clone();
        let status = st.current_status;
        Ok(st.apply_document(&target_url, &html, status))
    }

    /// Navigates backward one entry in session history and invalidates prior handles.
    pub async fn go_back(&self) -> SahasraResult<NavigationResult> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let Some(idx) = st.history_index else {
            return Err(SahasraError::ProtocolError(
                "cannot go back: navigation history is empty".to_owned(),
            ));
        };
        if idx == 0 {
            return Err(SahasraError::ProtocolError(
                "cannot go back: already at the earliest history entry".to_owned(),
            ));
        }
        let prev_idx = idx - 1;
        let entry = st.history.get(prev_idx).cloned().ok_or_else(|| {
            SahasraError::ProtocolError("cannot go back: history entry unavailable".to_owned())
        })?;
        st.history_index = Some(prev_idx);
        Ok(st.apply_history_entry(&entry))
    }

    /// Navigates forward one entry in session history and invalidates prior handles.
    pub async fn go_forward(&self) -> SahasraResult<NavigationResult> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let Some(idx) = st.history_index else {
            return Err(SahasraError::ProtocolError(
                "cannot go forward: navigation history is empty".to_owned(),
            ));
        };
        let next_idx = idx.saturating_add(1);
        let entry = st.history.get(next_idx).cloned().ok_or_else(|| {
            SahasraError::ProtocolError(
                "cannot go forward: already at the latest history entry".to_owned(),
            )
        })?;
        st.history_index = Some(next_idx);
        Ok(st.apply_history_entry(&entry))
    }

    /// Exports all non-expired cookies currently held by the driver's cookie jar.
    pub async fn export_cookies(&self) -> SahasraResult<Vec<CookieRecord>> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        Ok(st.cookies.all_cookies())
    }

    /// Imports `cookies` into the driver's cookie jar.
    pub async fn import_cookies(&self, cookies: &[CookieRecord]) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let default_host = parse_url(&st.current_url).map(|u| u.host);
        st.cookies.import_records(cookies, default_host.as_deref());
        Ok(())
    }

    /// Exports `sessionStorage` entries for the active page's origin.
    pub async fn export_session_storage(&self) -> SahasraResult<BTreeMap<String, String>> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        Ok(st.session_storage.get(&origin).cloned().unwrap_or_default())
    }

    /// Replaces `sessionStorage` entries for the active page's origin.
    pub async fn import_session_storage(
        &self,
        entries: &BTreeMap<String, String>,
    ) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        st.session_storage.insert(origin, entries.clone());
        Ok(())
    }

    /// Sets a key-value entry in `localStorage` for the active page's origin.
    pub async fn set_local_storage_item(
        &self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        st.local_storage
            .entry(origin)
            .or_default()
            .insert(key.into(), value.into());
        Ok(())
    }

    /// Retrieves a `localStorage` value for `key` under the active page's origin.
    pub async fn get_local_storage_item(&self, key: &str) -> SahasraResult<Option<String>> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        Ok(st
            .local_storage
            .get(&origin)
            .and_then(|map| map.get(key))
            .cloned())
    }

    /// Sets a key-value entry in `sessionStorage` for the active page's origin.
    pub async fn set_session_storage_item(
        &self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        st.session_storage
            .entry(origin)
            .or_default()
            .insert(key.into(), value.into());
        Ok(())
    }

    /// Retrieves a `sessionStorage` value for `key` under the active page's origin.
    pub async fn get_session_storage_item(&self, key: &str) -> SahasraResult<Option<String>> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        Ok(st
            .session_storage
            .get(&origin)
            .and_then(|map| map.get(key))
            .cloned())
    }

    async fn fetch_url(
        &self,
        url: &str,
        method: Method,
        body: Option<RequestBody>,
    ) -> SahasraResult<FetchedPage> {
        let trimmed = url.trim();
        if trimmed.eq_ignore_ascii_case("about:blank") {
            return Ok(FetchedPage {
                final_url: "about:blank".to_owned(),
                status: 200,
                html: String::new(),
            });
        }

        if starts_with_ignore_ascii_case(trimmed, "data:") {
            let html = parse_data_url(trimmed)?;
            return Ok(FetchedPage {
                final_url: trimmed.to_owned(),
                status: 200,
                html,
            });
        }

        self.fetch_http(trimmed, method, body).await
    }

    fn enforce_url_policy(&self, url: &str) -> SahasraResult<()> {
        if let Some(ref validator) = self.url_policy
            && let Err(reason) = validator(url)
        {
            return Err(SahasraError::NetworkBlocked(reason));
        }
        Ok(())
    }

    async fn record_http_network_outcome(
        &self,
        method: &Method,
        url: &str,
        started: Instant,
        timestamp_ms: u64,
        outcome: HttpNetworkOutcome,
    ) {
        let duration_ms = u64::try_from(started.elapsed().as_millis()).ok();
        let mut st = self.state.lock().await;
        if st.closed {
            return;
        }
        st.record_network_entry(
            method.as_str(),
            url,
            outcome.status,
            outcome.mime_type,
            duration_ms,
            outcome.failed,
            outcome.error_text,
            timestamp_ms,
        );
    }

    async fn fetch_http(
        &self,
        initial_url: &str,
        initial_method: Method,
        initial_body: Option<RequestBody>,
    ) -> SahasraResult<FetchedPage> {
        let mut current_url = initial_url.to_owned();
        let mut method = initial_method;
        let mut body = initial_body;

        for redirect_count in 0..=self.config.max_redirects {
            let parsed = validate_http_url(&current_url)?;
            let started = Instant::now();
            let timestamp_ms = now_epoch_ms();

            let response = self
                .dispatch_policy_checked_request(
                    &current_url,
                    &parsed,
                    &method,
                    body.as_ref(),
                    started,
                    timestamp_ms,
                )
                .await?;
            let status = response.status();
            let mime_type = extract_mime_type(response.headers());
            self.capture_response_cookies(&parsed, response.headers())
                .await?;

            if is_redirect_status(status)
                && let Some(loc_val) = response.headers().get(header::LOCATION)
            {
                self.record_http_network_outcome(
                    &method,
                    &current_url,
                    started,
                    timestamp_ms,
                    HttpNetworkOutcome::ok(status.as_u16(), mime_type),
                )
                .await;
                (current_url, method, body) = self.resolve_redirect_hop(
                    initial_url,
                    &current_url,
                    status,
                    loc_val,
                    redirect_count,
                    method,
                    body,
                )?;
                continue;
            }

            let html = match self.read_response_body(&current_url, response).await {
                Ok(text) => {
                    self.record_http_network_outcome(
                        &method,
                        &current_url,
                        started,
                        timestamp_ms,
                        HttpNetworkOutcome::ok(status.as_u16(), mime_type),
                    )
                    .await;
                    text
                }
                Err(err) => {
                    self.record_http_network_outcome(
                        &method,
                        &current_url,
                        started,
                        timestamp_ms,
                        HttpNetworkOutcome::failed(
                            Some(status.as_u16()),
                            mime_type,
                            err.to_string(),
                        ),
                    )
                    .await;
                    return Err(err);
                }
            };
            return Ok(FetchedPage {
                final_url: current_url,
                status: status.as_u16(),
                html,
            });
        }

        Err(SahasraError::ProtocolError(format!(
            "exceeded max_redirects ({}) while navigating to `{initial_url}`",
            self.config.max_redirects
        )))
    }

    async fn dispatch_policy_checked_request(
        &self,
        current_url: &str,
        parsed: &ParsedUrl,
        method: &Method,
        body: Option<&RequestBody>,
        started: Instant,
        timestamp_ms: u64,
    ) -> SahasraResult<hyper::Response<hyper::body::Incoming>> {
        if let Err(err) = self.enforce_url_policy(current_url) {
            self.record_http_network_outcome(
                method,
                current_url,
                started,
                timestamp_ms,
                HttpNetworkOutcome::failed(None, None, err.to_string()),
            )
            .await;
            return Err(err);
        }

        match self
            .send_single_http_request(current_url, parsed, method, body)
            .await
        {
            Ok(resp) => Ok(resp),
            Err(err) => {
                self.record_http_network_outcome(
                    method,
                    current_url,
                    started,
                    timestamp_ms,
                    HttpNetworkOutcome::failed(None, None, err.to_string()),
                )
                .await;
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_redirect_hop(
        &self,
        initial_url: &str,
        current_url: &str,
        status: StatusCode,
        loc_val: &header::HeaderValue,
        redirect_count: usize,
        mut method: Method,
        mut body: Option<RequestBody>,
    ) -> SahasraResult<(String, Method, Option<RequestBody>)> {
        if redirect_count >= self.config.max_redirects {
            return Err(SahasraError::ProtocolError(format!(
                "exceeded max_redirects ({}) while navigating to `{initial_url}`",
                self.config.max_redirects
            )));
        }
        let loc_str = loc_val.to_str().map_err(|err| {
            SahasraError::ProtocolError(format!(
                "invalid Location header from `{current_url}`: {err}"
            ))
        })?;
        let mut next_url = resolve_url(current_url, loc_str)?;
        if !next_url.contains('#') {
            next_url.push_str(split_fragment(current_url).1);
        }
        debug!(
            from = %current_url,
            to = %next_url,
            status = status.as_u16(),
            hop = redirect_count + 1,
            "following HTTP redirect"
        );
        if status == StatusCode::SEE_OTHER
            || ((status == StatusCode::MOVED_PERMANENTLY || status == StatusCode::FOUND)
                && method == Method::POST)
        {
            method = Method::GET;
            body = None;
        }
        Ok((next_url, method, body))
    }

    async fn send_single_http_request(
        &self,
        current_url: &str,
        parsed: &ParsedUrl,
        method: &Method,
        body: Option<&RequestBody>,
    ) -> SahasraResult<hyper::Response<hyper::body::Incoming>> {
        let wire_url = strip_fragment(current_url);
        let uri: Uri = wire_url.parse().map_err(|err| {
            SahasraError::ProtocolError(format!("invalid HTTP URI `{current_url}`: {err}"))
        })?;
        // A retained file body (including a 307/308 replay) must pass this
        // check against the actual request URI, after the ordinary URL policy.
        let direct_client = self.direct_file_client(&uri, body)?;
        let cookie_header = {
            let mut st = self.state.lock().await;
            st.ensure_open()?;
            st.cookies.cookie_header_for(parsed)
        };
        let mut req = self.build_http_request(method, uri, cookie_header, body)?;
        if direct_client.is_none() {
            apply_http_proxy_auth_if_needed(&mut req, self.proxy_config.as_ref());
        }
        let client = direct_client.as_ref().unwrap_or(&self.http_client);
        tokio::time::timeout(self.config.request_timeout, client.request(req))
            .await
            .map_err(|_| {
                SahasraError::ProtocolError(format!(
                    "HTTP request to `{current_url}` timed out after {:?}",
                    self.config.request_timeout
                ))
            })?
            .map_err(|err| {
                SahasraError::ProtocolError(format!(
                    "HTTP request to `{current_url}` failed: {}",
                    format_error_chain(&err)
                ))
            })
    }

    fn direct_file_client(
        &self,
        uri: &Uri,
        body: Option<&RequestBody>,
    ) -> SahasraResult<Option<EnvProxyHttpsClient<Full<Bytes>>>> {
        let Some(origin) = body.and_then(|body| body.file_origin.as_ref()) else {
            return Ok(None);
        };
        origin.check_destination(uri)?;
        if !origin.is_cleartext() {
            return Ok(None);
        }
        // Pin the exact proxy configuration used for the decision. In
        // particular, never reuse a connection pooled by the dynamic client.
        let config = self
            .proxy_config
            .clone()
            .unwrap_or_else(EnvProxyConfig::from_env);
        if !matches!(config.resolve_proxy_for(uri), Ok(None)) {
            return Err(SahasraError::NetworkBlocked(
                "literal-loopback HTTP file uploads require a direct connection".to_owned(),
            ));
        }
        Ok(Some(build_env_proxy_https_client_with_config(config)))
    }

    async fn capture_response_cookies(
        &self,
        parsed: &ParsedUrl,
        headers: &hyper::HeaderMap,
    ) -> SahasraResult<()> {
        let set_cookies: Vec<String> = headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(ToOwned::to_owned))
            .collect();
        if !set_cookies.is_empty() {
            let mut st = self.state.lock().await;
            st.ensure_open()?;
            st.cookies.ingest_set_cookies(parsed, &set_cookies);
        }
        Ok(())
    }

    fn build_http_request(
        &self,
        method: &Method,
        uri: Uri,
        cookie_header: Option<String>,
        body: Option<&RequestBody>,
    ) -> SahasraResult<Request<Full<Bytes>>> {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::USER_AGENT, &self.config.user_agent)
            .header(
                header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(header::ACCEPT_ENCODING, "gzip, deflate");

        if let Some(cookie_val) = cookie_header {
            builder = builder.header(header::COOKIE, cookie_val);
        }

        let payload = if let Some(body) = body {
            builder = builder.header(header::CONTENT_TYPE, body.content_type.as_ref());
            body.bytes.clone()
        } else {
            Bytes::new()
        };

        builder.body(Full::new(payload)).map_err(|err| {
            SahasraError::ProtocolError(format!("failed to construct HTTP request: {err}"))
        })
    }

    async fn read_response_body(
        &self,
        url: &str,
        response: hyper::Response<hyper::body::Incoming>,
    ) -> SahasraResult<String> {
        let max_bytes = self.config.max_body_bytes;
        if let Some(content_len) = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<usize>().ok())
            && content_len > max_bytes
        {
            return Err(SahasraError::ProtocolError(format!(
                "response body from `{url}` ({content_len} bytes) exceeds max_body_bytes ({max_bytes})"
            )));
        }

        let content_encodings = parse_content_encodings(response.headers());
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);

        let mut body = response.into_body();
        let mut buf = Vec::new();
        let read_fut = async {
            while let Some(frame_res) = body.frame().await {
                let frame = frame_res.map_err(|err| {
                    SahasraError::ProtocolError(format!(
                        "failed reading response body from `{url}`: {err}"
                    ))
                })?;
                if let Ok(chunk) = frame.into_data() {
                    if buf.len().saturating_add(chunk.len()) > max_bytes {
                        return Err(SahasraError::ProtocolError(format!(
                            "response body from `{url}` exceeds max_body_bytes ({max_bytes})"
                        )));
                    }
                    buf.extend_from_slice(&chunk);
                }
            }
            Ok::<(), SahasraError>(())
        };

        tokio::time::timeout(self.config.request_timeout, read_fut)
            .await
            .map_err(|_| {
                SahasraError::ProtocolError(format!(
                    "timed out reading response body from `{url}` after {:?}",
                    self.config.request_timeout
                ))
            })??;

        let decompressed = decompress_response_bytes(url, buf, &content_encodings, max_bytes)?;
        Ok(decode_html_bytes(&decompressed, content_type.as_deref()))
    }

    async fn execute_form_submission(&self, plan: FormSubmissionPlan) -> SahasraResult<()> {
        let fetched = match plan.payload {
            FormPayload::Post(body, _multipart_slot) => {
                self.fetch_url(&plan.action_url, Method::POST, Some(body))
                    .await?
            }
            FormPayload::Get(fields) => {
                let encoded = form_urlencoded_encode(&fields);
                let (url, fragment) = split_fragment(&plan.action_url);
                let path = url.split_once('?').map_or(url, |(before, _)| before);
                let target = format!("{path}?{encoded}{fragment}");
                self.fetch_url(&target, Method::GET, None).await?
            }
        };

        let mut st = self.state.lock().await;
        st.ensure_open()?;
        st.commit_fetched_page(&fetched, HistoryCommitMode::Push);
        Ok(())
    }

    async fn execute_single_action(
        &self,
        hand_id: &HandId,
        action: &ActKind,
        eval_results: &mut Vec<Value>,
    ) -> SahasraResult<()> {
        match action {
            ActKind::PointerClick { .. }
            | ActKind::FillDigits { .. }
            | ActKind::WaitForValue { .. } => {
                return Err(SahasraError::TargetNotActionable(
                    "this action requires a Full Chromium Hand".to_owned(),
                ));
            }
            ActKind::Drag { .. } => {
                return Err(rendered_action_required("drag"));
            }
            ActKind::Focus { .. } => {
                return Err(rendered_action_required("focus"));
            }
            ActKind::DoubleClick { .. } => {
                return Err(rendered_action_required("double click"));
            }
            ActKind::WaitMs { ms } => {
                self.state.lock().await.ensure_open()?;
                if *ms > 0 {
                    tokio::time::sleep(Duration::from_millis(*ms)).await;
                }
            }
            ActKind::Navigate { url } => {
                self.navigate(url).await?;
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let submit_plan = {
                    let mut st = self.state.lock().await;
                    st.ensure_open()?;
                    st.apply_type_action(hand_id, handle, text, *submit)?
                };
                if let Some(plan) = submit_plan {
                    self.execute_form_submission(plan).await?;
                }
            }
            ActKind::Click { handle } => {
                let outcome = {
                    let mut st = self.state.lock().await;
                    st.ensure_open()?;
                    st.apply_click_action(hand_id, handle)?
                };
                match outcome {
                    ClickOutcome::Done => {}
                    ClickOutcome::Navigate(target_url) => {
                        self.navigate(&target_url).await?;
                    }
                    ClickOutcome::SubmitForm(plan) => {
                        self.execute_form_submission(plan).await?;
                    }
                }
            }
            ActKind::Key { key } => {
                let submit_plan = {
                    let mut st = self.state.lock().await;
                    st.ensure_open()?;
                    st.apply_key_action(key)?
                };
                if let Some(plan) = submit_plan {
                    self.execute_form_submission(plan).await?;
                }
            }
            ActKind::Eval { expression } => {
                let val = {
                    let mut st = self.state.lock().await;
                    st.ensure_open()?;
                    st.apply_eval_action(expression)?
                };
                eval_results.push(val);
            }
            ActKind::Hover { .. }
            | ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Select { .. }
            | ActKind::Scroll { .. }
            | ActKind::WaitForText { .. }
            | ActKind::WaitForUrl { .. }
            | ActKind::WaitForSelector { .. }
            | ActKind::Upload { .. } => {
                let mut st = self.state.lock().await;
                st.ensure_open()?;
                st.apply_sync_action(hand_id, action)?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl BrowserDriver for NativeHttpEcoDriver {
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities::for_engine(BrowserEngine::NativeHttpEco)
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        {
            let st = self.state.lock().await;
            st.ensure_open()?;
        }
        let fetched = self.fetch_url(url, Method::GET, None).await?;
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        Ok(st.commit_fetched_page(&fetched, HistoryCommitMode::Push))
    }

    async fn current_url(&self) -> SahasraResult<String> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        Ok(st.current_url.clone())
    }

    async fn title(&self) -> SahasraResult<String> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        Ok(st.current_title.clone())
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let url = st.current_url.clone();
        let title = st.current_title.clone();
        let nodes = if let Some(sel) = req
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            st.scoped_nodes_for_selector(sel, req.include_iframes, req.include_text)?
        } else if req.include_iframes {
            st.nodes_with_srcdoc_iframes(req.include_text)
        } else {
            st.current_nodes.clone()
        };
        Ok(st.snapshots.capture(hand_id, &url, &title, &nodes, req))
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        let mut applied = 0usize;
        let mut eval_results = Vec::new();

        for action in &req.actions {
            self.execute_single_action(hand_id, action, &mut eval_results)
                .await?;
            applied += 1;
        }

        let st = self.state.lock().await;
        st.ensure_open()?;
        Ok(ActResponse {
            hand_id: hand_id.clone(),
            applied,
            url: st.current_url.clone(),
            snapshot_rev: st.snapshots.current_rev(hand_id),
            eval_results,
        })
    }

    async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let origin = origin_of(&st.current_url);
        let local_storage = st.local_storage.get(&origin).cloned().unwrap_or_default();
        Ok(StorageSnapshot {
            url: st.current_url.clone(),
            cookies: st.cookies.all_cookies(),
            local_storage,
        })
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        let navigate_target = {
            let mut st = self.state.lock().await;
            st.ensure_open()?;

            let fallback_host = if snapshot.url.is_empty() {
                parse_url(&st.current_url).map(|u| u.host)
            } else {
                parse_url(&snapshot.url).map(|u| u.host)
            };
            st.cookies
                .import_records(&snapshot.cookies, fallback_host.as_deref());

            let target_origin = if snapshot.url.is_empty() {
                origin_of(&st.current_url)
            } else {
                origin_of(&snapshot.url)
            };
            st.local_storage
                .insert(target_origin, snapshot.local_storage.clone());

            if !snapshot.url.is_empty() && snapshot.url != st.current_url {
                if is_fetchable_url(&snapshot.url) {
                    Some(snapshot.url.clone())
                } else {
                    st.current_url.clone_from(&snapshot.url);
                    st.current_title.clear();
                    st.current_html.clear();
                    st.current_status = None;
                    st.current_nodes.clear();
                    st.iframe_frames.clear();
                    st.dom_nodes.clear();
                    st.dom_to_ax_idx.clear();
                    st.elements.clear();
                    st.forms.clear();
                    st.focused_dom_id = None;
                    st.snapshots.invalidate_all();
                    None
                }
            } else {
                None
            }
        };

        if let Some(url) = navigate_target {
            self.navigate(&url).await?;
        }
        Ok(())
    }

    async fn start_screencast(
        &self,
        _cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        self.state.lock().await.ensure_open()?;
        Err(SahasraError::ProtocolError(
            "screencast is not supported by NativeHttpEcoDriver (no visual renderer)".to_owned(),
        ))
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        self.state.lock().await.ensure_open()?;
        Err(SahasraError::ProtocolError(
            "screencast is not supported by NativeHttpEcoDriver".to_owned(),
        ))
    }

    async fn dispatch_pointer_input(&self, _event: PointerInputEvent) -> SahasraResult<()> {
        self.state.lock().await.ensure_open()?;
        Err(SahasraError::ProtocolError(
            "pointer input dispatch is not supported by NativeHttpEcoDriver".to_owned(),
        ))
    }

    async fn dispatch_key_input(&self, _event: KeyInputEvent) -> SahasraResult<()> {
        self.state.lock().await.ensure_open()?;
        Err(SahasraError::ProtocolError(
            "keyboard input dispatch is not supported by NativeHttpEcoDriver".to_owned(),
        ))
    }

    async fn network_logs(
        &self,
        hand_id: &HandId,
        query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let entries = filter_network_entries(&st.network_entries, query);
        let total_captured = st.total_network_captured;
        if query.clear {
            st.network_entries.clear();
            st.total_network_captured = 0;
        }
        Ok(NetworkLogResponse {
            hand_id: hand_id.clone(),
            entries,
            total_captured,
        })
    }

    async fn close(&self) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.closed = true;
        st.current_nodes.clear();
        st.iframe_frames.clear();
        st.dom_nodes.clear();
        st.dom_to_ax_idx.clear();
        st.elements.clear();
        st.forms.clear();
        st.history.clear();
        st.history_index = None;
        st.snapshots.invalidate_all();
        st.cookies.clear();
        st.local_storage.clear();
        st.session_storage.clear();
        st.focused_dom_id = None;
        st.network_entries.clear();
        st.total_network_captured = 0;
        Ok(())
    }
}

/// Parses an HTML document into `(title, Vec<RawAxNode>)` using a zero-dependency,
/// deterministic single-pass scanner.
///
/// Completely skips `<script>`, `<style>`, `<noscript>`, `<template>`, `<svg>`,
/// and HTML comments, decodes standard named and numeric HTML entities, computes
/// ARIA-precedence accessible names, and assigns monotonic `backend_dom_node_id`s.
pub fn parse_html_to_ax_nodes(html: &str) -> (String, Vec<RawAxNode>) {
    let parsed = parse_html_document(html);
    (parsed.title, parsed.nodes)
}

// ============================================================================
// Internal Driver State & Actions
// ============================================================================

#[derive(Debug, Clone)]
struct HistoryEntry {
    url: String,
    html: String,
    http_status: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
enum HistoryCommitMode {
    Push,
    ReplaceCurrent,
}

struct RequestBody {
    bytes: Bytes,
    content_type: Cow<'static, str>,
    file_origin: Option<UploadOrigin>,
}

impl RequestBody {
    fn urlencoded_or_plain(fields: &[(String, String)], plain: bool) -> Self {
        let (encoded, content_type) = if plain {
            let mut output = String::new();
            for (name, value) in fields {
                let _ = write!(output, "{}={}\r\n", crlf(name), crlf(value));
            }
            (output, "text/plain")
        } else {
            (
                form_urlencoded_encode(fields),
                "application/x-www-form-urlencoded",
            )
        };
        Self {
            bytes: Bytes::from(encoded),
            content_type: Cow::Borrowed(content_type),
            file_origin: None,
        }
    }
}

struct HttpNetworkOutcome {
    status: Option<u16>,
    mime_type: Option<String>,
    failed: bool,
    error_text: Option<String>,
}

impl HttpNetworkOutcome {
    const fn ok(status: u16, mime_type: Option<String>) -> Self {
        Self {
            status: Some(status),
            mime_type,
            failed: false,
            error_text: None,
        }
    }

    const fn failed(status: Option<u16>, mime_type: Option<String>, error_text: String) -> Self {
        Self {
            status,
            mime_type,
            failed: true,
            error_text: Some(error_text),
        }
    }
}

#[derive(Debug)]
struct FetchedPage {
    final_url: String,
    status: u16,
    html: String,
}

struct FormSubmissionPlan {
    action_url: String,
    payload: FormPayload,
}

enum FormPayload {
    Get(Vec<(String, String)>),
    Post(RequestBody, Option<OwnedSemaphorePermit>),
}

enum FormFields {
    Text(Vec<(String, String)>),
    Multipart(MultipartForm, OwnedSemaphorePermit),
}

impl FormFields {
    fn write_field(&mut self, name: &str, value: &str) -> SahasraResult<()> {
        match self {
            Self::Text(fields) => {
                fields.push((name.to_owned(), value.to_owned()));
                Ok(())
            }
            Self::Multipart(form, _) => form.write_field(name, value),
        }
    }
}

enum ClickOutcome {
    Done,
    Navigate(String),
    SubmitForm(FormSubmissionPlan),
}

#[derive(Debug, Clone)]
struct ParsedSrcdocFrame {
    owner_dom_idx: usize,
    label: String,
    nodes: Vec<RawAxNode>,
    visible_text: String,
}

#[derive(Debug)]
struct NativeDriverState {
    current_url: String,
    current_title: String,
    current_html: String,
    current_status: Option<u16>,
    document_base_url: String,
    current_nodes: Vec<RawAxNode>,
    iframe_frames: Vec<ParsedSrcdocFrame>,
    dom_nodes: Vec<DomNode>,
    dom_to_ax_idx: HashMap<usize, usize>,
    elements: HashMap<i64, InteractiveElementMeta>,
    forms: HashMap<usize, FormMeta>,
    multipart_slot: Arc<Semaphore>,
    focused_dom_id: Option<i64>,
    history: Vec<HistoryEntry>,
    history_index: Option<usize>,
    snapshots: SnapshotEngine,
    cookies: CookieJar,
    local_storage: BTreeMap<String, BTreeMap<String, String>>,
    session_storage: BTreeMap<String, BTreeMap<String, String>>,
    network_entries: VecDeque<NetworkEntry>,
    total_network_captured: usize,
    next_network_req_seq: u64,
    next_nav_seq: u64,
    closed: bool,
}

impl NativeDriverState {
    fn new() -> Self {
        Self {
            current_url: "about:blank".to_owned(),
            current_title: String::new(),
            current_html: String::new(),
            current_status: Some(200),
            document_base_url: "about:blank".to_owned(),
            current_nodes: Vec::new(),
            iframe_frames: Vec::new(),
            dom_nodes: Vec::new(),
            dom_to_ax_idx: HashMap::new(),
            elements: HashMap::new(),
            forms: HashMap::new(),
            multipart_slot: Arc::new(Semaphore::new(1)),
            focused_dom_id: None,
            history: Vec::new(),
            history_index: None,
            snapshots: SnapshotEngine::new(),
            cookies: CookieJar::default(),
            local_storage: BTreeMap::new(),
            session_storage: BTreeMap::new(),
            network_entries: VecDeque::new(),
            total_network_captured: 0,
            next_network_req_seq: 0,
            next_nav_seq: 0,
            closed: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_network_entry(
        &mut self,
        method: &str,
        url: &str,
        status: Option<u16>,
        mime_type: Option<String>,
        duration_ms: Option<u64>,
        failed: bool,
        error_text: Option<String>,
        timestamp_ms: u64,
    ) {
        self.next_network_req_seq = self.next_network_req_seq.saturating_add(1);
        let entry = NetworkEntry {
            request_id: format!("eco-req-{}", self.next_network_req_seq),
            method: method.to_owned(),
            url: url.to_owned(),
            status,
            mime_type,
            resource_type: Some("Document".to_owned()),
            duration_ms,
            failed,
            error_text,
            timestamp_ms,
        };
        if self.network_entries.len() >= MAX_DEVTOOLS_LOG_ENTRIES {
            self.network_entries.pop_front();
        }
        self.network_entries.push_back(entry);
        self.total_network_captured = self.total_network_captured.saturating_add(1);
    }

    fn ensure_open(&self) -> SahasraResult<()> {
        if self.closed {
            return Err(SahasraError::ProtocolError(
                "NativeHttpEcoDriver is closed".to_owned(),
            ));
        }
        Ok(())
    }

    fn commit_fetched_page(
        &mut self,
        fetched: &FetchedPage,
        mode: HistoryCommitMode,
    ) -> NavigationResult {
        if matches!(fetched.status, 204 | 205) {
            // Both statuses finish the HTTP request without replacing the active document.
            return NavigationResult {
                url: self.current_url.clone(),
                title: self.current_title.clone(),
                http_status: Some(fetched.status),
                ..NavigationResult::default()
            };
        }
        let entry = HistoryEntry {
            url: fetched.final_url.clone(),
            html: fetched.html.clone(),
            http_status: Some(fetched.status),
        };
        match mode {
            HistoryCommitMode::Push => {
                if let Some(idx) = self.history_index {
                    self.history.truncate(idx + 1);
                }
                self.history.push(entry);
                self.history_index = Some(self.history.len() - 1);
            }
            HistoryCommitMode::ReplaceCurrent => {
                if let Some(idx) = self.history_index
                    && let Some(slot) = self.history.get_mut(idx)
                {
                    *slot = entry;
                }
            }
        }
        self.apply_document(&fetched.final_url, &fetched.html, Some(fetched.status))
    }

    fn apply_history_entry(&mut self, entry: &HistoryEntry) -> NavigationResult {
        self.apply_document(&entry.url, &entry.html, entry.http_status)
    }

    fn apply_document(
        &mut self,
        url: &str,
        html: &str,
        http_status: Option<u16>,
    ) -> NavigationResult {
        self.next_nav_seq = self.next_nav_seq.saturating_add(1);
        let nav_seq = self.next_nav_seq;
        let parsed = parse_html_document(html);

        url.clone_into(&mut self.current_url);
        self.current_title = parsed.title;
        html.clone_into(&mut self.current_html);
        self.current_status = http_status;
        self.document_base_url = parsed
            .base_href
            .as_deref()
            .and_then(|href| resolve_document_url(url, href).ok())
            .filter(|base| {
                validate_http_url(base).is_ok() && strip_fragment(base).parse::<Uri>().is_ok()
            })
            .unwrap_or_else(|| url.to_owned());
        self.current_nodes = parsed.nodes;
        self.iframe_frames = parsed.iframe_frames;
        self.dom_nodes = parsed.dom_nodes;
        self.dom_to_ax_idx = parsed.dom_to_ax_idx;
        self.elements = parsed.elements;
        self.forms = parsed.forms;
        self.focused_dom_id = None;
        self.snapshots.invalidate_all();

        NavigationResult {
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            frame_id: Some(format!("native-eco-frame-{nav_seq}")),
            loader_id: Some(format!("native-eco-loader-{nav_seq}")),
            http_status,
        }
    }

    fn find_node_mut(
        &mut self,
        dom_id: Option<i64>,
        role: &str,
        name: &str,
    ) -> Option<&mut RawAxNode> {
        let matches = |node: &RawAxNode| match (dom_id, node.backend_dom_node_id) {
            (Some(a), Some(b)) => a == b,
            _ => node.role.eq_ignore_ascii_case(role) && node.name == name,
        };
        if let Some(node) = self.current_nodes.iter_mut().find(|n| matches(n)) {
            return Some(node);
        }
        for frame in &mut self.iframe_frames {
            if let Some(node) = frame.nodes.iter_mut().find(|n| matches(n)) {
                return Some(node);
            }
        }
        None
    }

    fn set_control_value(&mut self, id: i64, value: String) {
        if let Some(meta) = self.elements.get_mut(&id) {
            meta.value = Some(value.clone());
        }
        if let Some(node) = self.find_node_mut(Some(id), "", "") {
            node.value = Some(value);
        }
    }

    fn apply_type_action(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        text: &str,
        submit: bool,
    ) -> SahasraResult<Option<FormSubmissionPlan>> {
        let meta = self.form_action_control(hand_id, handle, "type")?;
        meta.ensure_value_writable("type", handle)?;
        if meta.select.is_some() {
            self.apply_select_action(hand_id, handle, text)?;
        } else {
            let value = if meta.tag == "textarea" {
                normalize_line_breaks(text)
            } else if let Some(input_type) = meta.single_line_text_input_type() {
                sanitize_input_value(input_type, meta.constraints.multiple_email, text)
            } else {
                return Err(form_action_error(
                    "type",
                    handle,
                    "expected a text input, textarea or select",
                ));
            };
            let id = meta.dom_id;
            self.edit_control_value(id, value);
            self.focused_dom_id = Some(id);
        }

        if submit {
            return self.press_enter();
        }
        Ok(None)
    }

    fn apply_sync_action(&mut self, hand_id: &HandId, action: &ActKind) -> SahasraResult<()> {
        match action {
            ActKind::Fill { handle, text } => self.replace_form_text(hand_id, handle, "fill", text),
            ActKind::Clear { handle } => self.replace_form_text(hand_id, handle, "clear", ""),
            ActKind::Check { handle } => self.set_form_checked(hand_id, handle, true),
            ActKind::Uncheck { handle } => self.set_form_checked(hand_id, handle, false),
            ActKind::Hover { handle } => {
                self.snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                Err(rendered_action_required("hover"))
            }
            ActKind::Select { handle, value } => self.apply_select_action(hand_id, handle, value),
            ActKind::Scroll { handle, .. } => {
                if let Some(h) = handle {
                    self.snapshots.resolve_handle_for_hand(hand_id, h, None)?;
                }
                Err(rendered_action_required("scroll"))
            }
            ActKind::WaitForText { text, absent, .. } => self.check_wait_for_text(text, *absent),
            ActKind::WaitForUrl { pattern, .. } => {
                if !self.current_url.contains(pattern) {
                    return Err(SahasraError::ProtocolError(format!(
                        "WaitForUrl condition unmet in NativeHttpEcoDriver: current URL {:?} does not contain {:?}",
                        self.current_url, pattern
                    )));
                }
                Ok(())
            }
            ActKind::WaitForSelector {
                selector, state, ..
            } => check_static_selector(&self.dom_nodes, selector, *state),
            ActKind::Upload { handle, files } => self.apply_upload_action(hand_id, handle, files),
            _ => Ok(()),
        }
    }

    fn form_action_control(
        &self,
        hand_id: &HandId,
        handle: &str,
        action: &str,
    ) -> SahasraResult<&InteractiveElementMeta> {
        if handle.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "native form action requires a non-empty handle".to_owned(),
            ));
        }
        let resolved = self
            .snapshots
            .resolve_handle_for_hand(hand_id, handle, None)?;
        let meta = resolved
            .backend_dom_node_id
            .and_then(|id| self.elements.get(&id))
            .ok_or_else(|| form_action_error(action, handle, "expected a native form control"))?;
        meta.ensure_actionable()?;
        Ok(meta)
    }

    fn replace_form_text(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        action: &str,
        text: &str,
    ) -> SahasraResult<()> {
        let meta = self.form_action_control(hand_id, handle, action)?;
        let input_type = meta.single_line_text_input_type();
        let fail = |reason| form_action_error(action, handle, reason);
        if input_type.is_none() && meta.tag != "textarea" {
            return Err(fail("expected a text input or textarea"));
        }
        meta.ensure_value_writable(action, handle)?;
        let value = if let Some(input_type) = input_type {
            if text.contains(['\n', '\r']) {
                return Err(fail("single-line text inputs cannot contain line breaks"));
            }
            if input_type == "number" && !text.is_empty() && !has_form_number_syntax(text) {
                return Err(fail("invalid number"));
            }
            let sanitized = sanitize_input_value(input_type, meta.constraints.multiple_email, text);
            if sanitized != text {
                return Err(fail("target cannot retain the requested text"));
            }
            sanitized
        } else {
            normalize_line_breaks(text)
        };
        if meta.value.as_deref() == Some(value.as_str()) {
            return Ok(());
        }
        if meta
            .constraints
            .max_length
            .is_some_and(|max| value.encode_utf16().count() > max)
        {
            return Err(fail("value is longer than maxlength"));
        }
        self.edit_control_value(meta.dom_id, value);
        Ok(())
    }

    fn set_form_checked(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        checked: bool,
    ) -> SahasraResult<()> {
        let action = if checked { "check" } else { "uncheck" };
        let meta = self.form_action_control(hand_id, handle, action)?;
        let id = meta.dom_id;
        let is_radio = checked && meta.is_radio();
        if !meta.is_checkbox() && !is_radio {
            let reason = if checked {
                "expected a native checkbox or radio button"
            } else {
                "expected a native checkbox"
            };
            return Err(form_action_error(action, handle, reason));
        }
        if (meta.value.as_deref() == Some("true")) != checked {
            if is_radio {
                self.select_radio(id);
            } else {
                self.set_control_value(id, checked.to_string());
            }
        }
        Ok(())
    }

    fn apply_upload_action(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        files: &[String],
    ) -> SahasraResult<()> {
        let resolved = self
            .snapshots
            .resolve_handle_for_hand(hand_id, handle, None)?;
        let target = resolved
            .backend_dom_node_id
            .and_then(|id| self.elements.get(&id))
            .and_then(|meta| Some((meta, meta.file_input.as_ref()?)));
        let Some((meta, input)) = target else {
            return Err(form_action_error(
                "upload",
                handle,
                "target element is not an <input type=\"file\"> control",
            ));
        };
        meta.ensure_actionable()?;
        if input.directory {
            return Err(SahasraError::InvalidConfig(
                "directory upload is unsupported in Native HTTP Eco".to_owned(),
            ));
        }
        if !input.multiple && files.len() > 1 {
            return Err(SahasraError::InvalidConfig(
                "upload requires a multiple file input for more than one file".to_owned(),
            ));
        }
        let id = meta.dom_id;
        let other_files = self
            .elements
            .values()
            .filter(|el| el.dom_id != id)
            .filter_map(|el| el.file_input.as_ref())
            .flat_map(|input| &input.selected);
        let selected = read_selection(files, other_files)?;
        let basenames = selected
            .iter()
            .map(UploadFile::name)
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(input) = self
            .elements
            .get_mut(&id)
            .and_then(|meta| meta.file_input.as_mut())
        {
            input.selected = selected;
        }
        self.set_control_value(id, basenames);
        self.focused_dom_id = Some(id);
        Ok(())
    }

    fn apply_select_action(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        value: &str,
    ) -> SahasraResult<()> {
        let meta = self.form_action_control(hand_id, handle, "select")?;
        let Some(select) = &meta.select else {
            return Err(form_action_error(
                "select",
                handle,
                "target element is not a <select> control",
            ));
        };
        meta.ensure_value_writable("select", handle)?;
        let id = meta.dom_id;
        let Some(option) = find_select_option(&select.options, value) else {
            return Err(form_action_error(
                "select",
                handle,
                &format!("no enabled <option> matched {value:?}"),
            ));
        };
        self.choose_option(id, option, false);
        self.focused_dom_id = Some(id);
        Ok(())
    }

    fn choose_option(&mut self, select_id: i64, option: usize, toggle: bool) {
        if let Some(select) = self
            .elements
            .get_mut(&select_id)
            .and_then(|meta| meta.select.as_mut())
        {
            select.choose(option, toggle);
            let value = select.value();
            self.set_control_value(select_id, value);
        }
    }

    fn append_srcdoc_iframe_nodes(
        &self,
        out: &mut Vec<RawAxNode>,
        allowed_owners: Option<&HashSet<usize>>,
        include_text: bool,
    ) {
        for frame in &self.iframe_frames {
            if let Some(owners) = allowed_owners
                && !owners.contains(&frame.owner_dom_idx)
            {
                continue;
            }
            if !has_compactable_nodes(&frame.nodes, include_text) {
                continue;
            }
            out.push(RawAxNode {
                role: "iframe".to_owned(),
                name: frame.label.clone(),
                ..RawAxNode::default()
            });
            out.extend(frame.nodes.iter().cloned());
        }
    }

    fn nodes_with_srcdoc_iframes(&self, include_text: bool) -> Vec<RawAxNode> {
        let mut nodes = self.current_nodes.clone();
        self.append_srcdoc_iframe_nodes(&mut nodes, None, include_text);
        nodes
    }

    fn scoped_nodes_for_selector(
        &self,
        selector: &str,
        include_iframes: bool,
        include_text: bool,
    ) -> SahasraResult<Vec<RawAxNode>> {
        let Some(root_dom_idx) = find_dom_node_by_selector(&self.dom_nodes, selector) else {
            return Err(SahasraError::ProtocolError(format!(
                "snapshot selector `{selector}` matched no element"
            )));
        };
        let mut stack = vec![root_dom_idx];
        let mut visited_dom = HashSet::new();
        let mut ax_indices = HashSet::new();
        while let Some(cur) = stack.pop() {
            if !visited_dom.insert(cur) {
                continue;
            }
            if let Some(&ax_idx) = self.dom_to_ax_idx.get(&cur) {
                ax_indices.insert(ax_idx);
            }
            if let Some(node) = self.dom_nodes.get(cur) {
                for child in &node.children {
                    if let DomChild::Element(child_idx) = child {
                        stack.push(*child_idx);
                    }
                }
            }
        }
        let mut nodes: Vec<RawAxNode> = self
            .current_nodes
            .iter()
            .enumerate()
            .filter(|(idx, _)| ax_indices.contains(idx))
            .map(|(_, node)| node.clone())
            .collect();
        if include_iframes {
            self.append_srcdoc_iframe_nodes(&mut nodes, Some(&visited_dom), include_text);
        }
        Ok(nodes)
    }

    fn check_wait_for_text(&self, text: &str, absent: bool) -> SahasraResult<()> {
        let mut rendered = String::new();
        if !self.current_title.is_empty() {
            rendered.push_str(&self.current_title);
            rendered.push('\n');
        }
        collect_visible_dom_text(&self.dom_nodes, 0, &mut rendered);
        for node in &self.current_nodes {
            if node.hidden || node.ignored {
                continue;
            }
            if !node.name.is_empty() {
                rendered.push('\n');
                rendered.push_str(&node.name);
            }
            if let Some(val) = &node.value
                && !val.is_empty()
            {
                rendered.push('\n');
                rendered.push_str(val);
            }
        }
        for frame in &self.iframe_frames {
            if !frame.visible_text.is_empty() {
                rendered.push('\n');
                rendered.push_str(&frame.visible_text);
            }
            for node in &frame.nodes {
                if node.hidden || node.ignored {
                    continue;
                }
                if !node.name.is_empty() {
                    rendered.push('\n');
                    rendered.push_str(&node.name);
                }
                if let Some(val) = &node.value
                    && !val.is_empty()
                {
                    rendered.push('\n');
                    rendered.push_str(val);
                }
            }
        }
        let found = rendered.contains(text);
        if found == absent {
            let state = if absent {
                "is still present"
            } else {
                "was not found"
            };
            return Err(SahasraError::ProtocolError(format!(
                "WaitForText condition unmet in NativeHttpEcoDriver: text {text:?} {state}"
            )));
        }
        Ok(())
    }

    fn apply_click_action(
        &mut self,
        hand_id: &HandId,
        handle: &str,
    ) -> SahasraResult<ClickOutcome> {
        let resolved = self
            .snapshots
            .resolve_handle_for_hand(hand_id, handle, None)?;
        let dom_id = resolved.backend_dom_node_id;

        if let Some(m) = dom_id.and_then(|id| self.elements.get(&id)) {
            m.ensure_actionable()?;
            if let Some(parent) = m.parent_select_dom_id.and_then(|id| self.elements.get(&id)) {
                parent.ensure_value_writable("click", handle)?;
            }
            self.focused_dom_id = dom_id;
            if let Some(ref href) = m.href {
                let href = href.clone();
                return self.handle_link_click(&href);
            }
            if m.is_checkbox() {
                let checked = m.value.as_deref() == Some("true");
                self.set_control_value(m.dom_id, (!checked).to_string());
                return Ok(ClickOutcome::Done);
            }
            if m.is_radio() {
                self.select_radio(m.dom_id);
                return Ok(ClickOutcome::Done);
            }
            if let Some(select_dom_id) = m.parent_select_dom_id {
                if let Some(select) = self
                    .elements
                    .get(&select_dom_id)
                    .and_then(|meta| meta.select.as_ref())
                    && let Ok(index) = select
                        .options
                        .binary_search_by_key(&m.dom_idx, |option| option.dom_idx)
                {
                    self.choose_option(select_dom_id, index, true);
                    self.focused_dom_id = Some(select_dom_id);
                }
                return Ok(ClickOutcome::Done);
            }
            if m.is_reset_control() {
                if let Some(form_id) = m.form_id {
                    self.reset_form(form_id);
                }
                return Ok(ClickOutcome::Done);
            }
            if m.is_submit_control()
                && let Some(form_id) = m.form_id
                && let Some(plan) = self.build_form_submission(form_id, Some(m))?
            {
                return Ok(ClickOutcome::SubmitForm(plan));
            }
        } else {
            self.focused_dom_id = dom_id;
            if let Some(node) = self.find_node_mut(dom_id, &resolved.node.role, &resolved.node.name)
            {
                match resolved.node.role.as_str() {
                    "checkbox" => {
                        let checked = node.value.as_deref() == Some("true");
                        node.value = Some((!checked).to_string());
                    }
                    "radio" => node.value = Some("true".to_owned()),
                    _ => {}
                }
            }
        }

        Ok(ClickOutcome::Done)
    }

    fn handle_link_click(&mut self, href: &str) -> SahasraResult<ClickOutcome> {
        let trimmed = href.trim();
        if starts_with_ignore_ascii_case(trimmed, "javascript:") {
            return Ok(ClickOutcome::Done);
        }
        let resolved = resolve_document_url(&self.document_base_url, trimmed)?;
        let (resource, fragment) = split_fragment(&resolved);
        if !fragment.is_empty() && resource == strip_fragment(&self.current_url) {
            self.current_url.clone_from(&resolved);
            let entry = HistoryEntry {
                url: resolved,
                html: self.current_html.clone(),
                http_status: self.current_status,
            };
            if let Some(idx) = self.history_index {
                self.history.truncate(idx + 1);
            }
            self.history.push(entry);
            self.history_index = Some(self.history.len() - 1);
            return Ok(ClickOutcome::Done);
        }
        Ok(ClickOutcome::Navigate(resolved))
    }

    fn checked_radio_peer(&self, target: &InteractiveElementMeta) -> Option<i64> {
        let group_name = target
            .name_attr
            .as_deref()
            .filter(|name| !name.is_empty())?;
        self.elements
            .values()
            .find(|other| {
                other.value.as_deref() == Some("true")
                    && other.is_radio()
                    && other.dom_id != target.dom_id
                    && other.document_id == target.document_id
                    && other.form_id == target.form_id
                    && other.name_attr.as_deref() == Some(group_name)
            })
            .map(|meta| meta.dom_id)
    }

    fn select_radio(&mut self, id: i64) {
        if let Some(sibling) = self
            .elements
            .get(&id)
            .and_then(|meta| self.checked_radio_peer(meta))
        {
            self.set_control_value(sibling, "false".to_owned());
        }
        self.set_control_value(id, "true".to_owned());
    }

    fn edit_control_value(&mut self, id: i64, value: String) {
        if let Some(meta) = self.elements.get_mut(&id) {
            meta.user_edited = true;
        }
        self.set_control_value(id, value);
    }

    fn reset_form(&mut self, form_id: usize) {
        let Some(form) = self.forms.get(&form_id) else {
            return;
        };
        for id in &form.entries {
            if let Some(meta) = self.elements.get_mut(id) {
                meta.value.clone_from(&meta.initial_value);
                meta.user_edited = false;
                if let Some(select) = &mut meta.select {
                    select.selected.clone_from(&select.defaults);
                }
                if let Some(input) = &mut meta.file_input {
                    input.selected.clear();
                }
            }
        }

        for node in self.current_nodes.iter_mut().chain(
            self.iframe_frames
                .iter_mut()
                .flat_map(|f| f.nodes.iter_mut()),
        ) {
            if let Some(id) = node.backend_dom_node_id
                && let Some(meta) = self.elements.get(&id)
                && meta.form_id == Some(form_id)
                && matches!(
                    meta.tag.as_str(),
                    "input" | "button" | "textarea" | "select"
                )
            {
                node.value.clone_from(&meta.initial_value);
            }
        }
    }

    fn validate_form(&self, form: &FormMeta) -> SahasraResult<()> {
        let controls = || form.entries.iter().filter_map(|id| self.elements.get(id));
        let mut required_radio_groups = HashSet::new();
        let mut checked_radio_groups = HashSet::new();
        for radio in controls().filter(|meta| meta.is_radio()) {
            if let Some(name) = radio.name_attr.as_deref().filter(|name| !name.is_empty()) {
                if radio.constraints.required {
                    required_radio_groups.insert(name);
                }
                if radio.value.as_deref() == Some("true") {
                    checked_radio_groups.insert(name);
                }
            }
        }

        for meta in controls().filter(|meta| !meta.is_barred_from_validation()) {
            if meta.is_radio() {
                let missing = match meta.name_attr.as_deref().filter(|name| !name.is_empty()) {
                    Some(name) => {
                        required_radio_groups.contains(name) && !checked_radio_groups.contains(name)
                    }
                    None => meta.constraints.required && meta.value.as_deref() != Some("true"),
                };
                if missing {
                    return Err(meta.validation_error("required radio group has no selection"));
                }
            } else {
                meta.validate_value()?;
            }
        }
        Ok(())
    }

    fn build_form_submission(
        &self,
        form_id: usize,
        submitter: Option<&InteractiveElementMeta>,
    ) -> SahasraResult<Option<FormSubmissionPlan>> {
        let form = self.forms.get(&form_id).ok_or_else(|| {
            SahasraError::ProtocolError(format!("form `{form_id}` not found in active document"))
        })?;

        let method = submitter
            .and_then(|m| m.submit_method.as_deref())
            .unwrap_or(&form.method);
        if method.eq_ignore_ascii_case("dialog") {
            return Ok(None);
        }
        if !form.no_validate && !submitter.is_some_and(|meta| meta.submit_no_validate) {
            self.validate_form(form)?;
        }
        let action = submitter
            .and_then(|m| m.submit_action.as_deref())
            .unwrap_or(&form.action);
        let action_url = if action.trim().is_empty() {
            self.current_url.clone()
        } else {
            resolve_document_url(&self.document_base_url, action)?
        };
        validate_http_url(&action_url)?;

        let method_is_post = method.eq_ignore_ascii_case("post");
        let enctype = submitter
            .and_then(|m| m.submit_enctype.as_deref())
            .unwrap_or(&form.enctype);
        let mut fields = if method_is_post && enctype.eq_ignore_ascii_case("multipart/form-data") {
            let permit = Arc::clone(&self.multipart_slot)
                .try_acquire_owned()
                .map_err(|_| {
                    SahasraError::ProtocolError(
                        "another multipart submission is in progress".to_owned(),
                    )
                })?;
            FormFields::Multipart(MultipartForm::new(), permit)
        } else {
            FormFields::Text(Vec::new())
        };
        self.write_successful_controls(form, submitter, &mut fields)?;
        let payload = match fields {
            FormFields::Text(fields) if method_is_post => FormPayload::Post(
                RequestBody::urlencoded_or_plain(
                    &fields,
                    enctype.eq_ignore_ascii_case("text/plain"),
                ),
                None,
            ),
            FormFields::Text(fields) => FormPayload::Get(fields),
            FormFields::Multipart(form, permit) => {
                let file_origin = form
                    .has_files()
                    .then(|| UploadOrigin::for_document(&self.current_url))
                    .transpose()?;
                let (bytes, content_type) = form.finish()?;
                FormPayload::Post(
                    RequestBody {
                        bytes,
                        content_type: Cow::Owned(content_type),
                        file_origin,
                    },
                    Some(permit),
                )
            }
        };
        Ok(Some(FormSubmissionPlan {
            action_url,
            payload,
        }))
    }

    fn write_successful_controls(
        &self,
        form: &FormMeta,
        submitter: Option<&InteractiveElementMeta>,
        fields: &mut FormFields,
    ) -> SahasraResult<()> {
        for id in &form.entries {
            let Some(meta) = self
                .elements
                .get(id)
                .filter(|meta| !meta.disabled && !meta.in_datalist)
            else {
                continue;
            };
            let Some(name) = meta.name_attr.as_ref().filter(|name| !name.is_empty()) else {
                continue;
            };

            if let Some(select) = &meta.select {
                for option in select
                    .selected
                    .iter()
                    .map(|&idx| &select.options[idx])
                    .filter(|option| !option.disabled)
                {
                    fields.write_field(name, &option.value)?;
                }
            } else if meta.is_checkbox() || meta.is_radio() {
                if meta.value.as_deref() == Some("true") {
                    fields.write_field(name, &meta.checked_value)?;
                }
            } else if meta.is_button_like() {
                if submitter.is_some_and(|submitter| submitter.dom_id == *id) {
                    let default = if meta.tag == "input" { "Submit" } else { "" };
                    fields.write_field(name, meta.submit_value.as_deref().unwrap_or(default))?;
                }
            } else if meta.input_type.as_deref() == Some("hidden")
                && name.eq_ignore_ascii_case("_charset_")
            {
                fields.write_field(name, "UTF-8")?;
            } else if let (Some(input), FormFields::Multipart(form, _)) =
                (&meta.file_input, &mut *fields)
            {
                if meta.document_id != TOP_DOCUMENT_ID && !input.selected.is_empty() {
                    return Err(SahasraError::ProtocolError(
                        "multipart file submission from an iframe is unsupported".to_owned(),
                    ));
                }
                form.write_files(name, &input.selected)?;
            } else {
                let value = meta.value.as_deref().unwrap_or_default();
                // Invalid numeric edits represent a bad-input state with an empty
                // submission value, even when validation was explicitly bypassed.
                let value = if meta.input_type.as_deref() == Some("number")
                    && !has_form_number_syntax(value)
                {
                    ""
                } else {
                    value
                };
                fields.write_field(name, value)?;
            }
        }
        Ok(())
    }

    fn apply_key_action(&mut self, key: &str) -> SahasraResult<Option<FormSubmissionPlan>> {
        if key.eq_ignore_ascii_case("Enter") || key.eq_ignore_ascii_case("Return") {
            self.press_enter()
        } else {
            Err(SahasraError::InvalidConfig(
                "Native HTTP Eco only supports Enter for form actions. Use Full Chromium for other keys".to_owned(),
            ))
        }
    }

    fn press_enter(&mut self) -> SahasraResult<Option<FormSubmissionPlan>> {
        let Some(meta) = self.focused_dom_id.and_then(|id| self.elements.get(&id)) else {
            return Ok(None);
        };
        if meta.disabled {
            return Ok(None);
        }
        if meta.tag == "textarea" && !meta.readonly {
            let mut value = meta.value.clone().unwrap_or_default();
            value.push('\n');
            self.edit_control_value(meta.dom_id, value);
            return Ok(None);
        }
        let Some(form_id) = meta.form_id else {
            return Ok(None);
        };
        if meta.is_submit_control() {
            return self.build_form_submission(form_id, Some(meta));
        }
        if !meta.can_submit_implicitly() {
            return Ok(None);
        }
        let Some(form) = self.forms.get(&form_id) else {
            return Ok(None);
        };
        let controls = || form.entries.iter().filter_map(|id| self.elements.get(id));
        if let Some(submitter) = controls().find(|control| control.is_submit_control()) {
            return if submitter.disabled {
                Ok(None)
            } else {
                self.build_form_submission(form_id, Some(submitter))
            };
        }
        if controls()
            .filter(|control| control.can_submit_implicitly())
            .nth(1)
            .is_none()
        {
            return self.build_form_submission(form_id, None);
        }
        Ok(None)
    }

    fn apply_eval_action(&mut self, expression: &str) -> SahasraResult<Value> {
        let trimmed = expression.trim();
        if trimmed.is_empty() {
            return Ok(Value::Null);
        }
        if trimmed.starts_with("throw ") || trimmed.starts_with("throw(") {
            return Err(SahasraError::ProtocolError(format!(
                "NativeHttpEcoDriver eval error: {trimmed}"
            )));
        }

        let origin = origin_of(&self.current_url);
        let mut last_value = Value::Null;
        for stmt in split_js_statements(trimmed) {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            if s.starts_with("throw ") || s.starts_with("throw(") {
                return Err(SahasraError::ProtocolError(format!(
                    "NativeHttpEcoDriver eval error: {s}"
                )));
            }
            last_value = self.eval_single_statement(s, &origin)?;
        }
        Ok(last_value)
    }

    fn eval_single_statement(&mut self, stmt: &str, origin: &str) -> SahasraResult<Value> {
        let normalized = stmt.strip_prefix("window.").unwrap_or(stmt);
        if let Some(rest) = normalized.strip_prefix("localStorage.") {
            return apply_storage_eval(
                self.local_storage.entry(origin.to_owned()).or_default(),
                rest,
                stmt,
            );
        }
        if let Some(rest) = normalized.strip_prefix("sessionStorage.") {
            return apply_storage_eval(
                self.session_storage.entry(origin.to_owned()).or_default(),
                rest,
                stmt,
            );
        }

        match normalized {
            "document.title" => return Ok(Value::String(self.current_title.clone())),
            "location.href" | "document.location.href" | "document.URL" => {
                return Ok(Value::String(self.current_url.clone()));
            }
            "location.origin" | "document.location.origin" => {
                return Ok(Value::String(origin.to_owned()));
            }
            "location.pathname" | "document.location.pathname" => {
                let pathname = parse_url(&self.current_url)
                    .map(|u| u.path)
                    .unwrap_or_default();
                return Ok(Value::String(pathname));
            }
            "location.hostname" | "document.location.hostname" => {
                let hostname = parse_url(&self.current_url)
                    .map(|u| u.host)
                    .unwrap_or_default();
                return Ok(Value::String(hostname));
            }
            "location.host" | "document.location.host" => {
                let host = parse_url(&self.current_url)
                    .map(|u| u.authority())
                    .unwrap_or_default();
                return Ok(Value::String(host));
            }
            "location.protocol" | "document.location.protocol" => {
                let protocol = parse_url(&self.current_url)
                    .map(|u| format!("{}:", u.scheme))
                    .unwrap_or_default();
                return Ok(Value::String(protocol));
            }
            "location.search" | "document.location.search" => {
                let search = parse_url(&self.current_url)
                    .and_then(|u| u.query)
                    .map_or_else(String::new, |q| format!("?{q}"));
                return Ok(Value::String(search));
            }
            "location.hash" | "document.location.hash" => {
                let hash = parse_url(&self.current_url)
                    .and_then(|u| u.fragment)
                    .map_or_else(String::new, |f| format!("#{f}"));
                return Ok(Value::String(hash));
            }
            "document.readyState" => return Ok(Value::String("complete".to_owned())),
            "document.cookie" => {
                let cookie_str = parse_url(&self.current_url)
                    .map(|parsed| self.cookies.document_cookie_for(&parsed))
                    .unwrap_or_default();
                return Ok(Value::String(cookie_str));
            }
            _ => {}
        }

        if let Some(rest) = normalized.strip_prefix("document.cookie")
            && (rest.starts_with('=') || rest.starts_with(char::is_whitespace))
            && let Some(rhs) = rest.trim_start().strip_prefix('=')
        {
            let cookie_line =
                try_parse_js_string_literal(rhs).ok_or_else(|| unsupported_js_eval_error(stmt))?;
            if let Some(parsed) = parse_url(&self.current_url) {
                self.cookies
                    .ingest_set_cookies(&parsed, std::slice::from_ref(&cookie_line));
            }
            return Ok(Value::String(cookie_line));
        }

        if let Some(literal) = try_parse_js_string_literal(stmt) {
            return Ok(Value::String(literal));
        }

        Err(unsupported_js_eval_error(stmt))
    }
}

fn unsupported_js_eval_error(expression: &str) -> SahasraError {
    SahasraError::InvalidConfig(format!(
        "NativeHttpEcoDriver (built-in Eco HTTP mode) has no JavaScript runtime and cannot evaluate `{expression}`; only basic document/location/cookie/storage expressions are supported — use `--engine full` or connect an external Eco CDP engine (Obscura, Moli, or Lightpanda) for arbitrary JavaScript evaluation"
    ))
}

fn rendered_action_required(action: &str) -> SahasraError {
    SahasraError::InvalidConfig(format!(
        "{action} is unsupported in Native HTTP Eco because it requires a rendered page. Use Full Chromium"
    ))
}

fn form_action_error(action: &str, handle: &str, reason: &str) -> SahasraError {
    SahasraError::TargetNotActionable(format!("{action} on handle `{handle}` failed: {reason}"))
}

fn find_select_option(options: &[SelectOption], input: &str) -> Option<usize> {
    let trimmed = input.trim();
    let enabled = || {
        options
            .iter()
            .enumerate()
            .filter(|(_, option)| !option.disabled)
    };
    enabled()
        .find(|(_, option)| option.value == input)
        .or_else(|| enabled().find(|(_, option)| option.label.trim() == trimmed))
        .or_else(|| {
            enabled().find(|(_, option)| {
                option.value.trim().eq_ignore_ascii_case(trimmed)
                    || option.label.trim().eq_ignore_ascii_case(trimmed)
            })
        })
        .map(|(idx, _)| idx)
}

fn apply_storage_eval(
    store: &mut BTreeMap<String, String>,
    call: &str,
    full_stmt: &str,
) -> SahasraResult<Value> {
    let call = call.trim();
    if let Some(inner) = call
        .strip_prefix("getItem(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let args = parse_js_string_args(inner)?;
        if args.len() != 1 {
            return Err(SahasraError::ProtocolError(format!(
                "storage.getItem expects 1 string argument, got {}",
                args.len()
            )));
        }
        return Ok(store
            .get(&args[0])
            .cloned()
            .map_or(Value::Null, Value::String));
    }
    if let Some(inner) = call
        .strip_prefix("setItem(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let args = parse_js_string_args(inner)?;
        if args.len() != 2 {
            return Err(SahasraError::ProtocolError(format!(
                "storage.setItem expects 2 string arguments, got {}",
                args.len()
            )));
        }
        store.insert(args[0].clone(), args[1].clone());
        return Ok(Value::Null);
    }
    if let Some(inner) = call
        .strip_prefix("removeItem(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let args = parse_js_string_args(inner)?;
        if args.len() != 1 {
            return Err(SahasraError::ProtocolError(format!(
                "storage.removeItem expects 1 string argument, got {}",
                args.len()
            )));
        }
        store.remove(&args[0]);
        return Ok(Value::Null);
    }
    if call == "clear()" {
        store.clear();
        return Ok(Value::Null);
    }
    if call == "length" {
        return Ok(serde_json::json!(store.len()));
    }
    Err(unsupported_js_eval_error(full_stmt))
}

fn try_parse_js_string_literal(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let bytes = trimmed.as_bytes();
    let &quote = bytes.first()?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let mut pos = 1usize;
    let mut val = String::new();
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'\\' && pos + 1 < bytes.len() {
            pos += 1;
            match bytes[pos] {
                b'n' => val.push('\n'),
                b'r' => val.push('\r'),
                b't' => val.push('\t'),
                b'\\' => val.push('\\'),
                b'\'' => val.push('\''),
                b'"' => val.push('"'),
                other => val.push(char::from(other)),
            }
            pos += 1;
        } else if b == quote {
            pos += 1;
            return (pos == bytes.len()).then_some(val);
        } else if let Some(ch) = trimmed[pos..].chars().next() {
            val.push(ch);
            pos += ch.len_utf8();
        } else {
            return None;
        }
    }
    None
}

fn split_js_statements(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let bytes = input.as_bytes();

    for (idx, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b';' {
            parts.push(&input[start..idx]);
            start = idx + 1;
        }
    }
    if start < input.len() {
        parts.push(&input[start..]);
    }
    parts
}

fn parse_js_string_args(args_str: &str) -> SahasraResult<Vec<String>> {
    let mut out = Vec::new();
    let bytes = args_str.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let quote = bytes[pos];
        if quote != b'\'' && quote != b'"' {
            return Err(SahasraError::ProtocolError(format!(
                "expected quoted string literal in eval arguments `{args_str}`"
            )));
        }
        pos += 1;
        let mut val = String::new();
        let mut closed = false;
        while pos < bytes.len() {
            let b = bytes[pos];
            if b == b'\\' && pos + 1 < bytes.len() {
                pos += 1;
                match bytes[pos] {
                    b'n' => val.push('\n'),
                    b'r' => val.push('\r'),
                    b't' => val.push('\t'),
                    b'\\' => val.push('\\'),
                    b'\'' => val.push('\''),
                    b'"' => val.push('"'),
                    other => val.push(char::from(other)),
                }
                pos += 1;
            } else if b == quote {
                pos += 1;
                closed = true;
                break;
            } else if let Some(ch) = args_str[pos..].chars().next() {
                val.push(ch);
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if !closed {
            return Err(SahasraError::ProtocolError(format!(
                "unterminated string literal in eval arguments `{args_str}`"
            )));
        }
        out.push(val);
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < bytes.len() {
            if bytes[pos] == b',' {
                pos += 1;
            } else {
                return Err(SahasraError::ProtocolError(format!(
                    "expected `,` between eval arguments in `{args_str}`"
                )));
            }
        }
    }
    Ok(out)
}

// ============================================================================
// HTTP Response Decompression, Charset Sniffing & Network Metadata Helpers
// ============================================================================

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn extract_mime_type(headers: &hyper::HeaderMap) -> Option<String> {
    let raw = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let media = raw.split(';').next()?.trim();
    (!media.is_empty()).then(|| media.to_ascii_lowercase())
}

fn parse_content_encodings(headers: &hyper::HeaderMap) -> Vec<String> {
    let mut encodings = Vec::new();
    for val in headers.get_all(header::CONTENT_ENCODING) {
        if let Ok(raw) = val.to_str() {
            for token in raw.split(',') {
                let norm = token.trim().to_ascii_lowercase();
                if !norm.is_empty() && norm != "identity" {
                    encodings.push(norm);
                }
            }
        }
    }
    encodings
}

enum DecompressError {
    ExceededLimit,
    Io(std::io::Error),
}

fn read_bounded_decompressed<R: std::io::Read>(
    reader: R,
    max_bytes: usize,
) -> Result<Vec<u8>, DecompressError> {
    let cap = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut limited = reader.take(cap);
    let mut out = Vec::new();
    limited.read_to_end(&mut out).map_err(DecompressError::Io)?;
    if out.len() > max_bytes {
        return Err(DecompressError::ExceededLimit);
    }
    Ok(out)
}

fn decompress_response_bytes(
    url: &str,
    mut bytes: Vec<u8>,
    encodings: &[String],
    max_bytes: usize,
) -> SahasraResult<Vec<u8>> {
    if encodings.is_empty() || bytes.is_empty() {
        return Ok(bytes);
    }

    for enc in encodings.iter().rev() {
        bytes = match enc.as_str() {
            "gzip" | "x-gzip" => {
                match read_bounded_decompressed(GzDecoder::new(bytes.as_slice()), max_bytes) {
                    Ok(out) => out,
                    Err(DecompressError::ExceededLimit) => {
                        return Err(SahasraError::ProtocolError(format!(
                            "decompressed gzip response body from `{url}` exceeds max_body_bytes ({max_bytes})"
                        )));
                    }
                    Err(DecompressError::Io(err)) => {
                        return Err(SahasraError::ProtocolError(format!(
                            "failed to decompress gzip response from `{url}`: {err}"
                        )));
                    }
                }
            }
            "deflate" => {
                match read_bounded_decompressed(ZlibDecoder::new(bytes.as_slice()), max_bytes) {
                    Ok(out) => out,
                    Err(DecompressError::ExceededLimit) => {
                        return Err(SahasraError::ProtocolError(format!(
                            "decompressed deflate response body from `{url}` exceeds max_body_bytes ({max_bytes})"
                        )));
                    }
                    Err(DecompressError::Io(zlib_err)) => {
                        match read_bounded_decompressed(
                            DeflateDecoder::new(bytes.as_slice()),
                            max_bytes,
                        ) {
                            Ok(out) => out,
                            Err(DecompressError::ExceededLimit) => {
                                return Err(SahasraError::ProtocolError(format!(
                                    "decompressed deflate response body from `{url}` exceeds max_body_bytes ({max_bytes})"
                                )));
                            }
                            Err(DecompressError::Io(raw_err)) => {
                                return Err(SahasraError::ProtocolError(format!(
                                    "failed to decompress deflate response from `{url}`: zlib={zlib_err}; raw={raw_err}"
                                )));
                            }
                        }
                    }
                }
            }
            "identity" | "" => bytes,
            other => {
                return Err(SahasraError::ProtocolError(format!(
                    "unsupported Content-Encoding `{other}` from `{url}`"
                )));
            }
        };
    }

    Ok(bytes)
}

fn decode_html_bytes(bytes: &[u8], content_type: Option<&str>) -> String {
    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        let (cow, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return cow.into_owned();
    }

    if let Some(ct) = content_type
        && let Some(label) = extract_charset_from_content_type(ct)
        && let Some(enc) = Encoding::for_label(label.as_bytes())
    {
        let (cow, _) = enc.decode_without_bom_handling(bytes);
        return cow.into_owned();
    }

    let sniff_window = &bytes[..bytes.len().min(4096)];
    if let Some(label) = sniff_meta_charset(sniff_window)
        && let Some(enc) = Encoding::for_label(label.as_bytes())
        && enc != encoding_rs::UTF_16LE
        && enc != encoding_rs::UTF_16BE
    {
        let (cow, _) = enc.decode_without_bom_handling(bytes);
        return cow.into_owned();
    }

    String::from_utf8_lossy(bytes).into_owned()
}

fn extract_charset_from_content_type(content_type: &str) -> Option<&str> {
    for part in content_type.split(';') {
        let trimmed = part.trim();
        if let Some((key, raw_val)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("charset")
        {
            let val = raw_val.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn sniff_meta_charset(head_bytes: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    let len = head_bytes.len();
    while pos < len {
        if head_bytes[pos] != b'<' {
            pos += 1;
            continue;
        }
        if head_bytes[pos..].starts_with(b"<!--") {
            pos += 4;
            while pos + 2 < len && &head_bytes[pos..pos + 3] != b"-->" {
                pos += 1;
            }
            pos = (pos + 3).min(len);
            continue;
        }
        if pos + 5 < len
            && head_bytes[pos + 1..pos + 5].eq_ignore_ascii_case(b"meta")
            && (head_bytes[pos + 5].is_ascii_whitespace() || head_bytes[pos + 5] == b'/')
        {
            let mut tag_end = pos + 5;
            let mut quote: Option<u8> = None;
            while tag_end < len {
                let b = head_bytes[tag_end];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    break;
                }
                tag_end += 1;
            }
            if tag_end >= len {
                break;
            }
            let attr_slice = String::from_utf8_lossy(&head_bytes[pos + 5..tag_end]);
            let attrs = parse_meta_tag_attrs(&attr_slice);
            if let Some(charset) = attrs
                .get("charset")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                return Some(charset.to_owned());
            }
            if attrs
                .get("http-equiv")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("content-type"))
                && let Some(content) = attrs.get("content")
                && let Some(charset) = extract_charset_from_content_type(content)
            {
                return Some(charset.to_owned());
            }
            pos = tag_end + 1;
            continue;
        }
        pos += 1;
    }
    None
}

fn parse_meta_tag_attrs(raw: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while pos < len {
        while pos < len && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/') {
            pos += 1;
        }
        if pos >= len {
            break;
        }
        let name_start = pos;
        while pos < len
            && !bytes[pos].is_ascii_whitespace()
            && bytes[pos] != b'='
            && bytes[pos] != b'/'
        {
            pos += 1;
        }
        let name = raw[name_start..pos].to_ascii_lowercase();
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let val = if pos < len && bytes[pos] == b'=' {
            pos += 1;
            while pos < len && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < len && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                let quote = bytes[pos];
                pos += 1;
                let val_start = pos;
                while pos < len && bytes[pos] != quote {
                    pos += 1;
                }
                let slice = &raw[val_start..pos];
                if pos < len {
                    pos += 1;
                }
                slice.to_owned()
            } else {
                let val_start = pos;
                while pos < len && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'/' {
                    pos += 1;
                }
                raw[val_start..pos].to_owned()
            }
        } else {
            String::new()
        };
        if !name.is_empty() {
            attrs.insert(name, val);
        }
    }
    attrs
}

// ============================================================================
// URL Parsing, Origin Extraction, Relative Resolution & Data URLs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl ParsedUrl {
    fn authority(&self) -> String {
        let host_part = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match self.port {
            Some(p) => format!("{host_part}:{p}"),
            None => host_part,
        }
    }

    fn origin(&self) -> String {
        let default_port = match self.scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        };
        let host_part = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match self.port {
            Some(p) if Some(p) != default_port => format!("{}://{host_part}:{p}", self.scheme),
            _ => format!("{}://{host_part}", self.scheme),
        }
    }
}

fn is_fetchable_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.eq_ignore_ascii_case("about:blank")
        || starts_with_ignore_ascii_case(trimmed, "data:")
        || starts_with_ignore_ascii_case(trimmed, "http://")
}

fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn validate_http_url(url: &str) -> SahasraResult<ParsedUrl> {
    let parsed = parse_url(url).ok_or_else(|| {
        SahasraError::ProtocolError(format!("invalid or unsupported URL `{url}`"))
    })?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return Err(SahasraError::ProtocolError(format!(
            "unsupported URL scheme `{}` in `{url}` (NativeHttpEcoDriver supports `http://`, `https://`, `data:text/html`, and `about:blank`)",
            parsed.scheme
        )));
    }
    if parsed.host.is_empty() {
        return Err(SahasraError::ProtocolError(format!(
            "HTTP URL `{url}` is missing a host"
        )));
    }
    Ok(parsed)
}

fn parse_url(url: &str) -> Option<ParsedUrl> {
    let trimmed = url.trim();
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    if scheme_raw.is_empty() || !is_valid_scheme(scheme_raw) {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();

    let (without_frag, fragment) = match rest.split_once('#') {
        Some((before, frag)) => (before, Some(frag.to_owned())),
        None => (rest, None),
    };
    let (without_query, query) = match without_frag.split_once('?') {
        Some((before, q)) => (before, Some(q.to_owned())),
        None => (without_frag, None),
    };
    let (authority_raw, path_raw) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, "/"),
    };

    let host_port = authority_raw
        .rsplit_once('@')
        .map_or(authority_raw, |(_, hp)| hp);
    if host_port.is_empty() {
        return None;
    }

    let (host, port) = if let Some(bracket_rest) = host_port.strip_prefix('[') {
        let (ipv6, after) = bracket_rest.split_once(']')?;
        let port = if let Some(port_str) = after.strip_prefix(':') {
            Some(port_str.parse::<u16>().ok()?)
        } else if after.is_empty() {
            None
        } else {
            return None;
        };
        (ipv6.to_ascii_lowercase(), port)
    } else if let Some((h, port_str)) = host_port.rsplit_once(':') {
        if port_str.is_empty() {
            (h.to_ascii_lowercase(), None)
        } else {
            (h.to_ascii_lowercase(), Some(port_str.parse::<u16>().ok()?))
        }
    } else {
        (host_port.to_ascii_lowercase(), None)
    };

    if host.is_empty() {
        return None;
    }

    Some(ParsedUrl {
        scheme,
        host,
        port,
        path: if path_raw.is_empty() {
            "/".to_owned()
        } else {
            path_raw.to_owned()
        },
        query,
        fragment,
    })
}

fn is_valid_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn has_explicit_scheme(reference: &str) -> bool {
    let Some((scheme, _)) = reference.split_once(':') else {
        return false;
    };
    is_valid_scheme(scheme)
}

fn origin_of(url: &str) -> String {
    match parse_url(url) {
        Some(parsed) if parsed.scheme == "http" || parsed.scheme == "https" => parsed.origin(),
        _ => "null".to_owned(),
    }
}

fn strip_fragment(url: &str) -> &str {
    split_fragment(url).0
}

fn split_fragment(url: &str) -> (&str, &str) {
    url.find('#').map_or((url, ""), |pos| url.split_at(pos))
}

fn resolve_document_url(base: &str, reference: &str) -> SahasraResult<String> {
    // HTML URL attributes may contain spaces and UTF-8. Keep the existing URL
    // validation and policy checks on the resolved request URL.
    let mut encoded = String::with_capacity(reference.len());
    for byte in reference.trim().bytes() {
        match byte {
            b'\t' | b'\n' | b'\r' => {}
            0..=b' ' | 127..=255 | b'"' | b'<' | b'>' | b'`' => {
                let _ = write!(encoded, "%{byte:02X}");
            }
            _ => encoded.push(char::from(byte)),
        }
    }
    resolve_url(base, &encoded)
}

fn resolve_url(base: &str, reference: &str) -> SahasraResult<String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Ok(strip_fragment(base).to_owned());
    }
    if has_explicit_scheme(reference) {
        return Ok(reference.to_owned());
    }
    if reference.starts_with('#') {
        return Ok(format!("{}{reference}", strip_fragment(base)));
    }

    let base_parsed = parse_url(base).ok_or_else(|| {
        SahasraError::ProtocolError(format!(
            "cannot resolve relative URL `{reference}` against non-hierarchical base `{base}`"
        ))
    })?;

    if reference.starts_with("//") {
        return Ok(format!("{}:{reference}", base_parsed.scheme));
    }

    if reference.starts_with('?') {
        return Ok(format!(
            "{}://{}{}{reference}",
            base_parsed.scheme,
            base_parsed.authority(),
            base_parsed.path
        ));
    }

    let (ref_no_frag, ref_frag) = match reference.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (reference, None),
    };
    let (ref_path, ref_query) = match ref_no_frag.split_once('?') {
        Some((before, q)) => (before, Some(q)),
        None => (ref_no_frag, None),
    };

    let merged_path = if ref_path.starts_with('/') {
        remove_dot_segments(ref_path)
    } else {
        let base_dir = match base_parsed.path.rfind('/') {
            Some(idx) => &base_parsed.path[..=idx],
            None => "/",
        };
        remove_dot_segments(&format!("{base_dir}{ref_path}"))
    };

    let mut out = format!(
        "{}://{}{merged_path}",
        base_parsed.scheme,
        base_parsed.authority()
    );
    if let Some(q) = ref_query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(frag) = ref_frag {
        out.push('#');
        out.push_str(frag);
    }
    Ok(out)
}

fn remove_dot_segments(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.strip_prefix('/').unwrap_or(path).split('/') {
        match seg {
            "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        return "/".to_owned();
    }
    let mut out = String::with_capacity(path.len() + 1);
    for seg in &stack {
        out.push('/');
        out.push_str(seg);
    }
    if path.ends_with("/.") || path.ends_with("/..") {
        out.push('/');
    }
    out
}

fn parse_data_url(url: &str) -> SahasraResult<String> {
    let rest = url
        .get(5..)
        .ok_or_else(|| SahasraError::ProtocolError(format!("malformed data URL `{url}`")))?;
    let (meta, payload) = rest.split_once(',').ok_or_else(|| {
        SahasraError::ProtocolError(format!("data URL `{url}` is missing comma separator"))
    })?;

    let mut is_base64 = false;
    let mut media_type: Option<&str> = None;
    for (idx, token) in meta.split(';').enumerate() {
        let tok = token.trim();
        if idx == 0 && !tok.is_empty() {
            media_type = Some(tok);
        } else if tok.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        }
    }

    if let Some(mt) = media_type
        && !mt.eq_ignore_ascii_case("text/html")
        && !mt.eq_ignore_ascii_case("text/plain")
    {
        return Err(SahasraError::ProtocolError(format!(
            "unsupported data URL media type `{mt}` (expected `text/html` or `text/plain`)"
        )));
    }

    let bytes = if is_base64 {
        let unescaped = percent_decode(payload);
        let b64_text = String::from_utf8_lossy(&unescaped);
        decode_base64(&b64_text)?
    } else {
        percent_decode(payload)
    };
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[idx + 1]), hex_val(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(input: &str) -> SahasraResult<Vec<u8>> {
    let mut cleaned = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        cleaned.push(b);
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let mut buf = 0u32;
    let mut bits = 0u8;

    for b in cleaned {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            other => {
                return Err(SahasraError::ProtocolError(format!(
                    "invalid base64 byte `0x{other:02x}` in data URL"
                )));
            }
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            let byte = u8::try_from((buf >> bits) & 0xff).unwrap_or_default();
            out.push(byte);
        }
    }
    Ok(out)
}

fn form_urlencoded_encode(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        encode_form_component(k, &mut out);
        out.push('=');
        encode_form_component(v, &mut out);
    }
    out
}

fn encode_form_component(input: &str, out: &mut String) {
    let mut bytes = input.bytes().peekable();
    while let Some(b) = bytes.next() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            b'\r' | b'\n' => {
                if b == b'\r' && bytes.peek() == Some(&b'\n') {
                    bytes.next();
                }
                out.push_str("%0D%0A");
            }
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

// ============================================================================
// RFC 6265 Cookie Jar
// ============================================================================

#[derive(Debug, Default)]
struct CookieJar {
    /// Keyed by `(domain_lower_no_leading_dot, path, name)` for deterministic O(log n) upsert.
    entries: BTreeMap<(String, String, String), CookieRecord>,
}

impl CookieJar {
    fn clear(&mut self) {
        self.entries.clear();
    }

    fn prune_expired(&mut self, now: f64) {
        self.entries
            .retain(|_, rec| rec.expires.is_none_or(|exp| exp > now));
    }

    fn all_cookies(&mut self) -> Vec<CookieRecord> {
        let now = now_unix_secs();
        self.prune_expired(now);
        self.entries.values().cloned().collect()
    }

    fn import_records(&mut self, cookies: &[CookieRecord], default_host: Option<&str>) {
        let now = now_unix_secs();
        for raw in cookies {
            if raw.name.is_empty() {
                continue;
            }
            let domain = if raw.domain.trim().is_empty() {
                default_host.unwrap_or_default().to_owned()
            } else {
                raw.domain.trim().to_owned()
            };
            if domain.is_empty() {
                continue;
            }
            let path = if raw.path.is_empty() {
                "/".to_owned()
            } else {
                raw.path.clone()
            };
            let key = (
                normalize_cookie_domain(&domain),
                path.clone(),
                raw.name.clone(),
            );
            if raw.expires.is_some_and(|exp| exp <= now) {
                self.entries.remove(&key);
                continue;
            }
            self.entries.insert(
                key,
                CookieRecord {
                    name: raw.name.clone(),
                    value: raw.value.clone(),
                    domain,
                    path,
                    secure: raw.secure,
                    http_only: raw.http_only,
                    same_site: raw.same_site.clone(),
                    expires: raw.expires,
                },
            );
        }
    }

    fn ingest_set_cookies(&mut self, request_url: &ParsedUrl, headers: &[String]) {
        let now = now_unix_secs();
        for raw in headers {
            self.ingest_single_set_cookie(request_url, raw, now);
        }
    }

    fn ingest_single_set_cookie(&mut self, request_url: &ParsedUrl, header_val: &str, now: f64) {
        let mut parts = header_val.split(';');
        let Some(name_value) = parts.next() else {
            return;
        };
        let Some((name_raw, value_raw)) = name_value.split_once('=') else {
            return;
        };
        let name = name_raw.trim();
        if name.is_empty() {
            return;
        }
        let value = value_raw.trim().to_owned();
        let attrs = parse_cookie_attributes(parts);

        let domain = if let Some(dom) = attrs.domain {
            if !domain_matches(&request_url.host, &dom) {
                return;
            }
            dom
        } else {
            request_url.host.clone()
        };

        let path = attrs
            .path
            .unwrap_or_else(|| default_cookie_path(&request_url.path));
        let key = (
            normalize_cookie_domain(&domain),
            path.clone(),
            name.to_owned(),
        );

        let computed_expires = if let Some(ma) = attrs.max_age {
            if ma <= 0 {
                self.entries.remove(&key);
                return;
            }
            #[allow(clippy::cast_precision_loss)]
            Some(now + (ma as f64))
        } else if let Some(exp) = attrs.expires {
            if exp <= now {
                self.entries.remove(&key);
                return;
            }
            Some(exp)
        } else {
            None
        };

        self.entries.insert(
            key,
            CookieRecord {
                name: name.to_owned(),
                value,
                domain,
                path,
                secure: attrs.secure,
                http_only: attrs.http_only,
                same_site: attrs.same_site,
                expires: computed_expires,
            },
        );
    }

    fn cookie_header_for(&mut self, request_url: &ParsedUrl) -> Option<String> {
        self.cookie_header_filtered(request_url, true)
    }

    fn document_cookie_for(&mut self, request_url: &ParsedUrl) -> String {
        self.cookie_header_filtered(request_url, false)
            .unwrap_or_default()
    }

    fn cookie_header_filtered(
        &mut self,
        request_url: &ParsedUrl,
        include_http_only: bool,
    ) -> Option<String> {
        let now = now_unix_secs();
        self.prune_expired(now);
        let is_https = request_url.scheme == "https";

        let mut matched: Vec<&CookieRecord> = self
            .entries
            .values()
            .filter(|rec| {
                if !include_http_only && rec.http_only {
                    return false;
                }
                if rec.secure && !is_https {
                    return false;
                }
                domain_matches(&request_url.host, &rec.domain)
                    && path_matches(&request_url.path, &rec.path)
            })
            .collect();

        if matched.is_empty() {
            return None;
        }

        matched.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then_with(|| a.name.cmp(&b.name))
        });

        let pairs: Vec<String> = matched
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        Some(pairs.join("; "))
    }
}

#[derive(Default)]
struct ParsedCookieAttrs {
    domain: Option<String>,
    path: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: Option<String>,
    max_age: Option<i64>,
    expires: Option<f64>,
}

fn parse_cookie_attributes<'a>(parts: impl Iterator<Item = &'a str>) -> ParsedCookieAttrs {
    let mut attrs = ParsedCookieAttrs::default();
    for raw in parts {
        let attr = raw.trim();
        if attr.is_empty() {
            continue;
        }
        if let Some((k_raw, v_raw)) = attr.split_once('=') {
            let k = k_raw.trim();
            let v = v_raw.trim();
            if k.eq_ignore_ascii_case("domain") {
                let dom = normalize_cookie_domain(v);
                if !dom.is_empty() {
                    attrs.domain = Some(dom);
                }
            } else if k.eq_ignore_ascii_case("path") {
                if v.starts_with('/') {
                    attrs.path = Some(v.to_owned());
                }
            } else if k.eq_ignore_ascii_case("max-age") {
                if let Ok(secs) = v.parse::<i64>() {
                    attrs.max_age = Some(secs);
                }
            } else if k.eq_ignore_ascii_case("expires") {
                if let Some(ts) = parse_http_date(v) {
                    attrs.expires = Some(ts);
                }
            } else if k.eq_ignore_ascii_case("samesite") && !v.is_empty() {
                attrs.same_site = Some(canonical_same_site(v));
            }
        } else if attr.eq_ignore_ascii_case("secure") {
            attrs.secure = true;
        } else if attr.eq_ignore_ascii_case("httponly") {
            attrs.http_only = true;
        }
    }
    attrs
}

fn normalize_cookie_domain(domain: &str) -> String {
    domain.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn domain_matches(request_host: &str, cookie_domain: &str) -> bool {
    let host = request_host.to_ascii_lowercase();
    let dom = normalize_cookie_domain(cookie_domain);
    if host.is_empty() || dom.is_empty() {
        return false;
    }
    if host == dom {
        return true;
    }
    if host.parse::<IpAddr>().is_ok() {
        return false;
    }
    host.len() > dom.len()
        && host.ends_with(&dom)
        && host.as_bytes()[host.len() - dom.len() - 1] == b'.'
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if cookie_path.is_empty() || cookie_path == "/" {
        return request_path.starts_with('/');
    }
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    cookie_path.ends_with('/') || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_owned();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(idx) => request_path[..idx].to_owned(),
    }
}

fn canonical_same_site(val: &str) -> String {
    if val.eq_ignore_ascii_case("strict") {
        "Strict".to_owned()
    } else if val.eq_ignore_ascii_case("lax") {
        "Lax".to_owned()
    } else if val.eq_ignore_ascii_case("none") {
        "None".to_owned()
    } else {
        val.to_owned()
    }
}

fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn parse_http_date(input: &str) -> Option<f64> {
    let mut day: Option<u32> = None;
    let mut month: Option<u32> = None;
    let mut year: Option<i64> = None;
    let mut time_hms: Option<(u32, u32, u32)> = None;

    for raw_tok in input.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';') {
        if raw_tok.is_empty() {
            continue;
        }
        if time_hms.is_none()
            && let Some(hms) = parse_hms(raw_tok)
        {
            time_hms = Some(hms);
            continue;
        }
        for sub in raw_tok.split('-') {
            if sub.is_empty() {
                continue;
            }
            if month.is_none()
                && let Some(m) = parse_month(sub)
            {
                month = Some(m);
            } else if sub.chars().all(|c| c.is_ascii_digit()) {
                let len = sub.len();
                if day.is_none() && (1..=2).contains(&len) {
                    if let Ok(d) = sub.parse::<u32>()
                        && (1..=31).contains(&d)
                    {
                        day = Some(d);
                    }
                } else if year.is_none()
                    && (len == 2 || len == 4)
                    && let Ok(mut y) = sub.parse::<i64>()
                {
                    if len == 2 {
                        y += if y >= 70 { 1900 } else { 2000 };
                    }
                    if y >= 1601 {
                        year = Some(y);
                    }
                }
            }
        }
    }

    let (h, min, sec) = time_hms?;
    let days = days_from_civil(year?, month?, day?);
    let total_secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(h) * 3600 + i64::from(min) * 60 + i64::from(sec))?;
    #[allow(clippy::cast_precision_loss)]
    Some(total_secs as f64)
}

fn parse_hms(tok: &str) -> Option<(u32, u32, u32)> {
    let mut parts = tok.split(':');
    let h = parts.next()?.parse::<u32>().ok()?;
    let m = parts.next()?.parse::<u32>().ok()?;
    let s = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 || s > 60 {
        return None;
    }
    Some((h, m, s))
}

fn parse_month(tok: &str) -> Option<u32> {
    if tok.len() < 3 {
        return None;
    }
    match tok.get(..3)?.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ============================================================================
// Pure-Rust Single-Pass HTML Tokenizer, DOM Tree & AXTree Extractor
// ============================================================================

#[derive(Debug, Clone)]
struct SelectOption {
    dom_idx: usize,
    value: String,
    label: String,
    disabled: bool,
    initially_selected: bool,
}

#[derive(Debug)]
struct SelectState {
    options: Vec<SelectOption>,
    selected: Vec<usize>,
    defaults: Vec<usize>,
    multiple: bool,
    placeholder: Option<usize>,
}

impl SelectState {
    fn value(&self) -> String {
        self.selected
            .first()
            .map_or_else(String::new, |&index| self.options[index].value.clone())
    }

    fn choose(&mut self, index: usize, toggle: bool) {
        if self.multiple && toggle {
            match self.selected.binary_search(&index) {
                Ok(pos) => {
                    self.selected.remove(pos);
                }
                Err(pos) => self.selected.insert(pos, index),
            }
        } else {
            self.selected.clear();
            self.selected.push(index);
        }
    }
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent control attributes and edit state.
struct InteractiveElementMeta {
    dom_id: i64,
    document_id: i64,
    dom_idx: usize,
    tag: String,
    input_type: Option<String>,
    name_attr: Option<String>,
    href: Option<String>,
    form_id: Option<usize>,
    disabled: bool,
    readonly: bool,
    inert_or_aria_disabled: bool,
    aria_readonly: bool,
    in_datalist: bool,
    constraints: FormConstraints,
    initial_value: Option<String>,
    value: Option<String>,
    user_edited: bool,
    checked_value: String,
    submit_value: Option<String>,
    select: Option<SelectState>,
    file_input: Option<FileInputState>,
    parent_select_dom_id: Option<i64>,
    submit_action: Option<String>,
    submit_method: Option<String>,
    submit_enctype: Option<String>,
    submit_no_validate: bool,
}

#[derive(Debug)]
struct FileInputState {
    multiple: bool,
    directory: bool,
    selected: Vec<UploadFile>,
}

impl InteractiveElementMeta {
    fn ensure_actionable(&self) -> SahasraResult<()> {
        if self.disabled || self.inert_or_aria_disabled || self.in_datalist {
            return Err(SahasraError::TargetNotActionable(
                "native control is disabled or inert".to_owned(),
            ));
        }
        Ok(())
    }

    fn ensure_value_writable(&self, action: &str, handle: &str) -> SahasraResult<()> {
        if self.readonly || self.aria_readonly {
            return Err(form_action_error(action, handle, "target is read-only"));
        }
        Ok(())
    }

    fn single_line_text_input_type(&self) -> Option<&str> {
        self.input_type.as_deref().filter(|kind| {
            self.tag == "input"
                && matches!(
                    *kind,
                    "text" | "search" | "tel" | "url" | "password" | "email" | "number"
                )
        })
    }

    fn is_checkbox(&self) -> bool {
        self.tag == "input" && self.input_type.as_deref() == Some("checkbox")
    }

    fn is_radio(&self) -> bool {
        self.tag == "input" && self.input_type.as_deref() == Some("radio")
    }

    fn is_reset_control(&self) -> bool {
        (self.tag == "input" || self.tag == "button") && self.input_type.as_deref() == Some("reset")
    }

    fn is_submit_control(&self) -> bool {
        if self.tag == "input" {
            self.input_type.as_deref() == Some("submit")
        } else if self.tag == "button" {
            !matches!(self.input_type.as_deref(), Some("button" | "reset"))
        } else {
            false
        }
    }

    fn is_button_like(&self) -> bool {
        self.tag == "button"
            || (self.tag == "input"
                && matches!(
                    self.input_type.as_deref(),
                    Some("submit" | "button" | "reset" | "image")
                ))
    }

    fn can_submit_implicitly(&self) -> bool {
        self.tag == "input"
            && matches!(
                self.input_type.as_deref(),
                Some(
                    "text"
                        | "search"
                        | "url"
                        | "tel"
                        | "email"
                        | "password"
                        | "date"
                        | "month"
                        | "week"
                        | "time"
                        | "datetime-local"
                        | "number"
                )
            )
    }

    fn is_barred_from_validation(&self) -> bool {
        self.disabled
            || self.in_datalist
            || self.is_button_like()
            || self.input_type.as_deref() == Some("hidden")
            || (self.readonly && matches!(self.tag.as_str(), "input" | "textarea"))
    }

    fn validation_error(&self, reason: &str) -> SahasraError {
        let target = self.name_attr.as_deref().filter(|name| !name.is_empty());
        // Field values may contain credentials. Identify the control without
        // including its current value in the error.
        SahasraError::ProtocolError(match target {
            Some(name) => format!("Native HTTP Eco form validation failed for {name:?}: {reason}"),
            None => format!(
                "Native HTTP Eco form validation failed for unnamed {}: {reason}",
                self.tag
            ),
        })
    }

    fn validate_value(&self) -> SahasraResult<()> {
        let constraints = &self.constraints;
        let value = self.value.as_deref().unwrap_or_default();
        let kind = self.input_type.as_deref().unwrap_or_default();
        let fail = |reason| Err(self.validation_error(reason));

        if let Some(select) = &self.select {
            if constraints.required
                && (select.selected.is_empty()
                    || select.selected.first() == select.placeholder.as_ref()
                        && select.selected.len() == 1)
            {
                return fail("required select has no selection");
            }
            return Ok(());
        }
        if self.is_checkbox() {
            return if constraints.required && value != "true" {
                fail("required checkbox is unchecked")
            } else {
                Ok(())
            };
        }
        if let Some(input) = &self.file_input {
            return if constraints.required && input.selected.is_empty() {
                fail("required file selection is missing")
            } else {
                Ok(())
            };
        }
        if matches!(kind, "range" | "color") {
            return if self.name_attr.as_ref().is_some_and(|name| !name.is_empty()) {
                fail("range and color form values are unsupported")
            } else {
                Ok(())
            };
        }
        if value.is_empty() {
            return if constraints.required {
                fail("required value is missing")
            } else {
                Ok(())
            };
        }

        if constraints.pattern {
            return fail("HTML pattern validation is unsupported");
        }
        if self.user_edited
            && (constraints.min_length.is_some() || constraints.max_length.is_some())
        {
            let length = value.encode_utf16().count();
            if constraints.min_length.is_some_and(|min| length < min) {
                return fail("value is shorter than minlength");
            }
            if constraints.max_length.is_some_and(|max| length > max) {
                return fail("value is longer than maxlength");
            }
        }
        if let Some(number) = &constraints.number {
            return number
                .validate(value, self.initial_value.as_deref())
                .map_err(|reason| self.validation_error(reason));
        }
        match kind {
            "email" if !valid_form_email(value, constraints.multiple_email) => {
                fail("invalid email address")
            }
            "url" => validate_form_url(value).map_err(|reason| self.validation_error(reason)),
            "date" | "month" | "week" | "time" | "datetime-local" => {
                fail("date and time input validation is unsupported")
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug)]
struct FormConstraints {
    required: bool,
    pattern: bool,
    min_length: Option<usize>,
    max_length: Option<usize>,
    multiple_email: bool,
    number: Option<NumberConstraints>,
}

impl FormConstraints {
    fn from_node(node: &DomNode, input_type: Option<&str>) -> Self {
        let text = matches!(
            input_type,
            Some("text" | "search" | "tel" | "url" | "email" | "password")
        );
        let length = |attr| {
            (text || node.tag == "textarea")
                .then(|| node.attr(attr).and_then(parse_html_nonnegative_integer))
                .flatten()
        };
        Self {
            required: node.has_attr("required"),
            pattern: text && node.has_attr("pattern"),
            min_length: length("minlength"),
            max_length: length("maxlength"),
            multiple_email: input_type == Some("email") && node.has_attr("multiple"),
            number: (input_type == Some("number")).then(|| NumberConstraints {
                min: node.attr("min").map(ToOwned::to_owned),
                max: node.attr("max").map(ToOwned::to_owned),
                step: node.attr("step").map(ToOwned::to_owned),
            }),
        }
    }
}

#[derive(Debug)]
struct NumberConstraints {
    min: Option<String>,
    max: Option<String>,
    step: Option<String>,
}

impl NumberConstraints {
    fn validate(&self, value: &str, initial_value: Option<&str>) -> Result<(), &'static str> {
        const UNSUPPORTED: &str = "number values and bounds must use plain decimals with up to six fractional digits and magnitude at most 10^9";
        if !has_form_number_syntax(value) {
            return Err("invalid number");
        }
        let value = scaled_form_number(value).ok_or(UNSUPPORTED)?;
        let parse = |value: &str| scaled_form_number(value).ok_or(UNSUPPORTED);
        let min = self.min.as_deref().map(parse).transpose()?;
        let max = self.max.as_deref().map(parse).transpose()?;
        if min.is_some_and(|min| value < min) {
            return Err("number is below min");
        }
        if max.is_some_and(|max| value > max) {
            return Err("number is above max");
        }
        if self
            .step
            .as_deref()
            .is_some_and(|step| step.eq_ignore_ascii_case("any"))
        {
            return Ok(());
        }
        let step = self.step.as_deref().map_or(Ok(FORM_NUMBER_SCALE), parse)?;
        if step <= 0 {
            return Err("nonpositive number step is unsupported");
        }
        let base = match (min, initial_value.filter(|value| !value.is_empty())) {
            (Some(min), _) => min,
            (None, Some(initial)) => parse(initial)?,
            (None, None) => 0,
        };
        if (value - base) % step != 0 {
            return Err("number does not match step");
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct FormMeta {
    action: String,
    method: String,
    enctype: String,
    no_validate: bool,
    entries: Vec<i64>,
}

#[derive(Debug)]
struct ParsedDocument {
    title: String,
    base_href: Option<String>,
    nodes: Vec<RawAxNode>,
    iframe_frames: Vec<ParsedSrcdocFrame>,
    dom_nodes: Vec<DomNode>,
    dom_to_ax_idx: HashMap<usize, usize>,
    elements: HashMap<i64, InteractiveElementMeta>,
    forms: HashMap<usize, FormMeta>,
}

#[derive(Debug)]
enum DomChild {
    Element(usize),
    Text(String),
}

#[derive(Debug)]
struct DomNode {
    tag: String,
    attrs: HashMap<String, String>,
    children: Vec<DomChild>,
    parent: Option<usize>,
    hidden: bool,
    disabled: bool,
    disabled_by_fieldset: bool,
    form_id: Option<usize>,
}

impl DomNode {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    fn has_attr(&self, key: &str) -> bool {
        self.attrs.contains_key(key)
    }
}

fn parse_html_document(html: &str) -> ParsedDocument {
    let mut next_dom_id = TOP_DOCUMENT_ID;
    let mut parsed = parse_html_document_core(html, &mut next_dom_id);
    let mut next_form_id = parsed
        .forms
        .keys()
        .copied()
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let iframe_frames = extract_srcdoc_iframe_frames(
        &parsed.dom_nodes,
        &mut next_dom_id,
        &mut next_form_id,
        &mut parsed.elements,
        &mut parsed.forms,
    );
    parsed.iframe_frames = iframe_frames;
    parsed
}

fn parse_html_document_core(html: &str, next_dom_id: &mut i64) -> ParsedDocument {
    let (title, dom_nodes, mut forms) = build_dom_tree(html);
    let base_href = dom_nodes.iter().find_map(|node| {
        (node.tag == "base")
            .then(|| node.attr("href"))
            .flatten()
            .map(ToOwned::to_owned)
    });
    let label_for_map = collect_label_for_map(&dom_nodes);

    let mut ax_nodes = Vec::new();
    let mut elements: HashMap<i64, InteractiveElementMeta> = HashMap::new();
    let mut select_dom_ids: HashMap<usize, i64> = HashMap::new();
    let mut dom_to_ax_idx: HashMap<usize, usize> = HashMap::new();
    let mut form_id_by_html_id = HashMap::new();
    for node in &dom_nodes {
        if let Some(id) = node.attr("id").filter(|id| !id.is_empty()) {
            let form_id = if node.tag == "form" {
                node.form_id
            } else {
                None
            };
            form_id_by_html_id.entry(id).or_insert(form_id);
        }
    }
    let document_id = *next_dom_id;
    let mut checked_radios = HashMap::new();

    for (idx, node) in dom_nodes.iter().enumerate().skip(1) {
        let form_id = match node.attr("form") {
            Some(fid) => form_id_by_html_id.get(fid).copied().flatten(),
            None => node.form_id,
        };
        let id = *next_dom_id;
        let meta =
            build_interactive_meta(idx, &dom_nodes, &select_dom_ids, form_id, id, document_id);
        let ax = extract_ax_for_dom_node(idx, &dom_nodes, &label_for_map, id, meta.as_ref());
        if ax.is_none() && meta.is_none() {
            continue;
        }
        *next_dom_id = next_dom_id.saturating_add(1);
        if node.tag == "select" {
            select_dom_ids.insert(idx, id);
        }

        if let Some(ax) = ax {
            dom_to_ax_idx.insert(idx, ax_nodes.len());
            ax_nodes.push(ax);
        }
        if let Some(meta) = meta {
            if meta.is_radio()
                && meta.value.as_deref() == Some("true")
                && let Some(name) = node.attr("name").filter(|name| !name.is_empty())
                && let Some((previous_id, previous_ax)) =
                    checked_radios.insert((form_id, name), (id, dom_to_ax_idx.get(&idx).copied()))
            {
                if let Some(previous) = elements.get_mut(&previous_id) {
                    previous.initial_value = Some("false".to_owned());
                    previous.value.clone_from(&previous.initial_value);
                }
                if let Some(i) = previous_ax {
                    ax_nodes[i].value = Some("false".to_owned());
                }
            }
            if let Some(fid) = form_id
                && matches!(
                    meta.tag.as_str(),
                    "input" | "button" | "textarea" | "select"
                )
                && let Some(form) = forms.get_mut(&fid)
            {
                form.entries.push(id);
            }
            elements.insert(id, meta);
        }
    }

    classify_unnamed_static_tables(&dom_nodes, &dom_to_ax_idx, &mut ax_nodes);

    ParsedDocument {
        title,
        base_href,
        nodes: ax_nodes,
        iframe_frames: Vec::new(),
        dom_nodes,
        dom_to_ax_idx,
        elements,
        forms,
    }
}

fn extract_srcdoc_iframe_frames(
    root_dom_nodes: &[DomNode],
    next_dom_id: &mut i64,
    next_form_id: &mut usize,
    elements: &mut HashMap<i64, InteractiveElementMeta>,
    forms: &mut HashMap<usize, FormMeta>,
) -> Vec<ParsedSrcdocFrame> {
    const MAX_SRCDOC_DEPTH: usize = 4;

    let mut queue: VecDeque<(usize, String, String, usize)> = VecDeque::new();
    for (dom_idx, node) in root_dom_nodes.iter().enumerate().skip(1) {
        if node.tag == "iframe"
            && !node.hidden
            && let Some(srcdoc) = node.attr("srcdoc").filter(|s| !s.trim().is_empty())
        {
            queue.push_back((dom_idx, srcdoc_iframe_label(node), srcdoc.to_owned(), 1));
        }
    }

    let mut frames = Vec::new();
    while let Some((owner_dom_idx, label, srcdoc_html, depth)) = queue.pop_front() {
        if frames.len() >= MAX_IFRAMES_PER_SNAPSHOT {
            break;
        }
        let mut sub = parse_html_document_core(&srcdoc_html, next_dom_id);

        let mut form_id_remap: HashMap<usize, usize> = HashMap::with_capacity(sub.forms.len());
        let mut sorted_form_ids: Vec<usize> = sub.forms.keys().copied().collect();
        sorted_form_ids.sort_unstable();
        for old_fid in sorted_form_ids {
            if let Some(form_meta) = sub.forms.remove(&old_fid) {
                let new_fid = *next_form_id;
                *next_form_id = next_form_id.saturating_add(1);
                form_id_remap.insert(old_fid, new_fid);
                forms.insert(new_fid, form_meta);
            }
        }
        for meta in sub.elements.values_mut() {
            if let Some(old_fid) = meta.form_id {
                meta.form_id = form_id_remap.get(&old_fid).copied();
            }
        }
        elements.extend(sub.elements);

        if depth < MAX_SRCDOC_DEPTH {
            for sub_node in sub.dom_nodes.iter().skip(1) {
                if sub_node.tag == "iframe"
                    && !sub_node.hidden
                    && let Some(nested_srcdoc) =
                        sub_node.attr("srcdoc").filter(|s| !s.trim().is_empty())
                {
                    queue.push_back((
                        owner_dom_idx,
                        srcdoc_iframe_label(sub_node),
                        nested_srcdoc.to_owned(),
                        depth + 1,
                    ));
                }
            }
        }

        let mut visible_text = String::new();
        if !sub.title.is_empty() {
            visible_text.push_str(&sub.title);
            visible_text.push('\n');
        }
        collect_visible_dom_text(&sub.dom_nodes, 0, &mut visible_text);

        frames.push(ParsedSrcdocFrame {
            owner_dom_idx,
            label,
            nodes: sub.nodes,
            visible_text,
        });
    }

    frames
}

fn srcdoc_iframe_label(node: &DomNode) -> String {
    if let Some(name) = node
        .attr("name")
        .map(normalize_inline_text)
        .filter(|s| !s.is_empty())
    {
        return name;
    }
    if let Some(title) = node
        .attr("title")
        .map(normalize_inline_text)
        .filter(|s| !s.is_empty())
    {
        return title;
    }
    "srcdoc".to_owned()
}

fn collect_visible_dom_text(dom_nodes: &[DomNode], idx: usize, out: &mut String) {
    let Some(node) = dom_nodes.get(idx) else {
        return;
    };
    if node.hidden {
        return;
    }
    for child in &node.children {
        match child {
            DomChild::Text(t) => {
                let norm = normalize_inline_text(t);
                if !norm.is_empty() {
                    if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push_str(&norm);
                }
            }
            DomChild::Element(child_idx) => {
                collect_visible_dom_text(dom_nodes, *child_idx, out);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectorCombinator {
    Descendant,
    Child,
}

#[derive(Debug, Clone)]
struct SelectorSegment<'a> {
    compound: &'a str,
    combinator_from_prev: Option<SelectorCombinator>,
}

fn split_selector_list(selector: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = selector.as_bytes();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<u8> = None;

    for (idx, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' if bracket_depth > 0 => quote = Some(b),
            b'[' => bracket_depth = bracket_depth.saturating_add(1),
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if bracket_depth == 0 => {
                parts.push(&selector[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&selector[start..]);
    parts
}

fn parse_selector_chain(branch: &str) -> Option<Vec<SelectorSegment<'_>>> {
    let trimmed = branch.trim();
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut segments = Vec::new();
    let mut pending_combinator: Option<SelectorCombinator> = None;

    while pos < len {
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= len {
            break;
        }
        if bytes[pos] == b'>' {
            if segments.is_empty() || pending_combinator == Some(SelectorCombinator::Child) {
                return None;
            }
            pending_combinator = Some(SelectorCombinator::Child);
            pos += 1;
            continue;
        }

        let start = pos;
        let mut bracket_depth = 0usize;
        let mut quote: Option<u8> = None;
        while pos < len {
            let b = bytes[pos];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
                pos += 1;
                continue;
            }
            match b {
                b'"' | b'\'' if bracket_depth > 0 => {
                    quote = Some(b);
                    pos += 1;
                }
                b'[' => {
                    bracket_depth = bracket_depth.saturating_add(1);
                    pos += 1;
                }
                b']' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    pos += 1;
                }
                b'>' if bracket_depth == 0 => break,
                b if bracket_depth == 0 && b.is_ascii_whitespace() => break,
                _ => pos += 1,
            }
        }
        if bracket_depth != 0 || quote.is_some() {
            return None;
        }

        let compound = &trimmed[start..pos];
        if compound.is_empty() {
            return None;
        }
        let combinator_from_prev = if segments.is_empty() {
            None
        } else {
            Some(pending_combinator.unwrap_or(SelectorCombinator::Descendant))
        };
        segments.push(SelectorSegment {
            compound,
            combinator_from_prev,
        });
        pending_combinator = None;
    }

    if pending_combinator == Some(SelectorCombinator::Child) || segments.is_empty() {
        return None;
    }
    Some(segments)
}

fn check_static_selector(
    dom_nodes: &[DomNode],
    selector: &str,
    state: sahasra_core::SelectorState,
) -> SahasraResult<()> {
    use sahasra_core::SelectorState;
    match state {
        SelectorState::Attached => {
            if find_dom_node_by_selector(dom_nodes, selector).is_some() {
                return Ok(());
            }
        }
        SelectorState::Detached => {
            // Never turn unsupported CSS into a successful negative match.
            let supported = split_selector_list(selector).iter().all(|branch| {
                parse_selector_chain(branch).is_some_and(|chain| {
                    chain
                        .iter()
                        .all(|part| simple_static_compound(part.compound))
                })
            });
            if !supported {
                return Err(SahasraError::InvalidConfig(
                    "Native HTTP detached waits only support tag, ID and class selectors with descendant and child combinators".to_owned(),
                ));
            }
            if find_dom_node_by_selector(dom_nodes, selector).is_none() {
                return Ok(());
            }
        }
        SelectorState::Visible | SelectorState::Hidden => {
            return Err(SahasraError::InvalidConfig(
                "Visible and hidden selector waits require a rendering engine. Use Full Chromium"
                    .to_owned(),
            ));
        }
    }
    Err(SahasraError::ProtocolError(format!(
        "WaitForSelector condition unmet in NativeHttpEcoDriver: selector `{selector}` must be {state:?}"
    )))
}

fn simple_static_compound(compound: &str) -> bool {
    let mut parts = compound.split(['#', '.']);
    let tag = parts.next().unwrap_or_default();
    (tag.is_empty() || tag == "*" || simple_css_name(tag)) && parts.all(simple_css_name)
}

fn simple_css_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn find_dom_node_by_selector(dom_nodes: &[DomNode], selector: &str) -> Option<usize> {
    let selector = selector.trim();
    if selector.is_empty() || dom_nodes.len() <= 1 {
        return None;
    }

    let chains: Vec<Vec<SelectorSegment<'_>>> = split_selector_list(selector)
        .into_iter()
        .filter_map(parse_selector_chain)
        .collect();
    if chains.is_empty() {
        return None;
    }

    (1..dom_nodes.len()).find(|&idx| {
        chains
            .iter()
            .any(|chain| dom_node_matches_chain(dom_nodes, idx, chain))
    })
}

fn dom_node_matches_chain(
    dom_nodes: &[DomNode],
    idx: usize,
    chain: &[SelectorSegment<'_>],
) -> bool {
    let Some((last, rest)) = chain.split_last() else {
        return false;
    };
    if !dom_node_matches_compound(&dom_nodes[idx], last.compound) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    match last.combinator_from_prev {
        Some(SelectorCombinator::Child) => {
            let Some(parent_idx) = dom_nodes[idx].parent.filter(|&p| p != 0) else {
                return false;
            };
            dom_node_matches_chain(dom_nodes, parent_idx, rest)
        }
        Some(SelectorCombinator::Descendant) | None => {
            let mut cur = dom_nodes[idx].parent;
            while let Some(p_idx) = cur {
                if p_idx == 0 {
                    break;
                }
                if dom_node_matches_chain(dom_nodes, p_idx, rest) {
                    return true;
                }
                cur = dom_nodes[p_idx].parent;
            }
            false
        }
    }
}

fn dom_node_matches_compound(node: &DomNode, compound: &str) -> bool {
    let compound = compound.trim();
    if compound.is_empty() {
        return false;
    }
    if compound == "*" {
        return true;
    }

    let bytes = compound.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut matched_any = false;

    while pos < len {
        match bytes[pos] {
            b'#' => {
                pos += 1;
                let start = pos;
                while pos < len && !matches!(bytes[pos], b'#' | b'.' | b'[') {
                    pos += 1;
                }
                let id = &compound[start..pos];
                if id.is_empty() || node.attr("id") != Some(id) {
                    return false;
                }
                matched_any = true;
            }
            b'.' => {
                pos += 1;
                let start = pos;
                while pos < len && !matches!(bytes[pos], b'#' | b'.' | b'[') {
                    pos += 1;
                }
                let cls = &compound[start..pos];
                if cls.is_empty()
                    || !node
                        .attr("class")
                        .is_some_and(|c| c.split_whitespace().any(|tok| tok == cls))
                {
                    return false;
                }
                matched_any = true;
            }
            b'[' => {
                pos += 1;
                let start = pos;
                while pos < len && bytes[pos] != b']' {
                    pos += 1;
                }
                if pos >= len {
                    return false;
                }
                let inner = compound[start..pos].trim();
                pos += 1;
                if let Some((attr_name, raw_val)) = inner.split_once('=') {
                    let attr_name = attr_name.trim().to_ascii_lowercase();
                    let expected = raw_val.trim().trim_matches('"').trim_matches('\'');
                    if node.attr(&attr_name) != Some(expected) {
                        return false;
                    }
                } else {
                    let attr_name = inner.to_ascii_lowercase();
                    if attr_name.is_empty() || !node.has_attr(&attr_name) {
                        return false;
                    }
                }
                matched_any = true;
            }
            _ => {
                let start = pos;
                while pos < len && !matches!(bytes[pos], b'#' | b'.' | b'[') {
                    pos += 1;
                }
                let tag = &compound[start..pos];
                if tag.is_empty() || (tag != "*" && !node.tag.eq_ignore_ascii_case(tag)) {
                    return false;
                }
                matched_any = true;
            }
        }
    }

    matched_any
}

fn classify_unnamed_static_tables(
    dom_nodes: &[DomNode],
    dom_to_ax_idx: &HashMap<usize, usize>,
    ax_nodes: &mut [RawAxNode],
) {
    for (dom_idx, dom_node) in dom_nodes.iter().enumerate().skip(1) {
        if dom_node.tag != "table" {
            continue;
        }
        let Some(&table_ax_idx) = dom_to_ax_idx.get(&dom_idx) else {
            continue;
        };
        if ax_nodes[table_ax_idx].hidden
            || ax_nodes[table_ax_idx].ignored
            || ax_nodes[table_ax_idx].role != "table"
            || !normalize_inline_text(&ax_nodes[table_ax_idx].name).is_empty()
        {
            continue;
        }

        let mut stack = Vec::new();
        for child in &dom_node.children {
            if let DomChild::Element(c) = child {
                stack.push(*c);
            }
        }
        let mut descendant_ax_indices = Vec::new();
        let mut has_interactive = false;
        let mut rows = HashSet::new();
        let mut cells = 0;
        let mut prose_cells = 0;

        while let Some(cur_dom) = stack.pop() {
            if let Some(&cur_ax_idx) = dom_to_ax_idx.get(&cur_dom) {
                descendant_ax_indices.push(cur_ax_idx);
                let cur_ax = &ax_nodes[cur_ax_idx];
                if !cur_ax.hidden
                    && !cur_ax.ignored
                    && matches!(cur_ax.role.as_str(), "cell" | "gridcell")
                {
                    cells += 1;
                    rows.insert(cur_ax.table.row);
                    if cur_ax.name.split_whitespace().nth(4).is_some() {
                        prose_cells += 1;
                    }
                }
                if !cur_ax.hidden
                    && !cur_ax.ignored
                    && (is_interactive_ax_role(&cur_ax.role) || cur_ax.focusable)
                {
                    has_interactive = true;
                    break;
                }
            }
            for child in &dom_nodes[cur_dom].children {
                if let DomChild::Element(c) = child {
                    stack.push(*c);
                }
            }
        }

        // Preserve unlabelled data grids by default. Wordy static reference
        // tables belong to the optional prose projection; unlike hidden nodes,
        // each original cell can still be recovered with include_text.
        if !has_interactive && (rows.len() < 2 || (prose_cells >= 2 && prose_cells * 4 >= cells)) {
            for cur_ax_idx in descendant_ax_indices {
                let cur_ax = &mut ax_nodes[cur_ax_idx];
                if !cur_ax.hidden
                    && !cur_ax.focusable
                    && matches!(
                        cur_ax.role.as_str(),
                        "cell" | "columnheader" | "rowheader" | "row" | "rowgroup"
                    )
                {
                    cur_ax.table.prose = true;
                    cur_ax.hidden = true;
                }
            }
        }
    }
}

fn is_interactive_ax_role(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "listbox"
            | "option"
            | "checkbox"
            | "radio"
            | "switch"
            | "slider"
            | "spinbutton"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "tab"
            | "treeitem"
            | "textarea"
            | "select"
            | "input"
    )
}

struct DomBuilder {
    nodes: Vec<DomNode>,
    open_stack: Vec<usize>,
    title: String,
    forms: HashMap<usize, FormMeta>,
    fieldsets_with_first_legend: HashSet<usize>,
    next_form_id: usize,
}

impl DomBuilder {
    fn new() -> Self {
        Self {
            nodes: vec![DomNode {
                tag: "#document".to_owned(),
                attrs: HashMap::new(),
                children: Vec::new(),
                parent: None,
                hidden: false,
                disabled: false,
                disabled_by_fieldset: false,
                form_id: None,
            }],
            open_stack: vec![0],
            title: String::new(),
            forms: HashMap::new(),
            fieldsets_with_first_legend: HashSet::new(),
            next_form_id: 1,
        }
    }

    fn push_text(&mut self, text: String) {
        if !text.is_empty()
            && let Some(&parent_idx) = self.open_stack.last()
        {
            self.nodes[parent_idx].children.push(DomChild::Text(text));
        }
    }

    fn push_element(
        &mut self,
        html: &str,
        pos: usize,
        tag: String,
        attrs: HashMap<String, String>,
        self_closing: bool,
    ) -> usize {
        auto_close_implicit_siblings(&mut self.open_stack, &self.nodes, &tag);

        let parent_idx = *self.open_stack.last().unwrap_or(&0);
        let parent_hidden = self.nodes[parent_idx].hidden;
        let parent_form = self.nodes[parent_idx].form_id;
        let closed_dialog = tag == "dialog" && !attrs.contains_key("open");
        let self_hidden = parent_hidden || is_element_hidden(&attrs) || closed_dialog;
        let parent = &self.nodes[parent_idx];
        let mut disabled_by_fieldset = parent.disabled_by_fieldset;
        if parent.tag == "fieldset" && parent.has_attr("disabled") {
            let first_legend =
                tag == "legend" && self.fieldsets_with_first_legend.insert(parent_idx);
            disabled_by_fieldset |= !first_legend;
        }
        let disabled = match tag.as_str() {
            "button" | "input" | "textarea" | "select" | "fieldset" => {
                attrs.contains_key("disabled") || disabled_by_fieldset
            }
            "option" | "optgroup" => {
                attrs.contains_key("disabled")
                    || (matches!(parent.tag.as_str(), "select" | "optgroup") && parent.disabled)
            }
            _ => false,
        };

        let current_form = if tag == "form" {
            let fid = self.next_form_id;
            self.next_form_id += 1;
            let action = attrs.get("action").cloned().unwrap_or_default();
            let method = attrs.get("method").cloned().unwrap_or_default();
            let enctype = attrs.get("enctype").cloned().unwrap_or_default();
            self.forms.insert(
                fid,
                FormMeta {
                    action,
                    method,
                    enctype,
                    no_validate: attrs.contains_key("novalidate"),
                    entries: Vec::new(),
                },
            );
            Some(fid)
        } else {
            parent_form
        };

        let elem_idx = self.nodes.len();
        let mut children = Vec::new();
        let mut next_pos = pos;
        let is_textarea = tag == "textarea";
        if is_textarea && !self_closing {
            let (raw_val, after_ta) = scan_rcdata_until_close(html, pos, "textarea");
            next_pos = after_ta;
            let decoded = decode_html_entities(&normalize_line_breaks(&raw_val));
            let decoded = normalize_line_breaks(decoded.strip_prefix('\n').unwrap_or(&decoded));
            if !decoded.is_empty() {
                children.push(DomChild::Text(decoded));
            }
        }

        let is_void = self_closing || is_void_tag(&tag) || is_textarea;
        self.nodes.push(DomNode {
            tag,
            attrs,
            children,
            parent: Some(parent_idx),
            hidden: self_hidden,
            disabled,
            disabled_by_fieldset,
            form_id: current_form,
        });
        self.nodes[parent_idx]
            .children
            .push(DomChild::Element(elem_idx));

        if !is_void {
            self.open_stack.push(elem_idx);
        }
        next_pos
    }
}

fn build_dom_tree(html: &str) -> (String, Vec<DomNode>, HashMap<usize, FormMeta>) {
    let mut builder = DomBuilder::new();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while pos < len {
        if bytes[pos] != b'<' {
            let text_start = pos;
            while pos < len && bytes[pos] != b'<' {
                pos += 1;
            }
            builder.push_text(decode_html_entities(&html[text_start..pos]));
            continue;
        }

        if let Some(after_special) = try_skip_comment_or_declaration(html, pos) {
            pos = after_special;
            continue;
        }

        if bytes.get(pos + 1) == Some(&b'/') {
            let (end_tag, next_pos) = scan_end_tag(html, pos);
            pos = next_pos;
            if !end_tag.is_empty() {
                pop_to_matching_tag(&mut builder.open_stack, &builder.nodes, &end_tag);
            }
            continue;
        }

        if !bytes.get(pos + 1).is_some_and(u8::is_ascii_alphabetic) {
            builder.push_text("<".to_owned());
            pos += 1;
            continue;
        }

        let (tag, attrs, self_closing, next_pos) = scan_start_tag(html, pos);
        pos = next_pos;

        if is_skipped_container_tag(&tag) {
            if !self_closing {
                pos = skip_raw_or_nested_element(html, pos, &tag);
            }
            continue;
        }

        if tag == "title" {
            let (raw_title, after_title) = if self_closing {
                (String::new(), pos)
            } else {
                scan_rcdata_until_close(html, pos, "title")
            };
            pos = after_title;
            if builder.title.is_empty() {
                builder.title = normalize_inline_text(&decode_html_entities(&raw_title));
            }
            continue;
        }

        pos = builder.push_element(html, pos, tag, attrs, self_closing);
    }

    (builder.title, builder.nodes, builder.forms)
}

fn try_skip_comment_or_declaration(html: &str, pos: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    if html[pos..].starts_with("<!--") {
        return Some(match html[pos + 4..].find("-->") {
            Some(end) => pos + 4 + end + 3,
            None => len,
        });
    }
    if matches!(bytes.get(pos + 1), Some(b'!' | b'?')) {
        if html[pos..].starts_with("<![CDATA[") {
            return Some(match html[pos + 9..].find("]]>") {
                Some(end) => pos + 9 + end + 3,
                None => len,
            });
        }
        return Some(match html[pos + 2..].find('>') {
            Some(end) => pos + 2 + end + 1,
            None => len,
        });
    }
    None
}

fn scan_start_tag(html: &str, start: usize) -> (String, HashMap<String, String>, bool, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = start + 1;

    let name_start = pos;
    while pos < len && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' && bytes[pos] != b'/'
    {
        pos += 1;
    }
    let tag = html[name_start..pos].to_ascii_lowercase();
    let mut attrs = HashMap::new();
    let mut self_closing = false;

    while pos < len {
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= len {
            break;
        }
        if bytes[pos] == b'>' {
            pos += 1;
            break;
        }
        if bytes[pos] == b'/' {
            if bytes.get(pos + 1) == Some(&b'>') {
                self_closing = true;
                pos += 2;
                break;
            }
            pos += 1;
            continue;
        }

        let attr_start = pos;
        while pos < len
            && !bytes[pos].is_ascii_whitespace()
            && !matches!(bytes[pos], b'=' | b'>' | b'/')
        {
            pos += 1;
        }
        let attr_name = html[attr_start..pos].to_ascii_lowercase();
        while pos < len && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }

        let attr_val = if pos < len && bytes[pos] == b'=' {
            pos += 1;
            while pos < len && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < len && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                let q = bytes[pos];
                pos += 1;
                let val_start = pos;
                while pos < len && bytes[pos] != q {
                    pos += 1;
                }
                let raw = &html[val_start..pos];
                if pos < len {
                    pos += 1;
                }
                decode_html_entities(raw)
            } else {
                let val_start = pos;
                while pos < len && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' {
                    pos += 1;
                }
                decode_html_entities(&html[val_start..pos])
            }
        } else {
            String::new()
        };

        if !attr_name.is_empty() {
            attrs.entry(attr_name).or_insert(attr_val);
        }
    }

    (tag, attrs, self_closing, pos)
}

fn scan_end_tag(html: &str, start: usize) -> (String, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = start + 2;
    while pos < len && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let name_start = pos;
    while pos < len && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' {
        pos += 1;
    }
    let tag = html[name_start..pos].to_ascii_lowercase();
    while pos < len && bytes[pos] != b'>' {
        pos += 1;
    }
    if pos < len {
        pos += 1;
    }
    (tag, pos)
}

fn skip_raw_or_nested_element(html: &str, start: usize, tag: &str) -> usize {
    if matches!(tag, "script" | "style") {
        let (_, end) = scan_rcdata_until_close(html, start, tag);
        return end;
    }

    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = start;
    let mut depth = 1usize;

    while pos < len && depth > 0 {
        let Some(rel) = html[pos..].find('<') else {
            return len;
        };
        pos += rel;
        if html[pos..].starts_with("<!--") {
            pos = match html[pos + 4..].find("-->") {
                Some(end) => pos + 4 + end + 3,
                None => len,
            };
            continue;
        }
        if bytes.get(pos + 1) == Some(&b'/') {
            let (end_name, next_pos) = scan_end_tag(html, pos);
            pos = next_pos;
            if end_name == tag {
                depth -= 1;
            }
            continue;
        }
        if bytes.get(pos + 1).is_some_and(u8::is_ascii_alphabetic) {
            let (open_name, _, sc, next_pos) = scan_start_tag(html, pos);
            pos = next_pos;
            if open_name == tag && !sc {
                depth += 1;
            }
            continue;
        }
        pos += 1;
    }
    pos
}

fn scan_rcdata_until_close(html: &str, start: usize, tag: &str) -> (String, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut pos = start;

    while pos < len {
        let Some(rel) = html[pos..].find("</") else {
            return (html[start..].to_owned(), len);
        };
        let close_start = pos + rel;
        let name_start = close_start + 2;
        if let Some(cand) = html.get(name_start..name_start + tag.len())
            && cand.eq_ignore_ascii_case(tag)
        {
            let after_name = name_start + tag.len();
            let boundary = bytes.get(after_name).copied();
            if boundary.is_none()
                || boundary.is_some_and(|b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
            {
                let mut end = after_name;
                while end < len && bytes[end] != b'>' {
                    end += 1;
                }
                if end < len {
                    end += 1;
                }
                return (html[start..close_start].to_owned(), end);
            }
        }
        pos = close_start + 2;
    }

    (html[start..].to_owned(), len)
}

fn pop_to_matching_tag(open_stack: &mut Vec<usize>, nodes: &[DomNode], tag: &str) {
    if let Some(pos) = open_stack
        .iter()
        .rposition(|&idx| idx > 0 && nodes[idx].tag == tag)
    {
        open_stack.truncate(pos);
    }
}

fn auto_close_implicit_siblings(open_stack: &mut Vec<usize>, nodes: &[DomNode], incoming: &str) {
    let should_close = match incoming {
        "option" | "optgroup" => open_stack
            .last()
            .is_some_and(|&idx| nodes[idx].tag == "option"),
        "li" => open_stack.last().is_some_and(|&idx| nodes[idx].tag == "li"),
        "td" | "th" => open_stack
            .last()
            .is_some_and(|&idx| matches!(nodes[idx].tag.as_str(), "td" | "th")),
        "tr" => open_stack
            .last()
            .is_some_and(|&idx| matches!(nodes[idx].tag.as_str(), "tr" | "td" | "th")),
        "p" => open_stack.last().is_some_and(|&idx| nodes[idx].tag == "p"),
        _ => false,
    };
    if should_close && open_stack.len() > 1 {
        open_stack.pop();
        if incoming == "tr"
            && open_stack.len() > 1
            && open_stack.last().is_some_and(|&idx| nodes[idx].tag == "tr")
        {
            open_stack.pop();
        }
    }
    if incoming == "optgroup"
        && open_stack
            .last()
            .is_some_and(|&idx| nodes[idx].tag == "optgroup")
    {
        open_stack.pop();
    }
}

fn is_skipped_container_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "noscript" | "template" | "svg")
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_element_hidden(attrs: &HashMap<String, String>) -> bool {
    if attrs.contains_key("hidden") {
        return true;
    }
    if attrs
        .get("aria-hidden")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(style) = attrs.get("style")
        && style_hides_element(style)
    {
        return true;
    }
    false
}

fn style_hides_element(style: &str) -> bool {
    for decl in style.split(';') {
        let Some((prop_raw, val_raw)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop_raw.trim();
        let val = val_raw
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches("!important");
        if prop.eq_ignore_ascii_case("display") && val.eq_ignore_ascii_case("none") {
            return true;
        }
        if prop.eq_ignore_ascii_case("visibility")
            && (val.eq_ignore_ascii_case("hidden") || val.eq_ignore_ascii_case("collapse"))
        {
            return true;
        }
    }
    false
}

fn collect_label_for_map(nodes: &[DomNode]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (idx, node) in nodes.iter().enumerate() {
        if node.tag == "label"
            && let Some(target_id) = node.attr("for")
            && !target_id.is_empty()
        {
            let text = collect_visible_text(nodes, idx, true);
            if !text.is_empty() {
                map.entry(target_id.to_owned()).or_insert(text);
            }
        }
    }
    map
}

fn find_wrapping_label_text(nodes: &[DomNode], elem_idx: usize) -> Option<String> {
    let mut cursor = nodes[elem_idx].parent;
    while let Some(parent_idx) = cursor {
        if nodes[parent_idx].tag == "label" {
            let text = collect_visible_text(nodes, parent_idx, true);
            if !text.is_empty() {
                return Some(text);
            }
            return None;
        }
        cursor = nodes[parent_idx].parent;
    }
    None
}

fn extract_ax_for_dom_node(
    idx: usize,
    nodes: &[DomNode],
    label_for_map: &HashMap<String, String>,
    assigned_dom_id: i64,
    meta: Option<&InteractiveElementMeta>,
) -> Option<RawAxNode> {
    let node = &nodes[idx];
    if node.tag == "input" && input_type_of(node).eq_ignore_ascii_case("hidden") {
        return None;
    }
    let explicit_role = node
        .attr("role")
        .map(|r| r.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty());

    let tabindex = node
        .attr("tabindex")
        .and_then(|t| t.trim().parse::<i32>().ok());

    let (role, default_focusable) =
        determine_role_and_focusable(node, explicit_role.as_deref(), tabindex)?;

    // A sortable header can be a pure button wrapper too. Keep any
    // independent label, sort state, keyboard focus or data.
    if matches!(node.tag.as_str(), "td" | "th")
        && tabindex.is_none()
        && !node.has_attr("aria-sort")
        && !node.has_attr("aria-labelledby")
        && explicit_role.is_none()
        && node.attr("aria-label").is_none_or(|v| v.trim().is_empty())
        && !td_has_non_interactive_text(nodes, idx)
    {
        return None;
    }

    let focusable = if node.disabled {
        false
    } else if let Some(ti) = tabindex {
        ti >= 0
    } else {
        default_focusable
    };

    let name = compute_accessible_name(idx, nodes, label_for_map, &role);

    // Decorative <img> without accessible name
    if node.tag == "img" && explicit_role.is_none() && name.is_empty() {
        return None;
    }

    let hidden = node.hidden || is_collapsed_select_option(nodes, idx);

    Some(RawAxNode {
        role,
        name,
        value: meta.and_then(|meta| meta.value.clone()),
        states: crate::axtree::AxStates::default(),
        table: crate::axtree::TableLayout {
            row: node
                .parent
                .filter(|&parent| node.tag == "td" && nodes[parent].tag == "tr"),
            prose: false,
        },
        focusable,
        hidden,
        ignored: false,
        backend_dom_node_id: Some(assigned_dom_id),
        bounds: None,
    })
}

fn determine_role_and_focusable(
    node: &DomNode,
    explicit_role: Option<&str>,
    tabindex: Option<i32>,
) -> Option<(String, bool)> {
    if let Some(role) = explicit_role {
        if role == "none" || role == "presentation" {
            return None;
        }
        let interactive = matches!(
            role,
            "button"
                | "link"
                | "textbox"
                | "searchbox"
                | "combobox"
                | "checkbox"
                | "radio"
                | "switch"
                | "slider"
                | "spinbutton"
                | "menuitem"
                | "menuitemcheckbox"
                | "menuitemradio"
                | "tab"
                | "treeitem"
        );
        return Some((role.to_owned(), interactive));
    }

    match node.tag.as_str() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(("heading".to_owned(), false)),
        "p" => Some(("paragraph".to_owned(), false)),
        "blockquote" => Some(("blockquote".to_owned(), false)),
        "output" => Some(("status".to_owned(), false)),
        "a" if node.has_attr("href") => Some(("link".to_owned(), true)),
        "button" => Some(("button".to_owned(), true)),
        "input" => Some((map_input_role(input_type_of(node)).to_owned(), true)),
        "textarea" => Some(("textarea".to_owned(), true)),
        "select" => Some(("combobox".to_owned(), true)),
        "option" => Some(("option".to_owned(), false)),
        "main" => Some(("main".to_owned(), false)),
        "nav" => Some(("navigation".to_owned(), false)),
        "header" => Some(("banner".to_owned(), false)),
        "footer" => Some(("contentinfo".to_owned(), false)),
        "form" => Some(("form".to_owned(), false)),
        "dialog" => Some(("dialog".to_owned(), false)),
        "img" => Some(("img".to_owned(), false)),
        "table" => Some(("table".to_owned(), false)),
        "th" => {
            let role = if node
                .attr("scope")
                .is_some_and(|s| s.eq_ignore_ascii_case("row"))
            {
                "rowheader"
            } else {
                "columnheader"
            };
            Some((role.to_owned(), false))
        }
        "td" => Some(("cell".to_owned(), false)),
        _ if tabindex.is_some_and(|ti| ti >= 0) => Some(("generic".to_owned(), true)),
        _ => None,
    }
}

fn input_type_of(node: &DomNode) -> &str {
    node.attr("type").map_or("text", str::trim)
}

fn map_input_role(input_type: &str) -> &'static str {
    match input_type.to_ascii_lowercase().as_str() {
        "submit" | "button" | "reset" | "file" | "image" => "button",
        "checkbox" => "checkbox",
        "radio" => "radio",
        "search" => "searchbox",
        "range" => "slider",
        "number" => "spinbutton",
        _ => "textbox",
    }
}

fn compute_accessible_name(
    idx: usize,
    nodes: &[DomNode],
    label_for_map: &HashMap<String, String>,
    role: &str,
) -> String {
    let node = &nodes[idx];

    // 1. aria-label
    if let Some(aria) = node.attr("aria-label") {
        let norm = normalize_inline_text(aria);
        if !norm.is_empty() {
            return norm;
        }
    }

    // 2. <label for="id"> or wrapping <label>
    if let Some(id) = node.attr("id")
        && let Some(lbl) = label_for_map.get(id)
        && !lbl.is_empty()
    {
        return lbl.clone();
    }
    if matches!(node.tag.as_str(), "input" | "textarea" | "select")
        && let Some(lbl) = find_wrapping_label_text(nodes, idx)
    {
        return lbl;
    }

    // 3. placeholder
    if let Some(ph) = node.attr("placeholder") {
        let norm = normalize_inline_text(ph);
        if !norm.is_empty() {
            return norm;
        }
    }

    // 4. alt
    if let Some(alt) = node.attr("alt") {
        let norm = normalize_inline_text(alt);
        if !norm.is_empty() {
            return norm;
        }
    }

    // 5. title
    if let Some(title) = node.attr("title") {
        let norm = normalize_inline_text(title);
        if !norm.is_empty() {
            return norm;
        }
    }

    // 6. submit/button/reset input value
    if node.tag == "input" {
        let itype = input_type_of(node).to_ascii_lowercase();
        if matches!(itype.as_str(), "submit" | "button" | "reset") {
            if let Some(val) = node.attr("value") {
                let norm = normalize_inline_text(val);
                if !norm.is_empty() {
                    return norm;
                }
            }
            return match itype.as_str() {
                "submit" => "Submit".to_owned(),
                "reset" => "Reset".to_owned(),
                _ => String::new(),
            };
        }
        if itype == "file" {
            return "Choose File".to_owned();
        }
        return String::new();
    }

    // 7. <table> caption or inner visible text for name-from-content roles
    if node.tag == "table" {
        return find_table_caption(nodes, idx).unwrap_or_default();
    }
    if matches!(node.tag.as_str(), "textarea" | "select" | "img") {
        return String::new();
    }
    if is_container_author_name_only_role(role) {
        if role == "dialog" || role == "alertdialog" {
            return collect_direct_text(nodes, idx);
        }
        return String::new();
    }

    collect_visible_text(nodes, idx, false)
}

fn is_container_author_name_only_role(role: &str) -> bool {
    matches!(
        role,
        "main"
            | "navigation"
            | "banner"
            | "contentinfo"
            | "complementary"
            | "region"
            | "form"
            | "table"
            | "grid"
            | "list"
            | "listbox"
            | "menu"
            | "menubar"
            | "tablist"
            | "toolbar"
            | "tree"
            | "dialog"
            | "alertdialog"
    )
}

fn find_table_caption(nodes: &[DomNode], table_idx: usize) -> Option<String> {
    for child in &nodes[table_idx].children {
        if let DomChild::Element(child_idx) = child
            && nodes[*child_idx].tag == "caption"
            && !nodes[*child_idx].hidden
        {
            let text = collect_visible_text(nodes, *child_idx, false);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn normalized_input_type(node: &DomNode) -> String {
    let value = input_type_of(node).to_ascii_lowercase();
    match value.as_str() {
        "hidden" | "text" | "search" | "tel" | "url" | "email" | "password" | "date" | "month"
        | "week" | "time" | "datetime-local" | "number" | "range" | "color" | "checkbox"
        | "radio" | "file" | "submit" | "image" | "reset" | "button" => value,
        _ => "text".to_owned(),
    }
}

fn normalize_line_breaks(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

fn crlf(value: &str) -> String {
    normalize_line_breaks(value).replace('\n', "\r\n")
}

fn sanitize_input_value(input_type: &str, multiple_email: bool, value: &str) -> String {
    match input_type {
        "text" | "search" | "tel" | "password" => value.replace(['\r', '\n'], ""),
        "email" if multiple_email => value
            .replace(['\r', '\n'], "")
            .split(',')
            .map(str::trim_ascii)
            .collect::<Vec<_>>()
            .join(","),
        "url" | "email" => value.replace(['\r', '\n'], "").trim_ascii().to_owned(),
        _ => value.to_owned(),
    }
}

fn parse_html_nonnegative_integer(value: &str) -> Option<usize> {
    let value = value.trim_ascii_start();
    let digits = value
        .strip_prefix('+')
        .unwrap_or(value)
        .split(|c: char| !c.is_ascii_digit())
        .next()?;
    (!digits.is_empty()).then(|| digits.parse().unwrap_or(usize::MAX))
}

fn is_ascii_domain_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn valid_form_email(value: &str, multiple: bool) -> bool {
    (multiple || !value.contains(','))
        && value.split(',').all(|address| {
            address.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && local
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_`{|}~".contains(&b))
                    && domain.split('.').all(is_ascii_domain_label)
            })
        })
}

fn validate_form_url(value: &str) -> Result<(), &'static str> {
    const UNSUPPORTED: &str = "URL validation supports ordinary ASCII HTTP and HTTPS URLs";
    const INVALID: &str = "invalid absolute URL";
    let (scheme, _) = value.split_once(':').ok_or(INVALID)?;
    if !is_valid_scheme(scheme) {
        return Err(INVALID);
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(UNSUPPORTED);
    }
    if !value.is_ascii() {
        return Err(UNSUPPORTED);
    }
    if value
        .bytes()
        .any(|b| !b.is_ascii_alphanumeric() && !b"!$&'()*+,-./:;=?@_~%#[]".contains(&b))
        || value.match_indices('%').any(|(at, _)| {
            !value
                .as_bytes()
                .get(at + 1..at + 3)
                .is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return Err(INVALID);
    }
    let url = value.parse::<Uri>().map_err(|_| INVALID)?;
    let authority = url.authority().ok_or(INVALID)?.as_str();
    if authority.contains(['@', '%']) {
        return Err(UNSUPPORTED);
    }
    let host_and_port = authority
        .rsplit_once(']')
        .map_or(authority, |(_, tail)| tail);
    if host_and_port
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(INVALID);
    }
    let parsed = parse_url(value).ok_or(INVALID)?;
    if authority.starts_with('[') {
        parsed
            .host
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| INVALID)?;
    } else {
        let host = parsed.host.strip_suffix('.').unwrap_or(&parsed.host);
        let last = host.rsplit('.').next().unwrap_or_default();
        if last.bytes().all(|byte| byte.is_ascii_digit())
            || last
                .strip_prefix("0x")
                .is_some_and(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            // WHATWG numeric host parsing also accepts short, octal and hex IPs.
            // Restrict the supported subset to canonical dotted IPv4.
            parsed
                .host
                .parse::<std::net::Ipv4Addr>()
                .map_err(|_| UNSUPPORTED)?;
        } else if !host.split('.').all(is_ascii_domain_label) {
            return Err(UNSUPPORTED);
        }
    }
    Ok(())
}

fn has_form_number_syntax(value: &str) -> bool {
    let mantissa = value.split(['e', 'E']).next().unwrap_or_default();
    !value.starts_with('+')
        && !mantissa.ends_with('.')
        && value.parse::<f64>().is_ok_and(f64::is_finite)
}

const FORM_NUMBER_SCALE: i64 = 1_000_000;

fn scaled_form_number(value: &str) -> Option<i64> {
    if !has_form_number_syntax(value) || value.contains(['e', 'E']) {
        return None;
    }
    let absolute = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = absolute.split_once('.').unwrap_or((absolute, ""));
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let places = u32::try_from(fraction.len()).ok()?;
    let multiplier = 10_i64.pow(6_u32.checked_sub(places)?);
    let fraction: i64 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let scaled = whole
        .checked_mul(FORM_NUMBER_SCALE)?
        .checked_add(fraction * multiplier)?;
    (scaled <= 1_000_000_000 * FORM_NUMBER_SCALE).then_some(if value.starts_with('-') {
        -scaled
    } else {
        scaled
    })
}

fn collect_select_state(nodes: &[DomNode], select_idx: usize) -> SelectState {
    let select = &nodes[select_idx];
    let multiple = select.has_attr("multiple");
    let display_size = select
        .attr("size")
        .and_then(parse_html_nonnegative_integer)
        .filter(|size| *size > 0)
        .unwrap_or(if multiple { 4 } else { 1 });
    let options = element_children(select)
        .flat_map(|idx| {
            let direct = (nodes[idx].tag == "option").then_some(idx).into_iter();
            let grouped = (nodes[idx].tag == "optgroup")
                .then(|| element_children(&nodes[idx]))
                .into_iter()
                .flatten()
                .filter(|&i| nodes[i].tag == "option");
            direct.chain(grouped)
        })
        .map(|idx| {
            let node = &nodes[idx];
            let label = collect_raw_text(nodes, idx)
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let value = node
                .attr("value")
                .map_or_else(|| label.clone(), ToOwned::to_owned);
            SelectOption {
                dom_idx: idx,
                value,
                label: node
                    .attr("label")
                    .filter(|s| !s.is_empty())
                    .map_or(label, ToOwned::to_owned),
                disabled: node.disabled,
                initially_selected: node.has_attr("selected"),
            }
        })
        .collect::<Vec<_>>();

    let mut selected = options
        .iter()
        .enumerate()
        .filter(|(_, option)| option.initially_selected)
        .map(|(idx, _)| idx);
    let defaults = if multiple {
        selected.collect()
    } else {
        selected
            .next_back()
            .or_else(|| {
                if display_size > 1 {
                    None
                } else {
                    options.iter().position(|option| !option.disabled)
                }
            })
            .into_iter()
            .collect::<Vec<_>>()
    };
    let placeholder = (display_size == 1
        && options.first().is_some_and(|option| {
            option.value.is_empty() && nodes[option.dom_idx].parent == Some(select_idx)
        }))
    .then_some(0);
    SelectState {
        options,
        selected: defaults.clone(),
        defaults,
        multiple,
        placeholder,
    }
}

fn element_children(node: &DomNode) -> impl Iterator<Item = usize> + '_ {
    node.children.iter().filter_map(|child| match child {
        DomChild::Element(idx) => Some(*idx),
        DomChild::Text(_) => None,
    })
}

fn find_ancestor_select_dom_id(
    nodes: &[DomNode],
    option_idx: usize,
    select_dom_ids: &HashMap<usize, i64>,
) -> Option<i64> {
    let mut cursor = nodes[option_idx].parent;
    while let Some(parent_idx) = cursor {
        if nodes[parent_idx].tag == "select" {
            return select_dom_ids.get(&parent_idx).copied();
        }
        cursor = nodes[parent_idx].parent;
    }
    None
}

fn is_collapsed_select_option(nodes: &[DomNode], elem_idx: usize) -> bool {
    if nodes[elem_idx].tag != "option" {
        return false;
    }
    let mut cursor = nodes[elem_idx].parent;
    while let Some(parent_idx) = cursor {
        if nodes[parent_idx].tag == "select" {
            let select = &nodes[parent_idx];
            if select.has_attr("multiple") {
                return false;
            }
            let size_expanded = select
                .attr("size")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .is_some_and(|n| n > 1);
            return !size_expanded;
        }
        cursor = nodes[parent_idx].parent;
    }
    false
}

fn build_interactive_meta(
    idx: usize,
    nodes: &[DomNode],
    select_dom_ids: &HashMap<usize, i64>,
    form_id: Option<usize>,
    dom_id: i64,
    document_id: i64,
) -> Option<InteractiveElementMeta> {
    let node = &nodes[idx];
    let mut input_type = None;
    let mut select = None;
    let mut parent_select_dom_id = None;
    let initial_value = match node.tag.as_str() {
        "a" => None,
        "button" => {
            input_type = node.attr("type").map(str::to_ascii_lowercase);
            None
        }
        "input" => {
            let kind = normalized_input_type(node);
            let value = match kind.as_str() {
                "submit" | "button" | "reset" | "image" => None,
                "checkbox" | "radio" => Some(node.has_attr("checked").to_string()),
                "file" => Some(String::new()),
                _ => Some(sanitize_input_value(
                    &kind,
                    node.has_attr("multiple"),
                    node.attr("value")
                        .filter(|value| kind != "number" || has_form_number_syntax(value))
                        .unwrap_or_default(),
                )),
            };
            input_type = Some(kind);
            value
        }
        "textarea" => Some(collect_raw_text(nodes, idx)),
        "select" => {
            let state = collect_select_state(nodes, idx);
            let value = state.value();
            select = Some(state);
            Some(value)
        }
        "option" => {
            parent_select_dom_id = find_ancestor_select_dom_id(nodes, idx, select_dom_ids);
            node.attr("value").map(ToOwned::to_owned)
        }
        _ => return None,
    };

    let constraints = FormConstraints::from_node(node, input_type.as_deref());
    let file_input =
        (input_type.as_deref() == Some("file") && node.tag == "input").then(|| FileInputState {
            multiple: node.has_attr("multiple"),
            directory: node.has_attr("webkitdirectory"),
            selected: Vec::new(),
        });
    let disables_actions = |ancestor: &DomNode| {
        ancestor.has_attr("inert")
            || ancestor
                .attr("aria-disabled")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    };
    let mut in_datalist = false;
    let mut inert_or_aria_disabled = disables_actions(node);
    let mut parent = node.parent;
    while let Some(parent_idx) = parent {
        let ancestor = &nodes[parent_idx];
        in_datalist |= ancestor.tag == "datalist";
        inert_or_aria_disabled |= disables_actions(ancestor);
        if in_datalist && inert_or_aria_disabled {
            break;
        }
        parent = ancestor.parent;
    }
    Some(InteractiveElementMeta {
        dom_id,
        document_id,
        dom_idx: idx,
        tag: node.tag.clone(),
        input_type,
        name_attr: node.attr("name").map(ToOwned::to_owned),
        href: if node.tag == "a" {
            node.attr("href").map(ToOwned::to_owned)
        } else {
            None
        },
        form_id,
        disabled: node.disabled,
        readonly: node.has_attr("readonly"),
        inert_or_aria_disabled,
        aria_readonly: node.attr("aria-readonly") == Some("true"),
        in_datalist,
        constraints,
        value: initial_value.clone(),
        initial_value,
        user_edited: false,
        checked_value: node.attr("value").unwrap_or("on").to_owned(),
        submit_value: node.attr("value").map(ToOwned::to_owned),
        select,
        file_input,
        parent_select_dom_id,
        submit_action: node.attr("formaction").map(ToOwned::to_owned),
        submit_method: node.attr("formmethod").map(ToOwned::to_owned),
        submit_enctype: node.attr("formenctype").map(ToOwned::to_owned),
        submit_no_validate: node.has_attr("formnovalidate"),
    })
}

fn td_has_non_interactive_text(nodes: &[DomNode], td_idx: usize) -> bool {
    let mut buf = String::new();
    collect_non_interactive_text_rec(nodes, td_idx, &mut buf);
    !normalize_inline_text(&buf).is_empty()
}

fn collect_non_interactive_text_rec(nodes: &[DomNode], elem_idx: usize, out: &mut String) {
    for child in &nodes[elem_idx].children {
        match child {
            DomChild::Text(t) => {
                out.push_str(t);
                out.push(' ');
            }
            DomChild::Element(child_idx) => {
                let child_node = &nodes[*child_idx];
                if child_node.hidden {
                    continue;
                }
                if matches!(
                    child_node.tag.as_str(),
                    "button" | "input" | "select" | "textarea" | "a"
                ) {
                    continue;
                }
                if child_node.tag == "img" {
                    if let Some(alt) = child_node.attr("alt") {
                        out.push_str(alt);
                        out.push(' ');
                    }
                    continue;
                }
                collect_non_interactive_text_rec(nodes, *child_idx, out);
            }
        }
    }
}

fn collect_raw_text(nodes: &[DomNode], elem_idx: usize) -> String {
    let mut out = String::new();
    for child in &nodes[elem_idx].children {
        if let DomChild::Text(t) = child {
            out.push_str(t);
        }
    }
    out
}

fn collect_direct_text(nodes: &[DomNode], elem_idx: usize) -> String {
    let mut out = String::new();
    for child in &nodes[elem_idx].children {
        if let DomChild::Text(t) = child {
            out.push_str(t);
            out.push(' ');
        }
    }
    normalize_inline_text(&out)
}

fn collect_visible_text(nodes: &[DomNode], elem_idx: usize, skip_form_controls: bool) -> String {
    let mut buf = String::new();
    collect_visible_text_rec(nodes, elem_idx, skip_form_controls, &mut buf);
    normalize_inline_text(&buf)
}

fn collect_visible_text_rec(
    nodes: &[DomNode],
    elem_idx: usize,
    skip_form_controls: bool,
    out: &mut String,
) {
    for child in &nodes[elem_idx].children {
        match child {
            DomChild::Text(t) => {
                out.push_str(t);
                out.push(' ');
            }
            DomChild::Element(child_idx) => {
                let child_node = &nodes[*child_idx];
                if child_node.hidden {
                    continue;
                }
                if skip_form_controls
                    && matches!(child_node.tag.as_str(), "input" | "select" | "textarea")
                {
                    continue;
                }
                if child_node.tag == "img" {
                    if let Some(alt) = child_node.attr("alt") {
                        out.push_str(alt);
                        out.push(' ');
                    }
                    continue;
                }
                collect_visible_text_rec(nodes, *child_idx, skip_form_controls, out);
            }
        }
    }
}

fn normalize_inline_text(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;

    while let Some(rel) = input[pos..].find('&') {
        out.push_str(&input[pos..pos + rel]);
        let amp = pos + rel;
        if let Some(semi_rel) = input[amp + 1..].find(';')
            && semi_rel <= 16
        {
            let entity = &input[amp + 1..amp + 1 + semi_rel];
            if let Some(decoded) = decode_single_entity(entity) {
                out.push_str(&decoded);
                pos = amp + 1 + semi_rel + 1;
                continue;
            }
        }
        out.push('&');
        pos = amp + 1;
    }
    out.push_str(&input[pos..]);
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(num) = entity.strip_prefix('#') {
        let code_point = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        if code_point == 0 {
            return None;
        }
        return char::from_u32(code_point).map(|c| c.to_string());
    }

    let mapped = match entity {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "\u{2014}",
        "ndash" => "\u{2013}",
        "hellip" => "\u{2026}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "bull" => "\u{2022}",
        "times" => "\u{00D7}",
        "rarr" => "\u{2192}",
        "larr" => "\u{2190}",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        _ => return None,
    };
    Some(mapped.to_owned())
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::axtree::STALE_ELEMENT_REF_CODE;
    use crate::driver::MouseButton;
    use sahasra_core::SnapshotMode;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn config_defaults_and_serde_roundtrip() {
        let cfg = NativeHttpEcoConfig::default();
        assert_eq!(cfg.request_timeout, Duration::from_secs(10));
        assert_eq!(cfg.max_redirects, 5);
        assert_eq!(cfg.max_body_bytes, 4 * 1024 * 1024);
        assert_eq!(cfg.user_agent, DEFAULT_USER_AGENT);

        let from_empty: NativeHttpEcoConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, cfg);

        let serialized = serde_json::to_string(&cfg).unwrap();
        let roundtrip: NativeHttpEcoConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, cfg);
    }

    #[test]
    fn html_parser_skips_scripts_styles_comments_and_decodes_entities() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
  <title>Docs &amp; Guides &mdash; v1 &#x27;Alpha&#x27;</title>
  <style>
    .btn::after { content: "<button>Style Fake</button>"; }
  </style>
</head>
<body>
  <!-- <a href="/comment">Commented Link</a> -->
  <noscript><button>NoScript Fake</button></noscript>
  <template><button>Template Fake</button></template>
  <svg><title>SVG Icon</title><text>SVG Fake</text></svg>
  <header aria-label="Site Header">
    <h1>Overview &lt;Core&gt; &ndash; Ready</h1>
    <nav aria-label="Main Nav">
      <a href="/docs">Docs &amp; API</a>
    </nav>
  </header>
  <main>
    <label for="promo">Promo Code</label>
    <input id="promo" name="promo" placeholder="Fallback Placeholder" value="" />
    <input id="aria-input" aria-label="Explicit Label" placeholder="Ignored Placeholder" />
    <div style="display: none"><button>Hidden Style Btn</button></div>
    <button aria-hidden="true">Hidden Aria Btn</button>
    <button hidden>Hidden Attr Btn</button>
    <input type="submit" value="Apply &quot;Now&quot;" />
    <select name="mode" aria-label="Mode">
      <option value="eco">Eco Mode</option>
      <option value="full" selected>Full Mode</option>
    </select>
    <img src="/logo.png" alt="Sahasra Logo" />
    <img src="/spacer.gif" alt="" />
  </main>
  <script>
    if (1 < 2 && 3 > 1) {
      document.body.innerHTML = "<button>Script Fake</button>";
    }
  </script>
</body>
</html>"#;

        let (title, nodes) = parse_html_to_ax_nodes(html);
        assert_eq!(title, "Docs & Guides \u{2014} v1 'Alpha'");

        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert!(!names.contains(&"Style Fake"));
        assert!(!names.contains(&"Commented Link"));
        assert!(!names.contains(&"NoScript Fake"));
        assert!(!names.contains(&"Template Fake"));
        assert!(!names.contains(&"SVG Fake"));
        assert!(!names.contains(&"Script Fake"));

        // ARIA precedence: <label for> beats placeholder, aria-label beats placeholder
        let promo = nodes.iter().find(|n| n.name == "Promo Code").unwrap();
        assert_eq!(promo.role, "textbox");
        assert!(promo.focusable);
        assert!(!promo.hidden);

        let explicit = nodes.iter().find(|n| n.name == "Explicit Label").unwrap();
        assert_eq!(explicit.role, "textbox");

        // Hidden elements are flagged hidden so SnapshotEngine prunes them
        for hidden_name in ["Hidden Style Btn", "Hidden Aria Btn", "Hidden Attr Btn"] {
            let n = nodes.iter().find(|n| n.name == hidden_name).unwrap();
            assert!(n.hidden, "{hidden_name} must be marked hidden");
        }

        // Submit button value becomes accessible name with decoded quotes
        let submit = nodes.iter().find(|n| n.name == "Apply \"Now\"").unwrap();
        assert_eq!(submit.role, "button");
        assert_eq!(submit.value, None);

        // Select defaults to selected option value
        let select = nodes.iter().find(|n| n.name == "Mode").unwrap();
        assert_eq!(select.role, "combobox");
        assert_eq!(select.value.as_deref(), Some("full"));

        // Img with alt kept, decorative img with empty alt omitted
        assert!(
            nodes
                .iter()
                .any(|n| n.role == "img" && n.name == "Sahasra Logo")
        );
        assert_eq!(nodes.iter().filter(|n| n.role == "img").count(), 1);

        // Monotonic backend_dom_node_id assigned to every node
        let mut prev_id = 0i64;
        for n in &nodes {
            let id = n.backend_dom_node_id.unwrap();
            assert!(id > prev_id);
            prev_id = id;
        }
    }

    #[test]
    fn cookie_jar_parses_matches_overwrites_and_deletes() {
        let mut jar = CookieJar::default();
        let url_root = parse_url("http://app.example.com/checkout/step1").unwrap();

        jar.ingest_set_cookies(
            &url_root,
            &[
                "sid=v1; Path=/; HttpOnly; SameSite=Lax".to_owned(),
                "scoped=yes; Path=/checkout; Domain=.example.com".to_owned(),
                "sec=secret; Path=/; Secure".to_owned(),
            ],
        );

        // Matches /checkout and /checkout/step2, NOT /checkout2
        let on_checkout = parse_url("http://sub.example.com/checkout/step2").unwrap();
        let hdr = jar.cookie_header_for(&on_checkout).unwrap();
        assert!(hdr.contains("scoped=yes"));
        assert!(!hdr.contains("sid=v1")); // host-only for app.example.com
        assert!(!hdr.contains("sec=secret")); // Secure cookie not sent over HTTP

        let on_prefix_trap = parse_url("http://app.example.com/checkout2").unwrap();
        let hdr2 = jar.cookie_header_for(&on_prefix_trap).unwrap();
        assert_eq!(hdr2, "sid=v1");

        // Overwrite same (name, domain, path)
        jar.ingest_set_cookies(&url_root, &["sid=v2; Path=/".to_owned()]);
        let hdr3 = jar.cookie_header_for(&on_prefix_trap).unwrap();
        assert_eq!(hdr3, "sid=v2");

        // Max-Age=0 deletes cookie
        jar.ingest_set_cookies(&url_root, &["sid=; Path=/; Max-Age=0".to_owned()]);
        assert!(jar.cookie_header_for(&on_prefix_trap).is_none());

        // Past Expires deletes cookie
        jar.ingest_set_cookies(
            &url_root,
            &["scoped=; Domain=example.com; Path=/checkout; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
                .to_owned()],
        );
        assert!(jar.cookie_header_for(&on_checkout).is_none());

        // Secure cookie is still preserved in export and sent on https
        let https_url = parse_url("https://app.example.com/").unwrap();
        assert_eq!(
            jar.cookie_header_for(&https_url).as_deref(),
            Some("sec=secret")
        );
    }

    #[test]
    fn relative_url_and_redirect_resolution() {
        let base = "http://127.0.0.1:8080/a/b/page.html?x=1#top";
        assert_eq!(
            resolve_url(base, "/docs").unwrap(),
            "http://127.0.0.1:8080/docs"
        );
        assert_eq!(
            resolve_url(base, "../c/next?k=2").unwrap(),
            "http://127.0.0.1:8080/a/c/next?k=2"
        );
        assert_eq!(
            resolve_url(base, "?state=filtered").unwrap(),
            "http://127.0.0.1:8080/a/b/page.html?state=filtered"
        );
        assert_eq!(
            resolve_url(base, "#section-2").unwrap(),
            "http://127.0.0.1:8080/a/b/page.html?x=1#section-2"
        );
        assert_eq!(
            resolve_url(base, "//other.local/path").unwrap(),
            "http://other.local/path"
        );
        assert_eq!(
            resolve_url(base, "http://example.org/abs").unwrap(),
            "http://example.org/abs"
        );
    }

    #[tokio::test]
    async fn capabilities_unsupported_methods_and_close() {
        let driver = NativeHttpEcoDriver::new();
        assert_eq!(driver.memory_rss_mb(), Some(2));
        let caps = driver.capabilities();
        assert_eq!(caps.engine, BrowserEngine::NativeHttpEco);
        assert!(!caps.supports_js);
        assert!(!caps.supports_screencast);
        assert!(!caps.supports_input_dispatch);
        assert!(!caps.supports_zero_restart_takeover);
        assert!(caps.supports_cookies_storage);
        assert_eq!(caps.license, "Apache-2.0");

        assert!(
            driver
                .start_screencast(ScreencastConfig::default())
                .await
                .is_err()
        );
        assert!(driver.stop_screencast().await.is_err());
        assert!(
            driver
                .dispatch_pointer_input(PointerInputEvent::down(1.0, 2.0, MouseButton::Left))
                .await
                .is_err()
        );
        assert!(
            driver
                .dispatch_key_input(KeyInputEvent::key_down("a"))
                .await
                .is_err()
        );

        let blank = driver.navigate("about:blank").await.unwrap();
        assert_eq!(blank.url, "about:blank");
        assert_eq!(blank.http_status, Some(200));
        // Unreachable loopback HTTPS port exercises native TLS connector cleanly offline
        assert!(driver.navigate("https://127.0.0.1:1/").await.is_err());

        driver.close().await.unwrap();
        assert!(driver.is_closed().await);
        assert!(driver.current_url().await.is_err());
    }

    fn find_handle_by_name(snap: &SnapshotResponse, name: &str) -> String {
        snap.nodes
            .iter()
            .find(|n| n.name == name)
            .unwrap()
            .handle
            .clone()
    }

    fn find_value_by_handle<'a>(snap: &'a SnapshotResponse, handle: &str) -> Option<&'a str> {
        snap.nodes
            .iter()
            .find(|n| n.handle == handle)
            .and_then(|n| n.value.as_deref())
    }

    #[tokio::test]
    async fn data_urls_form_mutations_and_reset() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");

        let form_html = "<title>Form Lab</title><form>\
            <label for='code'>Promo</label><input id='code' name='code' value='' />\
            <label><input type='checkbox' name='agree' /> Agree</label>\
            <label><input type='radio' name='tier' value='eco' checked /> Eco</label>\
            <label><input type='radio' name='tier' value='full' /> Full</label>\
            <button type='reset'>Reset</button>\
            </form>";
        let nav = driver
            .navigate(&format!("data:text/html;charset=utf-8,{form_html}"))
            .await
            .unwrap();
        assert_eq!(nav.title, "Form Lab");

        let snap1 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        let promo_h = find_handle_by_name(&snap1, "Promo");
        let agree_h = find_handle_by_name(&snap1, "Agree");
        let full_radio_h = find_handle_by_name(&snap1, "Full");
        let reset_h = find_handle_by_name(&snap1, "Reset");

        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: promo_h.clone(),
                            text: "SAVE20".to_owned(),
                            submit: false,
                        },
                        ActKind::Click {
                            handle: agree_h.clone(),
                        },
                        ActKind::Click {
                            handle: full_radio_h.clone(),
                        },
                    ],
                },
            )
            .await
            .unwrap();

        let diff = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: Some(snap1.rev),
                    max_nodes: None,
                    include_text: false,
                    selector: None,
                    include_iframes: false,
                },
            )
            .await
            .unwrap();
        assert!(diff.changed);
        assert!(diff.text.contains("value=\"SAVE20\""));
        assert_eq!(find_value_by_handle(&diff, &agree_h), Some("true"));
        assert_eq!(find_value_by_handle(&diff, &full_radio_h), Some("true"));

        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: reset_h }],
                },
            )
            .await
            .unwrap();
        let after_reset = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(find_value_by_handle(&after_reset, &promo_h), Some(""));
        assert_eq!(find_value_by_handle(&after_reset, &agree_h), Some("false"));
    }

    #[tokio::test]
    async fn base64_data_url_stale_handle_and_history_bounds() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");

        driver.navigate("about:blank").await.unwrap();
        assert!(driver.go_back().await.is_err());

        let nav = driver
            .navigate("data:text/html,<title>Page One</title><button>Go</button>")
            .await
            .unwrap();
        assert_eq!(nav.title, "Page One");
        let snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        let go_h = snap.nodes[0].handle.clone();

        // Base64 data URL: <title>B64</title><h1>Decoded</h1>
        let b64_nav = driver
            .navigate("data:text/html;base64,PHRpdGxlPkI2NDwvdGl0bGU+PGgxPkRlY29kZWQ8L2gxPg==")
            .await
            .unwrap();
        assert_eq!(b64_nav.title, "B64");

        let stale_err = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click { handle: go_h }],
                },
            )
            .await
            .unwrap_err();
        assert!(stale_err.to_string().contains(STALE_ELEMENT_REF_CODE));

        assert_eq!(driver.go_back().await.unwrap().title, "Page One");
        assert_eq!(driver.go_back().await.unwrap().url, "about:blank");
        assert!(driver.go_back().await.is_err());
        assert_eq!(driver.go_forward().await.unwrap().title, "Page One");
        assert_eq!(driver.go_forward().await.unwrap().title, "B64");
        assert!(driver.go_forward().await.is_err());
    }

    #[tokio::test]
    async fn per_origin_local_and_session_storage_and_eval() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");

        let mut ls_a = BTreeMap::new();
        ls_a.insert("token".to_owned(), "origin-a".to_owned());
        driver
            .import_storage(&StorageSnapshot {
                url: "https://alpha.example.com/app".to_owned(),
                cookies: Vec::new(),
                local_storage: ls_a,
            })
            .await
            .unwrap();
        assert_eq!(
            driver
                .get_local_storage_item("token")
                .await
                .unwrap()
                .as_deref(),
            Some("origin-a")
        );

        let mut ls_b = BTreeMap::new();
        ls_b.insert("token".to_owned(), "origin-b".to_owned());
        driver
            .import_storage(&StorageSnapshot {
                url: "https://beta.example.com/app".to_owned(),
                cookies: Vec::new(),
                local_storage: ls_b,
            })
            .await
            .unwrap();
        assert_eq!(
            driver
                .get_local_storage_item("token")
                .await
                .unwrap()
                .as_deref(),
            Some("origin-b")
        );

        driver.set_session_storage_item("step", "2").await.unwrap();
        assert_eq!(
            driver
                .get_session_storage_item("step")
                .await
                .unwrap()
                .as_deref(),
            Some("2")
        );
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Eval {
                        expression:
                            "localStorage.setItem('k', 'v1'); sessionStorage.setItem('s', 'v2')"
                                .to_owned(),
                    }],
                },
            )
            .await
            .unwrap();
        assert_eq!(
            driver.get_local_storage_item("k").await.unwrap().as_deref(),
            Some("v1")
        );
        assert_eq!(
            driver
                .get_session_storage_item("s")
                .await
                .unwrap()
                .as_deref(),
            Some("v2")
        );
        assert!(
            driver
                .act(
                    &hand,
                    &ActRequest {
                        actions: vec![ActKind::Eval {
                            expression: "throw new Error('boom')".to_owned(),
                        }],
                    },
                )
                .await
                .is_err()
        );
    }

    async fn spawn_test_http_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or_default();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let cookie_hdr = req
                        .lines()
                        .find(|l| starts_with_ignore_ascii_case(l, "cookie:"))
                        .and_then(|l| l.split_once(':'))
                        .map(|(_, v)| v.trim().to_owned())
                        .unwrap_or_default();
                    let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                    let resp = build_test_http_response(method, path, &cookie_hdr, body);
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    fn build_test_http_response(method: &str, path: &str, cookie_hdr: &str, body: &str) -> String {
        match (method, path) {
            ("GET", "/redir") => "HTTP/1.1 302 Found\r\n\
                 Location: /form\r\n\
                 Set-Cookie: hop=yes; Path=/\r\n\
                 Content-Length: 0\r\n\
                 Connection: close\r\n\r\n"
                .to_owned(),
            ("GET", "/form") => {
                let html = format!(
                    "<title>Checkout</title>\
                     <span role=\"status\">cookie:{cookie_hdr}</span>\
                     <form method=\"post\" action=\"/submit\">\
                       <input type=\"hidden\" name=\"csrf\" value=\"tok1\" />\
                       <label for=\"promo\">Promo</label>\
                       <input id=\"promo\" name=\"promo\" value=\"\" />\
                       <button type=\"submit\">Submit</button>\
                     </form>"
                );
                format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html\r\n\
                     Set-Cookie: sid=abc; Path=/; HttpOnly\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{html}",
                    html.len()
                )
            }
            ("POST", "/submit") => {
                let html = format!(
                    "<title>Confirmed</title>\
                     <span role=\"status\">posted:{body}|cookie:{cookie_hdr}</span>"
                );
                format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{html}",
                    html.len()
                )
            }
            ("GET", "/big") => {
                let html = "x".repeat(256);
                format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{html}",
                    html.len()
                )
            }
            _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned(),
        }
    }

    #[tokio::test]
    async fn http_redirect_cookies_form_post_and_body_limit() {
        let (base, server) = spawn_test_http_server().await;
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");

        let nav = driver.navigate(&format!("{base}/redir")).await.unwrap();
        assert_eq!(nav.url, format!("{base}/form"));
        assert_eq!(nav.title, "Checkout");

        let snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert!(snap.text.contains("cookie:hop=yes"));

        let promo_h = snap
            .nodes
            .iter()
            .find(|n| n.name == "Promo")
            .unwrap()
            .handle
            .clone();
        let submit_h = snap
            .nodes
            .iter()
            .find(|n| n.name == "Submit")
            .unwrap()
            .handle
            .clone();

        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: promo_h,
                            text: "SAVE10".to_owned(),
                            submit: false,
                        },
                        ActKind::Click { handle: submit_h },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(driver.title().await.unwrap(), "Confirmed");
        let confirmed = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert!(confirmed.text.contains("posted:csrf=tok1&promo=SAVE10"));
        assert!(confirmed.text.contains("hop=yes"));
        assert!(confirmed.text.contains("sid=abc"));

        let tiny = NativeHttpEcoDriver::with_config(NativeHttpEcoConfig {
            max_body_bytes: 64,
            ..NativeHttpEcoConfig::default()
        });
        assert!(tiny.navigate(&format!("{base}/big")).await.is_err());

        // Transfer exported storage + cookies onto a fresh driver -> sends cookies on live HTTP
        driver
            .set_local_storage_item("theme", "dark")
            .await
            .unwrap();
        let mut exported = driver.export_storage().await.unwrap();
        exported.url = format!("{base}/form");
        let fresh = NativeHttpEcoDriver::new();
        fresh.import_storage(&exported).await.unwrap();
        let fresh_snap = fresh
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert!(fresh_snap.text.contains("hop=yes"));
        assert!(fresh_snap.text.contains("sid=abc"));
        assert_eq!(
            fresh
                .get_local_storage_item("theme")
                .await
                .unwrap()
                .as_deref(),
            Some("dark")
        );

        // Reload invalidates prior handles
        let fresh_promo_h = find_handle_by_name(&fresh_snap, "Promo");
        fresh.reload().await.unwrap();
        let reload_stale = fresh
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: fresh_promo_h,
                    }],
                },
            )
            .await
            .unwrap_err();
        assert!(reload_stale.to_string().contains(STALE_ELEMENT_REF_CODE));

        // Zero max_redirects rejects redirect cleanly
        let no_redir = NativeHttpEcoDriver::with_config(NativeHttpEcoConfig {
            max_redirects: 0,
            ..NativeHttpEcoConfig::default()
        });
        assert!(no_redir.navigate(&format!("{base}/redir")).await.is_err());

        server.abort();
    }

    #[tokio::test]
    async fn native_table_ranges_preserve_repeated_data_and_original_handles() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");
        let html = r"<table>
          <tr><td>Alpha</td><td>Pending</td><td>7</td><td>7</td></tr>
          <tr><td>Beta</td><td>Pending</td><td>7</td><td>7</td></tr>
          </table>
          <table><tr><td>Single entry</td><td hidden>Secret</td></tr></table>";
        driver
            .navigate(&format!("data:text/html,{html}"))
            .await
            .unwrap();
        let snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        let rows = snap
            .text
            .lines()
            .filter(|s| s.starts_with("@h1:"))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                r#"@h1:e1..e4 cell "Alpha" "Pending" "7" "7""#,
                r#"@h1:e5..e8 cell "Beta" "Pending" "7" "7""#
            ]
        );
        assert_eq!(snap.nodes.len(), 8);
        assert_eq!(snap.nodes[1].name, snap.nodes[5].name);
        assert_ne!(snap.nodes[1].handle, snap.nodes[5].handle);
        let detail = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    include_text: true,
                    ..SnapshotRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(detail.nodes.iter().any(|n| n.name == "Single entry"));
        assert!(!detail.nodes.iter().any(|n| n.name == "Secret"));
    }

    #[tokio::test]
    async fn html_parser_prunes_static_prose_tables_collapsed_options_and_closed_dialogs() {
        let html = r#"<title>Compaction Parity</title>
            <table class="prose">
              <thead><tr><th>Axis</th><th>Cost</th></tr></thead>
              <tbody><tr><td>Engine</td><td>Low</td></tr></tbody>
            </table>
            <table aria-label="Named Spec">
              <thead><tr><th>Metric</th></tr></thead>
              <tbody><tr><td>P95</td></tr></tbody>
            </table>
            <table class="interactive">
              <thead><tr><th>Hand</th><th>Action</th></tr></thead>
              <tbody><tr><td>hand-01</td><td><button>Observe</button></td></tr></tbody>
            </table>
            <select aria-label="Mode">
              <option value="eco" selected>Eco</option>
              <option value="full">Full</option>
            </select>
            <select aria-label="Tags" multiple>
              <option value="alpha">Alpha</option>
            </select>
            <dialog id="closed-modal">
              <h2>Hidden Modal</h2>
              <button>Hidden Confirm</button>
            </dialog>
            <dialog id="open-modal" open>
              <h2>Visible Modal</h2>
              <button>Visible Confirm</button>
            </dialog>"#;

        let (_, nodes) = parse_html_to_ax_nodes(html);
        let is_hidden = |name: &str| nodes.iter().find(|n| n.name == name).map(|n| n.hidden);
        assert_eq!(is_hidden("Axis"), Some(true));
        assert_eq!(is_hidden("Low"), Some(true));
        assert_eq!(is_hidden("P95"), Some(false));
        assert_eq!(is_hidden("hand-01"), Some(false));
        assert_eq!(is_hidden("Eco"), Some(true));
        assert_eq!(is_hidden("Alpha"), Some(false));
        assert_eq!(is_hidden("Hidden Confirm"), Some(true));
        assert_eq!(is_hidden("Visible Confirm"), Some(false));

        // Selecting an option via ActKind::Type still works on collapsed <select>
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h1");
        driver
            .navigate(&format!("data:text/html,{html}"))
            .await
            .unwrap();
        let snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert!(!snap.nodes.iter().any(|n| n.name == "Hidden Confirm"));
        assert!(!snap.nodes.iter().any(|n| n.name == "Axis"));
        assert!(
            !snap
                .nodes
                .iter()
                .any(|n| n.role == "option" && n.name == "Eco")
        );
        assert!(snap.nodes.iter().any(|n| n.name == "Visible Confirm"));
        let mode_h = find_handle_by_name(&snap, "Mode");
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Type {
                        handle: mode_h.clone(),
                        text: "Full".to_owned(),
                        submit: false,
                    }],
                },
            )
            .await
            .unwrap();
        let snap2 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(find_value_by_handle(&snap2, &mode_h), Some("full"));
    }

    #[tokio::test]
    async fn native_http_eco_eval_results_for_dom_and_storage() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h-eval");

        driver
            .navigate("data:text/html,<title>Eco Eval Page</title><h1>Hello</h1>")
            .await
            .unwrap();

        let res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Eval {
                            expression: "document.title".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "window.location.href".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "location.href".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "document.readyState".to_owned(),
                        },
                        ActKind::Eval {
                            expression:
                                "localStorage.setItem('alpha', 'one'); localStorage.getItem('alpha')"
                                    .to_owned(),
                        },
                        ActKind::Eval {
                            expression: "window.localStorage.getItem('missing')".to_owned(),
                        },
                        ActKind::Eval {
                            expression:
                                "sessionStorage.setItem('s1', 'two'); sessionStorage.getItem('s1')"
                                    .to_owned(),
                        },
                        ActKind::Eval {
                            expression: "localStorage.length".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(res.applied, 8);
        assert_eq!(
            res.eval_results,
            vec![
                serde_json::json!("Eco Eval Page"),
                serde_json::json!("data:text/html,<title>Eco Eval Page</title><h1>Hello</h1>"),
                serde_json::json!("data:text/html,<title>Eco Eval Page</title><h1>Hello</h1>"),
                serde_json::json!("complete"),
                serde_json::json!("one"),
                Value::Null,
                serde_json::json!("two"),
                serde_json::json!(1),
            ]
        );
    }

    #[tokio::test]
    async fn native_http_eco_eval_cookies_location_and_unsupported_js_error() {
        let driver = NativeHttpEcoDriver::new();
        let hand = HandId::new("h-eval-url");

        // Multi-statement cookie + storage seed ending in a string literal (used by control-plane migration tests).
        driver
            .import_storage(&StorageSnapshot {
                url: "https://eval.example.com/app/page?k=1#sec".to_owned(),
                cookies: Vec::new(),
                local_storage: BTreeMap::new(),
            })
            .await
            .unwrap();
        let seed_res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Eval {
                            expression: "document.cookie = 'tok=abc; path=/'; window.localStorage.setItem('ls', 'ok'); 'seeded'"
                                .to_owned(),
                        },
                        ActKind::Eval {
                            expression: "document.cookie".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "location.origin".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "location.pathname".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "location.search".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "location.hash".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(
            seed_res.eval_results,
            vec![
                serde_json::json!("seeded"),
                serde_json::json!("tok=abc"),
                serde_json::json!("https://eval.example.com"),
                serde_json::json!("/app/page"),
                serde_json::json!("?k=1"),
                serde_json::json!("#sec"),
            ]
        );

        // Arbitrary unsupported JS fails loudly with actionable guidance.
        for unsupported in [
            "1 + 1",
            "document.querySelector('h1').textContent",
            "(() => 42)()",
        ] {
            let err = driver
                .act(
                    &hand,
                    &ActRequest {
                        actions: vec![ActKind::Eval {
                            expression: unsupported.to_owned(),
                        }],
                    },
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, SahasraError::InvalidConfig(_)),
                "expected InvalidConfig for `{unsupported}`, got {err:?}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains("no JavaScript runtime")
                    && msg.contains("--engine full")
                    && msg.contains("external Eco CDP"),
                "unexpected error guidance for `{unsupported}`: {msg}"
            );
        }
    }

    #[tokio::test]
    async fn native_http_eco_routes_through_http_proxy_with_absolute_uri_and_parses_title() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();

        let proxy_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0, "proxy peer closed before sending request headers");
                raw.extend_from_slice(&buf[..n]);
            }
            let captured = String::from_utf8_lossy(&raw).into_owned();

            let html = "<!doctype html><html><head><title>Proxied Eco Title</title></head>\
                        <body><h1>Reached via HTTP Proxy</h1></body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
            captured
        });

        let proxy_cfg = EnvProxyConfig {
            http_proxy: Some(format!("http://eco:pass@{proxy_addr}")),
            https_proxy: None,
            all_proxy: None,
            no_proxy: Some("127.0.0.1,localhost".to_owned()),
        };
        let driver =
            NativeHttpEcoDriver::with_proxy_config(NativeHttpEcoConfig::default(), proxy_cfg);

        let nav = driver
            .navigate("http://example.invalid/eco-proxy")
            .await
            .unwrap();
        assert_eq!(nav.url, "http://example.invalid/eco-proxy");
        assert_eq!(nav.title, "Proxied Eco Title");
        assert_eq!(nav.http_status, Some(200));
        assert_eq!(driver.title().await.unwrap(), "Proxied Eco Title");

        let hand = HandId::new("h-proxy");
        let snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert!(snap.text.contains("Reached via HTTP Proxy"));

        let captured = proxy_task.await.unwrap();
        assert!(
            captured.starts_with("GET http://example.invalid/eco-proxy HTTP/1.1\r\n"),
            "expected absolute-form HTTP proxy request line, got:\n{captured}"
        );
        assert!(
            captured
                .to_ascii_lowercase()
                .contains("proxy-authorization: basic zwnvonbhc3m="),
            "expected Proxy-Authorization header (`eco:pass`) in:\n{captured}"
        );
    }
}
