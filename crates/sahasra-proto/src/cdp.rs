//! Thin native Chrome DevTools Protocol (CDP) JSON-RPC 2.0 WebSocket client
//! and [`ChromiumCdpDriver`] implementation of [`BrowserDriver`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, HandId, SahasraError, SahasraResult, SnapshotRequest,
    SnapshotResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::axtree::{BoundingBox, SnapshotEngine, parse_cdp_ax_tree};
use crate::driver::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyInputEvent, MouseButton, NavigationResult,
    PointerEventKind, PointerInputEvent, ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};

const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(30);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const OUTBOUND_CHANNEL_CAPACITY: usize = 256;
const EVENT_BROADCAST_CAPACITY: usize = 256;
const SCREENCAST_BROADCAST_CAPACITY: usize = 32;

/// Unsolicited CDP protocol event broadcast by [`CdpClient`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdpEvent {
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

type PendingMap = HashMap<u64, oneshot::Sender<SahasraResult<Value>>>;

/// Concurrent JSON-RPC 2.0 WebSocket client for Chrome DevTools Protocol endpoints.
pub struct CdpClient {
    ws_url: String,
    default_timeout: Duration,
    next_id: AtomicU64,
    outbound_tx: mpsc::Sender<String>,
    pending: Arc<Mutex<PendingMap>>,
    events_tx: broadcast::Sender<CdpEvent>,
    closed: Arc<AtomicBool>,
    shutdown_tx: watch::Sender<bool>,
    io_handle: Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for CdpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CdpClient")
            .field("ws_url", &self.ws_url)
            .field("default_timeout", &self.default_timeout)
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl Drop for CdpClient {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
    }
}

impl CdpClient {
    /// Connects to a CDP WebSocket debugger URL with the default 30-second RPC timeout.
    pub async fn connect(ws_url: impl Into<String>) -> SahasraResult<Self> {
        Self::connect_with_timeout(ws_url, DEFAULT_CDP_TIMEOUT).await
    }

    /// Connects to a CDP WebSocket debugger URL with a custom default RPC timeout.
    pub async fn connect_with_timeout(
        ws_url: impl Into<String>,
        default_timeout: Duration,
    ) -> SahasraResult<Self> {
        let ws_url = ws_url.into();
        let (ws_stream, _) = tokio_tungstenite::connect_async(&ws_url)
            .await
            .map_err(|err| {
                SahasraError::ProtocolError(format!("failed to connect CDP `{ws_url}`: {err}"))
            })?;

        let (outbound_tx, outbound_rx) = mpsc::channel::<String>(OUTBOUND_CHANNEL_CAPACITY);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _) = broadcast::channel::<CdpEvent>(EVENT_BROADCAST_CAPACITY);
        let closed = Arc::new(AtomicBool::new(false));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let io_handle = tokio::spawn(run_cdp_io_loop(
            ws_stream,
            outbound_rx,
            Arc::clone(&pending),
            events_tx.clone(),
            Arc::clone(&closed),
            shutdown_rx,
        ));

        Ok(Self {
            ws_url,
            default_timeout,
            next_id: AtomicU64::new(1),
            outbound_tx,
            pending,
            events_tx,
            closed,
            shutdown_tx,
            io_handle: Mutex::new(Some(io_handle)),
        })
    }

    /// Returns the WebSocket URL this client connected to.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Returns `true` if the underlying WebSocket transport has been closed.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Subscribes to unsolicited CDP events (`Page.screencastFrame`, `Page.frameNavigated`, etc.).
    pub fn subscribe_events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events_tx.subscribe()
    }

    /// Sends a CDP JSON-RPC 2.0 request and awaits its correlated response using the default timeout.
    pub async fn call(&self, method: &str, params: Value) -> SahasraResult<Value> {
        self.call_with_timeout(method, params, self.default_timeout)
            .await
    }

    /// Sends a CDP JSON-RPC 2.0 request and awaits its correlated response up to `timeout`.
    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> SahasraResult<Value> {
        if self.is_closed() {
            return Err(SahasraError::ProtocolError(format!(
                "CDP client is closed (cannot call `{method}`)"
            )));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().await;
            if self.is_closed() {
                return Err(SahasraError::ProtocolError(format!(
                    "CDP client closed before dispatching `{method}`"
                )));
            }
            guard.insert(id, tx);
        }

        let payload = serde_json::to_string(&json!({
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|err| {
            SahasraError::ProtocolError(format!("failed to serialize CDP call `{method}`: {err}"))
        })?;

        if let Err(err) = self.outbound_tx.send(payload).await {
            self.pending.lock().await.remove(&id);
            return Err(SahasraError::ProtocolError(format!(
                "CDP transport closed while sending `{method}`: {err}"
            )));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(SahasraError::ProtocolError(format!(
                "CDP response channel dropped for `{method}`"
            ))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(SahasraError::ProtocolError(format!(
                    "CDP method `{method}` timed out after {}ms",
                    timeout.as_millis()
                )))
            }
        }
    }

    /// Gracefully shuts down the WebSocket transport and fails any in-flight requests.
    pub async fn close(&self) -> SahasraResult<()> {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        let handle = self.io_handle.lock().await.take();
        if let Some(handle) = handle {
            let mut handle = handle;
            if tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
            }
        }
        fail_all_pending(&self.pending, "CDP client closed").await;
        Ok(())
    }
}

async fn run_cdp_io_loop(
    ws_stream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    mut outbound_rx: mpsc::Receiver<String>,
    pending: Arc<Mutex<PendingMap>>,
    events_tx: broadcast::Sender<CdpEvent>,
    closed: Arc<AtomicBool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (mut ws_sink, mut ws_reader) = ws_stream.split();
    let mut exit_reason = "CDP WebSocket connection closed".to_owned();

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let _ = ws_sink.send(Message::Close(None)).await;
                    "CDP client closed".clone_into(&mut exit_reason);
                    break;
                }
            }
            outbound = outbound_rx.recv() => {
                let Some(payload) = outbound else {
                    let _ = ws_sink.send(Message::Close(None)).await;
                    break;
                };
                if let Err(err) = ws_sink.send(Message::Text(payload.into())).await {
                    exit_reason = format!("CDP WebSocket send error: {err}");
                    warn!("{exit_reason}");
                    break;
                }
            }
            incoming = ws_reader.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_cdp_text_frame(text.as_str(), &pending, &events_tx).await;
                    }
                    Some(Ok(Message::Ping(data))) => {
                        let _ = ws_sink.send(Message::Pong(data)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        break;
                    }
                    Some(Ok(Message::Binary(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(Err(err)) => {
                        exit_reason = format!("CDP WebSocket receive error: {err}");
                        debug!("{exit_reason}");
                        break;
                    }
                }
            }
        }
    }

    closed.store(true, Ordering::SeqCst);
    fail_all_pending(&pending, &exit_reason).await;
}

async fn handle_cdp_text_frame(
    text: &str,
    pending: &Arc<Mutex<PendingMap>>,
    events_tx: &broadcast::Sender<CdpEvent>,
) {
    let parsed: Value = match serde_json::from_str(text) {
        Ok(val) => val,
        Err(err) => {
            debug!("ignoring malformed CDP JSON frame: {err}");
            return;
        }
    };

    if let Some(id) = parsed.get("id").and_then(Value::as_u64) {
        let sender = pending.lock().await.remove(&id);
        if let Some(tx) = sender {
            let outcome = if let Some(err_obj) = parsed.get("error").filter(|v| !v.is_null()) {
                let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(-1);
                let message = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown CDP error");
                Err(SahasraError::ProtocolError(format!(
                    "CDP error ({code}): {message}"
                )))
            } else {
                Ok(parsed
                    .get("result")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())))
            };
            let _ = tx.send(outcome);
        }
        return;
    }

    if let Some(method) = parsed.get("method").and_then(Value::as_str) {
        let event = CdpEvent {
            method: method.to_owned(),
            params: parsed
                .get("params")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new())),
            session_id: parsed
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        };
        let _ = events_tx.send(event);
    }
}

async fn fail_all_pending(pending: &Arc<Mutex<PendingMap>>, reason: &str) {
    let mut guard = pending.lock().await;
    for (_, tx) in guard.drain() {
        let _ = tx.send(Err(SahasraError::ProtocolError(reason.to_owned())));
    }
}

/// Queries a Chromium remote-debugging HTTP endpoint (e.g., `http://127.0.0.1:9222`)
/// to discover a connectable WebSocket debugger URL.
///
/// Prefers a `"page"` target from `/json/list` so page-scoped domains (`Page.*`,
/// `Accessibility.*`, `Input.*`) work immediately, falling back to `/json/version`.
pub async fn discover_ws_debugger_url(http_endpoint: &str) -> SahasraResult<String> {
    let base = normalize_http_base(http_endpoint);
    let list_url = format!("{base}/json/list");

    let list_err = match fetch_json_endpoint(&list_url).await {
        Ok(Value::Array(targets)) => {
            if let Some(ws) = extract_page_ws_url(&targets) {
                return Ok(ws);
            }
            "no target with `webSocketDebuggerUrl` found in /json/list".to_owned()
        }
        Ok(_) => "unexpected non-array JSON returned by /json/list".to_owned(),
        Err(err) => err.to_string(),
    };

    let version_url = format!("{base}/json/version");
    match fetch_json_endpoint(&version_url).await {
        Ok(val) => {
            if let Some(ws) = val
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Ok(ws.to_owned())
            } else {
                Err(SahasraError::ProtocolError(format!(
                    "CDP discovery failed at `{base}`: /json/list ({list_err}); /json/version missing `webSocketDebuggerUrl`"
                )))
            }
        }
        Err(ver_err) => Err(SahasraError::ProtocolError(format!(
            "CDP discovery failed at `{base}`: /json/list ({list_err}); /json/version ({ver_err})"
        ))),
    }
}

fn normalize_http_base(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    }
}

fn extract_page_ws_url(targets: &[Value]) -> Option<String> {
    let preferred_page = targets.iter().find_map(|target| {
        let is_page = target.get("type").and_then(Value::as_str) == Some("page");
        let is_devtools = target
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|u| u.starts_with("devtools://"));
        if is_page && !is_devtools {
            target
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        } else {
            None
        }
    });
    if preferred_page.is_some() {
        return preferred_page;
    }

    targets.iter().find_map(|target| {
        target
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

async fn fetch_json_endpoint(url: &str) -> SahasraResult<Value> {
    let uri: hyper::Uri = url.parse().map_err(|err| {
        SahasraError::ProtocolError(format!("invalid CDP HTTP discovery URL `{url}`: {err}"))
    })?;
    let client = Client::builder(TokioExecutor::new()).build_http::<Empty<Bytes>>();
    let response = tokio::time::timeout(DISCOVERY_TIMEOUT, client.get(uri))
        .await
        .map_err(|_| {
            SahasraError::ProtocolError(format!("timed out querying CDP endpoint `{url}`"))
        })?
        .map_err(|err| {
            SahasraError::ProtocolError(format!("HTTP error querying CDP endpoint `{url}`: {err}"))
        })?;

    if !response.status().is_success() {
        return Err(SahasraError::ProtocolError(format!(
            "CDP endpoint `{url}` returned HTTP {}",
            response.status()
        )));
    }

    let body = tokio::time::timeout(DISCOVERY_TIMEOUT, response.into_body().collect())
        .await
        .map_err(|_| SahasraError::ProtocolError(format!("timed out reading body from `{url}`")))?
        .map_err(|err| {
            SahasraError::ProtocolError(format!("failed reading body from `{url}`: {err}"))
        })?
        .to_bytes();

    serde_json::from_slice(&body).map_err(|err| {
        SahasraError::ProtocolError(format!("invalid JSON from CDP endpoint `{url}`: {err}"))
    })
}

struct ScreencastSession {
    forwarder: JoinHandle<()>,
}

/// Production [`BrowserDriver`] backed by a native [`CdpClient`] connection to Chromium
/// (or any standard CDP-compatible browser engine).
pub struct ChromiumCdpDriver {
    client: Arc<CdpClient>,
    capabilities: DriverCapabilities,
    snapshots: Mutex<SnapshotEngine>,
    last_url: Mutex<String>,
    last_title: Mutex<String>,
    screencast: Mutex<Option<ScreencastSession>>,
    closed: AtomicBool,
}

impl fmt::Debug for ChromiumCdpDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChromiumCdpDriver")
            .field("ws_url", &self.client.ws_url())
            .field("capabilities", &self.capabilities)
            .field("closed", &self.closed.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl Drop for ChromiumCdpDriver {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.screencast.try_lock()
            && let Some(session) = guard.take()
        {
            session.forwarder.abort();
        }
    }
}

impl ChromiumCdpDriver {
    /// Connects directly to a CDP WebSocket URL and enables core browser domains.
    pub async fn connect(ws_url: impl Into<String>) -> SahasraResult<Self> {
        let client = CdpClient::connect(ws_url).await?;
        let driver = Self::from_client(client);
        driver.enable_core_domains().await;
        Ok(driver)
    }

    /// Discovers the page WebSocket debugger URL from a Chromium debug HTTP endpoint
    /// (e.g. `http://127.0.0.1:9222`) and connects.
    pub async fn connect_http(http_endpoint: &str) -> SahasraResult<Self> {
        let ws_url = discover_ws_debugger_url(http_endpoint).await?;
        Self::connect(ws_url).await
    }

    /// Wraps an already-connected [`CdpClient`] with default Chromium capabilities.
    pub fn from_client(client: CdpClient) -> Self {
        Self::with_capabilities(client, DriverCapabilities::chromium())
    }

    /// Wraps an already-connected [`CdpClient`] with custom [`DriverCapabilities`]
    /// (useful for Phase 5 CDP-compatible Eco engines).
    pub fn with_capabilities(client: CdpClient, capabilities: DriverCapabilities) -> Self {
        Self {
            client: Arc::new(client),
            capabilities,
            snapshots: Mutex::new(SnapshotEngine::new()),
            last_url: Mutex::new("about:blank".to_owned()),
            last_title: Mutex::new(String::new()),
            screencast: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }

    /// Exposes the underlying [`CdpClient`] for advanced CDP calls or event subscriptions.
    pub fn client(&self) -> &CdpClient {
        &self.client
    }

    /// Invalidates all cached snapshot handles across tracked hands.
    ///
    /// Call this after out-of-band page transitions (such as `Page.reload` or
    /// `Page.navigateToHistoryEntry`) that bypass [`BrowserDriver::navigate`] so
    /// previously issued `@hN:eM` handles fail with `STALE_ELEMENT_REF` until a
    /// fresh [`BrowserDriver::snapshot`] is captured.
    pub async fn invalidate_snapshots(&self) {
        self.snapshots.lock().await.invalidate_all();
    }

    async fn enable_core_domains(&self) {
        for method in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Runtime.enable",
            "Network.enable",
        ] {
            if let Err(err) = self.client.call(method, json!({})).await {
                debug!("optional CDP domain `{method}` unavailable: {err}");
            }
        }
    }

    fn ensure_open(&self) -> SahasraResult<()> {
        if self.closed.load(Ordering::SeqCst) || self.client.is_closed() {
            return Err(SahasraError::ProtocolError(
                "ChromiumCdpDriver is closed".to_owned(),
            ));
        }
        Ok(())
    }

    async fn evaluate_js(&self, expression: &str) -> SahasraResult<Value> {
        let res = self
            .client
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;

        if let Some(exc) = res.get("exceptionDetails").filter(|v| !v.is_null()) {
            let msg = exc
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| {
                    exc.get("exception")
                        .and_then(|e| e.get("description"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("JavaScript evaluation threw an exception");
            return Err(SahasraError::ProtocolError(format!(
                "Runtime.evaluate exception: {msg}"
            )));
        }

        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn resolve_click_coordinates(
        &self,
        handle: &str,
        backend_dom_node_id: Option<i64>,
        fallback_bounds: Option<BoundingBox>,
    ) -> SahasraResult<(f64, f64)> {
        if let Some(backend_node_id) = backend_dom_node_id {
            match self
                .client
                .call(
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": backend_node_id }),
                )
                .await
            {
                Ok(val) => {
                    if let Some(center) = extract_box_model_center(&val) {
                        return Ok(center);
                    }
                }
                Err(err) => {
                    if let Some(bounds) = fallback_bounds {
                        debug!(
                            "DOM.getBoxModel failed for `{handle}` ({err}); using fallback bounds"
                        );
                        return Ok(bounds.center());
                    }
                    return Err(err);
                }
            }
        }

        if let Some(bounds) = fallback_bounds {
            return Ok(bounds.center());
        }

        Err(SahasraError::ProtocolError(format!(
            "cannot determine click coordinates for handle `{handle}`"
        )))
    }

    async fn click_at(&self, x: f64, y: f64) -> SahasraResult<()> {
        self.dispatch_pointer_input(PointerInputEvent::move_to(x, y))
            .await?;
        self.dispatch_pointer_input(PointerInputEvent::down(x, y, MouseButton::Left))
            .await?;
        self.dispatch_pointer_input(PointerInputEvent::up(x, y, MouseButton::Left))
            .await?;
        Ok(())
    }

    async fn type_text(&self, text: &str, submit: bool) -> SahasraResult<()> {
        for ch in text.chars() {
            let s = ch.to_string();
            let mut down = KeyInputEvent::key_down(&s);
            down.text = Some(s.clone());
            self.dispatch_key_input(down).await?;
            self.dispatch_key_input(KeyInputEvent::key_up(&s)).await?;
        }
        if submit {
            self.dispatch_key_input(KeyInputEvent::key_down("Enter"))
                .await?;
            self.dispatch_key_input(KeyInputEvent::key_up("Enter"))
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl BrowserDriver for ChromiumCdpDriver {
    fn capabilities(&self) -> DriverCapabilities {
        self.capabilities.clone()
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        self.ensure_open()?;
        let res = self
            .client
            .call("Page.navigate", json!({ "url": url }))
            .await?;

        if let Some(err_text) = res
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Err(SahasraError::ProtocolError(format!(
                "Page.navigate to `{url}` failed: {err_text}"
            )));
        }

        self.snapshots.lock().await.invalidate_all();

        let frame_id = res
            .get("frameId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let loader_id = res
            .get("loaderId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let actual_url = match self.current_url().await {
            Ok(resolved) if !resolved.is_empty() => resolved,
            _ => {
                *self.last_url.lock().await = url.to_owned();
                url.to_owned()
            }
        };
        let title = self.title().await.unwrap_or_default();

        Ok(NavigationResult {
            url: actual_url,
            title,
            frame_id,
            loader_id,
            http_status: None,
        })
    }

    async fn current_url(&self) -> SahasraResult<String> {
        self.ensure_open()?;
        let val = self.evaluate_js("window.location.href").await?;
        if let Some(url) = val.as_str().filter(|s| !s.is_empty()) {
            *self.last_url.lock().await = url.to_owned();
            return Ok(url.to_owned());
        }
        Ok(self.last_url.lock().await.clone())
    }

    async fn title(&self) -> SahasraResult<String> {
        self.ensure_open()?;
        let val = self.evaluate_js("document.title").await?;
        if let Some(title) = val.as_str() {
            *self.last_title.lock().await = title.to_owned();
            return Ok(title.to_owned());
        }
        Ok(self.last_title.lock().await.clone())
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        self.ensure_open()?;
        let url = match self.current_url().await {
            Ok(u) => u,
            Err(_) => self.last_url.lock().await.clone(),
        };
        let title = match self.title().await {
            Ok(t) => t,
            Err(_) => self.last_title.lock().await.clone(),
        };

        let ax_payload = self
            .client
            .call("Accessibility.getFullAXTree", json!({}))
            .await?;
        let raw_nodes = parse_cdp_ax_tree(&ax_payload);

        let response = self
            .snapshots
            .lock()
            .await
            .capture(hand_id, &url, &title, &raw_nodes, req);
        Ok(response)
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        self.ensure_open()?;
        let mut applied = 0usize;
        let mut eval_results = Vec::new();

        for action in &req.actions {
            match action {
                ActKind::Navigate { url } => {
                    self.navigate(url).await?;
                }
                ActKind::Click { handle } => {
                    let resolved = self
                        .snapshots
                        .lock()
                        .await
                        .resolve_handle_for_hand(hand_id, handle, None)?;
                    let (x, y) = self
                        .resolve_click_coordinates(
                            handle,
                            resolved.backend_dom_node_id,
                            resolved.bounds,
                        )
                        .await?;
                    self.click_at(x, y).await?;
                }
                ActKind::Type {
                    handle,
                    text,
                    submit,
                } => {
                    let resolved = self
                        .snapshots
                        .lock()
                        .await
                        .resolve_handle_for_hand(hand_id, handle, None)?;

                    let mut focused = false;
                    if let Some(backend_id) = resolved.backend_dom_node_id
                        && self
                            .client
                            .call("DOM.focus", json!({ "backendNodeId": backend_id }))
                            .await
                            .is_ok()
                    {
                        focused = true;
                    }
                    if !focused
                        && let Ok((x, y)) = self
                            .resolve_click_coordinates(
                                handle,
                                resolved.backend_dom_node_id,
                                resolved.bounds,
                            )
                            .await
                    {
                        self.click_at(x, y).await?;
                    }

                    self.type_text(text, *submit).await?;
                }
                ActKind::Key { key } => {
                    self.dispatch_key_input(KeyInputEvent::key_down(key))
                        .await?;
                    self.dispatch_key_input(KeyInputEvent::key_up(key)).await?;
                }
                ActKind::WaitMs { ms } => {
                    if *ms > 0 {
                        tokio::time::sleep(Duration::from_millis(*ms)).await;
                    }
                }
                ActKind::Eval { expression } => {
                    let val = self.evaluate_js(expression).await?;
                    eval_results.push(val);
                }
            }
            applied += 1;
        }

        let url = match self.current_url().await {
            Ok(u) => u,
            Err(_) => self.last_url.lock().await.clone(),
        };
        let snapshot_rev = self.snapshots.lock().await.current_rev(hand_id);

        Ok(ActResponse {
            hand_id: hand_id.clone(),
            applied,
            url,
            snapshot_rev,
            eval_results,
        })
    }

    async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
        self.ensure_open()?;
        let url = match self.current_url().await {
            Ok(u) => u,
            Err(_) => self.last_url.lock().await.clone(),
        };

        let cookie_res = self.client.call("Network.getCookies", json!({})).await?;
        let cookies = parse_cdp_cookies(&cookie_res);

        let local_storage = match self
            .evaluate_js(
                "(() => { try { return JSON.stringify(Object.fromEntries(Object.entries(window.localStorage))); } catch (_) { return '{}'; } })()",
            )
            .await
        {
            Ok(Value::String(raw_json)) => {
                serde_json::from_str::<BTreeMap<String, String>>(&raw_json).unwrap_or_default()
            }
            _ => BTreeMap::new(),
        };

        Ok(StorageSnapshot {
            url,
            cookies,
            local_storage,
        })
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        self.ensure_open()?;

        if !snapshot.cookies.is_empty() {
            let cdp_cookies: Vec<Value> =
                snapshot.cookies.iter().map(cookie_to_cdp_param).collect();
            self.client
                .call("Network.setCookies", json!({ "cookies": cdp_cookies }))
                .await?;
        }

        if !snapshot.url.is_empty() {
            let current = self.current_url().await.unwrap_or_default();
            if current != snapshot.url {
                self.navigate(&snapshot.url).await?;
            }
        }

        if !snapshot.local_storage.is_empty() {
            let encoded = serde_json::to_string(&snapshot.local_storage).map_err(|err| {
                SahasraError::ProtocolError(format!("failed to serialize localStorage: {err}"))
            })?;
            let script = format!(
                "(() => {{ const entries = {encoded}; for (const [k, v] of Object.entries(entries)) {{ window.localStorage.setItem(k, v); }} return true; }})()"
            );
            self.evaluate_js(&script).await?;
        }

        Ok(())
    }

    async fn start_screencast(
        &self,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        self.ensure_open()?;
        if !self.capabilities.supports_screencast {
            return Err(SahasraError::ProtocolError(format!(
                "screencast is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }

        if let Some(prev) = self.screencast.lock().await.take() {
            prev.forwarder.abort();
        }

        let (frame_tx, frame_rx) = broadcast::channel(SCREENCAST_BROADCAST_CAPACITY);
        let mut events_rx = self.client.subscribe_events();
        let format = if cfg.format.is_empty() {
            "jpeg".to_owned()
        } else {
            cfg.format.clone()
        };
        let ack_client = Arc::clone(&self.client);
        let forward_format = format.clone();

        let forwarder = tokio::spawn(async move {
            let mut frame_seq: u64 = 0;
            loop {
                match events_rx.recv().await {
                    Ok(evt) if evt.method == "Page.screencastFrame" => {
                        if let Some(mut frame) =
                            parse_screencast_frame(&evt.params, &forward_format)
                        {
                            frame_seq = frame_seq.saturating_add(1);
                            frame.frame_id = frame_seq;
                            let session_id = frame.session_id;
                            let _ = frame_tx.send(frame);

                            if !ack_client.is_closed()
                                && let Err(err) = ack_client
                                    .call(
                                        "Page.screencastFrameAck",
                                        json!({ "sessionId": session_id }),
                                    )
                                    .await
                            {
                                debug!("Page.screencastFrameAck failed: {err}");
                                if ack_client.is_closed() {
                                    break;
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!("screencast event listener lagged by {skipped} events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let start_res = self
            .client
            .call(
                "Page.startScreencast",
                json!({
                    "format": format,
                    "quality": cfg.quality,
                    "maxWidth": cfg.max_width,
                    "maxHeight": cfg.max_height,
                    "everyNthFrame": cfg.every_nth_frame.max(1),
                }),
            )
            .await;

        if let Err(err) = start_res {
            forwarder.abort();
            return Err(err);
        }

        *self.screencast.lock().await = Some(ScreencastSession { forwarder });
        Ok(frame_rx)
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        if let Some(session) = self.screencast.lock().await.take() {
            session.forwarder.abort();
        }
        if !self.closed.load(Ordering::SeqCst) && !self.client.is_closed() {
            self.client.call("Page.stopScreencast", json!({})).await?;
        }
        Ok(())
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "pointer input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }

        let mut params = Map::new();
        params.insert("type".to_owned(), json!(event.kind.as_cdp_type()));
        params.insert("x".to_owned(), json!(event.x));
        params.insert("y".to_owned(), json!(event.y));
        params.insert("button".to_owned(), json!(event.button.as_cdp_button()));
        params.insert("clickCount".to_owned(), json!(event.click_count));
        params.insert("modifiers".to_owned(), json!(event.modifiers));
        if event.kind == PointerEventKind::Wheel {
            params.insert("deltaX".to_owned(), json!(event.delta_x));
            params.insert("deltaY".to_owned(), json!(event.delta_y));
        }

        self.client
            .call("Input.dispatchMouseEvent", Value::Object(params))
            .await?;
        Ok(())
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "keyboard input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }

        let mut params = Map::new();
        params.insert("type".to_owned(), json!(event.kind.as_cdp_type()));
        params.insert("key".to_owned(), json!(event.key));
        params.insert("modifiers".to_owned(), json!(event.modifiers));
        if let Some(code) = event.code {
            params.insert("code".to_owned(), json!(code));
        }
        if let Some(text) = event.text {
            params.insert("text".to_owned(), json!(text));
        }
        if let Some(vk) = event.windows_virtual_key_code {
            params.insert("windowsVirtualKeyCode".to_owned(), json!(vk));
        }

        self.client
            .call("Input.dispatchKeyEvent", Value::Object(params))
            .await?;
        Ok(())
    }

    async fn close(&self) -> SahasraResult<()> {
        if let Some(session) = self.screencast.lock().await.take() {
            session.forwarder.abort();
        }
        self.closed.store(true, Ordering::SeqCst);
        self.client.close().await
    }
}

fn extract_box_model_center(val: &Value) -> Option<(f64, f64)> {
    let quad = val
        .get("model")
        .and_then(|m| m.get("content").or_else(|| m.get("border")))
        .and_then(Value::as_array)?;
    if quad.len() < 8 {
        return None;
    }
    let xs = [
        quad[0].as_f64()?,
        quad[2].as_f64()?,
        quad[4].as_f64()?,
        quad[6].as_f64()?,
    ];
    let ys = [
        quad[1].as_f64()?,
        quad[3].as_f64()?,
        quad[5].as_f64()?,
        quad[7].as_f64()?,
    ];
    let cx = xs.iter().sum::<f64>() / 4.0;
    let cy = ys.iter().sum::<f64>() / 4.0;
    Some((cx, cy))
}

fn parse_cdp_cookies(val: &Value) -> Vec<CookieRecord> {
    let Some(arr) = val.get("cookies").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_owned();
            let value = item.get("value")?.as_str()?.to_owned();
            let domain = item
                .get("domain")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let path = item
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_owned();
            let secure = item.get("secure").and_then(Value::as_bool).unwrap_or(false);
            let http_only = item
                .get("httpOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let same_site = item
                .get("sameSite")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let expires = item
                .get("expires")
                .and_then(Value::as_f64)
                .filter(|&e| e > 0.0);
            Some(CookieRecord {
                name,
                value,
                domain,
                path,
                secure,
                http_only,
                same_site,
                expires,
            })
        })
        .collect()
}

fn cookie_to_cdp_param(cookie: &CookieRecord) -> Value {
    let mut obj = Map::new();
    obj.insert("name".to_owned(), json!(cookie.name));
    obj.insert("value".to_owned(), json!(cookie.value));
    obj.insert("domain".to_owned(), json!(cookie.domain));
    obj.insert("path".to_owned(), json!(cookie.path));
    obj.insert("secure".to_owned(), json!(cookie.secure));
    obj.insert("httpOnly".to_owned(), json!(cookie.http_only));
    if let Some(same_site) = &cookie.same_site {
        obj.insert("sameSite".to_owned(), json!(same_site));
    }
    if let Some(expires) = cookie.expires {
        obj.insert("expires".to_owned(), json!(expires));
    }
    Value::Object(obj)
}

fn parse_screencast_frame(params: &Value, format: &str) -> Option<ScreencastFrameData> {
    let data_b64 = params.get("data")?.as_str()?.to_owned();
    let session_id = params.get("sessionId").and_then(Value::as_i64).unwrap_or(0);
    let metadata = params.get("metadata");

    let width = metadata
        .and_then(|m| m.get("deviceWidth"))
        .and_then(Value::as_f64)
        .map_or(0, f64_to_u32);
    let height = metadata
        .and_then(|m| m.get("deviceHeight"))
        .and_then(Value::as_f64)
        .map_or(0, f64_to_u32);
    let device_scale = metadata
        .and_then(|m| m.get("pageScaleFactor"))
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let timestamp_ms = metadata
        .and_then(|m| m.get("timestamp"))
        .and_then(Value::as_f64)
        .and_then(f64_seconds_to_ms);

    Some(ScreencastFrameData {
        frame_id: 0,
        session_id,
        format: format.to_owned(),
        width,
        height,
        device_scale,
        data_b64,
        timestamp_ms,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f64_to_u32(val: f64) -> u32 {
    if !val.is_finite() || val <= 0.0 {
        0
    } else if val >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        val.round() as u32
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f64_seconds_to_ms(secs: f64) -> Option<u64> {
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let ms = (secs * 1000.0).round();
    if ms < 0.0 {
        return None;
    }
    Some(ms as u64)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::SocketAddr;

    use sahasra_core::SnapshotMode;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::axtree::STALE_ELEMENT_REF_CODE;

    #[derive(Debug, Default)]
    struct MockCdpServerState {
        url: String,
        title: String,
        promo_value: String,
        cookies: Vec<Value>,
        local_storage: BTreeMap<String, String>,
        recorded_methods: Vec<String>,
        mouse_events: Vec<Value>,
        key_events: Vec<Value>,
        screencast_acks: Vec<i64>,
    }

    fn handle_mock_cdp_eval(st: &mut MockCdpServerState, id: u64, expr: &str) -> Value {
        if expr == "window.location.href" {
            json!({ "id": id, "result": { "result": { "value": st.url } } })
        } else if expr == "document.title" {
            json!({ "id": id, "result": { "result": { "value": st.title } } })
        } else if expr == "1 + 1" {
            json!({ "id": id, "result": { "result": { "value": 2 } } })
        } else if expr.contains("window.localStorage.setItem") {
            if let Some(prefix_idx) = expr.find("const entries = ") {
                let after = &expr[prefix_idx + "const entries = ".len()..];
                if let Some(end) = after.find("; for")
                    && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(&after[..end])
                {
                    st.local_storage.extend(map);
                }
            }
            json!({ "id": id, "result": { "result": { "value": true } } })
        } else if expr.contains("Object.entries(window.localStorage)") {
            let encoded = serde_json::to_string(&st.local_storage).unwrap();
            json!({ "id": id, "result": { "result": { "value": encoded } } })
        } else if expr == "throw new Error('boom')" {
            json!({
                "id": id,
                "result": { "exceptionDetails": { "text": "Uncaught Error: boom" } }
            })
        } else {
            json!({ "id": id, "result": { "result": { "value": "ok" } } })
        }
    }

    fn mock_ax_tree_response(st: &MockCdpServerState, id: u64) -> Value {
        json!({
            "id": id,
            "result": {
                "nodes": [
                    {
                        "nodeId": "1",
                        "ignored": false,
                        "role": { "type": "role", "value": "RootWebArea" },
                        "name": { "type": "computedString", "value": st.title }
                    },
                    {
                        "nodeId": "2",
                        "ignored": false,
                        "role": { "type": "role", "value": "heading" },
                        "name": { "type": "computedString", "value": "Checkout" },
                        "backendDOMNodeId": 100
                    },
                    {
                        "nodeId": "3",
                        "ignored": false,
                        "role": { "type": "role", "value": "textbox" },
                        "name": { "type": "computedString", "value": "Promo code" },
                        "value": { "type": "string", "value": st.promo_value },
                        "backendDOMNodeId": 101,
                        "properties": [
                            { "name": "focusable", "value": { "type": "boolean", "value": true } }
                        ]
                    },
                    {
                        "nodeId": "4",
                        "ignored": false,
                        "role": { "type": "role", "value": "button" },
                        "name": { "type": "computedString", "value": "Apply" },
                        "backendDOMNodeId": 102,
                        "properties": [
                            { "name": "focusable", "value": { "type": "boolean", "value": true } }
                        ]
                    }
                ]
            }
        })
    }

    fn handle_mock_cdp_method(
        st: &mut MockCdpServerState,
        id: u64,
        method: &str,
        params: Value,
    ) -> (Value, Vec<Value>) {
        st.recorded_methods.push(method.to_owned());
        let mut extra_events = Vec::new();
        let response = match method {
            "Page.enable"
            | "DOM.enable"
            | "Accessibility.enable"
            | "Runtime.enable"
            | "Network.enable"
            | "DOM.focus"
            | "Page.stopScreencast" => json!({ "id": id, "result": {} }),
            "Page.navigate" => {
                let next_url = params["url"].as_str().unwrap().to_owned();
                if next_url == "https://fail.invalid" {
                    json!({ "id": id, "result": { "errorText": "net::ERR_NAME_NOT_RESOLVED" } })
                } else {
                    st.url.clone_from(&next_url);
                    st.title = format!("Title for {next_url}");
                    extra_events.push(json!({
                        "method": "Page.frameNavigated",
                        "params": { "frame": { "id": "F1", "url": next_url } }
                    }));
                    json!({ "id": id, "result": { "frameId": "F1", "loaderId": "L1" } })
                }
            }
            "Runtime.evaluate" => {
                let expr = params["expression"].as_str().unwrap_or_default();
                handle_mock_cdp_eval(st, id, expr)
            }
            "Accessibility.getFullAXTree" => mock_ax_tree_response(st, id),
            "DOM.getBoxModel" => json!({
                "id": id,
                "result": { "model": { "content": [100.0, 200.0, 200.0, 200.0, 200.0, 240.0, 100.0, 240.0] } }
            }),
            "Input.dispatchMouseEvent" => {
                st.mouse_events.push(params);
                json!({ "id": id, "result": {} })
            }
            "Input.dispatchKeyEvent" => {
                if params.get("type").and_then(Value::as_str) == Some("keyDown")
                    && let Some(t) = params.get("text").and_then(Value::as_str)
                    && t != "\r"
                {
                    st.promo_value.push_str(t);
                }
                st.key_events.push(params);
                json!({ "id": id, "result": {} })
            }
            "Network.getCookies" => json!({ "id": id, "result": { "cookies": st.cookies } }),
            "Network.setCookies" => {
                if let Some(arr) = params["cookies"].as_array() {
                    st.cookies = arr.clone();
                }
                json!({ "id": id, "result": {} })
            }
            "Page.startScreencast" => {
                extra_events.push(json!({
                    "method": "Page.screencastFrame",
                    "params": {
                        "data": "FAKEJPEGBASE64==",
                        "sessionId": 42,
                        "metadata": {
                            "deviceWidth": 640.0,
                            "deviceHeight": 360.0,
                            "pageScaleFactor": 2.0,
                            "timestamp": 1_700_000_000.5
                        }
                    }
                }));
                json!({ "id": id, "result": {} })
            }
            "Page.screencastFrameAck" => {
                if let Some(sid) = params["sessionId"].as_i64() {
                    st.screencast_acks.push(sid);
                }
                json!({ "id": id, "result": {} })
            }
            "Test.echo" => json!({ "id": id, "result": params }),
            "Test.fail" => json!({
                "id": id,
                "error": { "code": -32601, "message": "method denied" }
            }),
            _ => json!({
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method {method}") }
            }),
        };
        (response, extra_events)
    }

    async fn spawn_mock_cdp_server(
        state: Arc<Mutex<MockCdpServerState>>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/page/mock");

        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    let (mut sink, mut reader) = ws.split();
                    while let Some(Ok(msg)) = reader.next().await {
                        let Message::Text(text) = msg else {
                            if matches!(msg, Message::Close(_)) {
                                break;
                            }
                            continue;
                        };
                        let req: Value = serde_json::from_str(text.as_str()).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap();
                        let params = req["params"].clone();

                        let (response, extra_events) = {
                            let mut st = state.lock().await;
                            handle_mock_cdp_method(&mut st, id, method, params)
                        };

                        if sink
                            .send(Message::Text(response.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        for evt in extra_events {
                            if sink
                                .send(Message::Text(evt.to_string().into()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
            }
        });

        (ws_url, handle)
    }

    #[tokio::test]
    async fn cdp_client_multiplexes_concurrent_requests_and_propagates_errors() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(state).await;

        let client = Arc::new(CdpClient::connect(&ws_url).await.unwrap());
        let mut tasks = Vec::new();
        for idx in 0..8_u64 {
            let c = Arc::clone(&client);
            tasks.push(tokio::spawn(async move {
                let res = c.call("Test.echo", json!({ "idx": idx })).await.unwrap();
                assert_eq!(res["idx"], idx);
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }

        let err = client.call("Test.fail", json!({})).await.unwrap_err();
        assert!(matches!(err, SahasraError::ProtocolError(_)));
        assert!(err.to_string().contains("-32601"));

        client.close().await.unwrap();
        assert!(client.is_closed());
        assert!(client.call("Test.echo", json!({})).await.is_err());

        server.abort();
    }

    #[tokio::test]
    async fn chromium_cdp_driver_navigate_snapshot_diff_and_act_batch() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h3");

        let nav = driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();
        assert_eq!(nav.url, "https://shop.example.com/checkout");
        assert_eq!(nav.title, "Title for https://shop.example.com/checkout");
        assert_eq!(nav.frame_id.as_deref(), Some("F1"));

        let snap1 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(snap1.rev, 1);
        assert_eq!(snap1.nodes.len(), 3);
        assert_eq!(snap1.nodes[1].handle, "@h3:e2");
        assert_eq!(snap1.nodes[2].handle, "@h3:e3");

        let act_res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: "@h3:e2".to_owned(),
                            text: "SAVE10".to_owned(),
                            submit: false,
                        },
                        ActKind::Click {
                            handle: "@h3:e3".to_owned(),
                        },
                        ActKind::Key {
                            key: "Tab".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "1 + 1".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "document.title".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(act_res.applied, 5);
        assert_eq!(act_res.snapshot_rev, 1);
        assert_eq!(
            act_res.eval_results,
            vec![
                json!(2),
                json!("Title for https://shop.example.com/checkout")
            ]
        );

        let diff = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: Some(1),
                    max_nodes: None,
                    include_text: false,
                },
            )
            .await
            .unwrap();
        assert!(diff.changed);
        assert_eq!(diff.rev, 2);
        assert!(
            diff.text
                .contains("~ @h3:e2 textbox \"Promo code\" value=\"SAVE10\"")
        );

        let stale_err = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: "@h3:e999".to_owned(),
                    }],
                },
            )
            .await
            .unwrap_err();
        assert!(stale_err.to_string().contains(STALE_ELEMENT_REF_CODE));

        {
            let st = state.lock().await;
            assert!(st.mouse_events.iter().any(|e| e["type"] == "mousePressed"));
            assert!(st.recorded_methods.iter().any(|m| m == "DOM.getBoxModel"));
        }

        driver.close().await.unwrap();
        assert!(driver.current_url().await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn chromium_cdp_driver_storage_input_and_screencast_ack() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();

        driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();

        driver
            .dispatch_pointer_input(PointerInputEvent::wheel(300.0, 200.0, 0.0, 120.0))
            .await
            .unwrap();
        driver
            .dispatch_key_input(KeyInputEvent::key_down("Escape"))
            .await
            .unwrap();

        let mut ls = BTreeMap::new();
        ls.insert("cart_id".to_owned(), "c99".to_owned());
        let storage_in = StorageSnapshot {
            url: "https://shop.example.com/checkout".to_owned(),
            cookies: vec![CookieRecord {
                name: "session".to_owned(),
                value: "tok123".to_owned(),
                domain: "shop.example.com".to_owned(),
                path: "/".to_owned(),
                secure: true,
                http_only: true,
                same_site: Some("Lax".to_owned()),
                expires: Some(1_900_000_000.0),
            }],
            local_storage: ls,
        };
        driver.import_storage(&storage_in).await.unwrap();
        let storage_out = driver.export_storage().await.unwrap();
        assert_eq!(storage_out.cookies.len(), 1);
        assert_eq!(storage_out.cookies[0].name, "session");
        assert_eq!(
            storage_out.local_storage.get("cart_id").map(String::as_str),
            Some("c99")
        );

        let mut rx = driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.frame_id, 1);
        assert_eq!(frame.session_id, 42);
        assert_eq!(frame.width, 640);
        assert_eq!(frame.height, 360);
        assert_eq!(frame.data_b64, "FAKEJPEGBASE64==");

        tokio::time::sleep(Duration::from_millis(50)).await;
        driver.stop_screencast().await.unwrap();

        {
            let st = state.lock().await;
            assert!(st.screencast_acks.contains(&42));
            assert!(st.mouse_events.iter().any(|e| e["type"] == "mouseWheel"));
            assert!(st.key_events.iter().any(|e| e["key"] == "Escape"));
        }

        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn discover_ws_debugger_url_handles_json_list_and_version_fallback() {
        async fn spawn_http_stub(
            list_status: &str,
            list_body: &str,
            version_body: &str,
        ) -> (String, JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let list_status = list_status.to_owned();
            let list_body = list_body.to_owned();
            let version_body = version_body.to_owned();

            let handle = tokio::spawn(async move {
                for _ in 0..4 {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let mut buf = [0_u8; 1024];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.starts_with("GET /json/list ") {
                        (list_status.as_str(), list_body.as_str())
                    } else {
                        ("200 OK", version_body.as_str())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });

            (format!("http://{addr}"), handle)
        }

        // Case 1: /json/list returns a page target.
        let (endpoint1, h1) = spawn_http_stub(
            "200 OK",
            r#"[{"type":"page","url":"https://example.com","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/AAA"}]"#,
            r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/BBB"}"#,
        )
        .await;
        let ws1 = discover_ws_debugger_url(&endpoint1).await.unwrap();
        assert_eq!(ws1, "ws://127.0.0.1:9222/devtools/page/AAA");
        h1.abort();

        // Case 2: /json/list returns 404 -> falls back to /json/version.
        let (endpoint2, h2) = spawn_http_stub(
            "404 Not Found",
            "{}",
            r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/FALLBACK"}"#,
        )
        .await;
        let bare_endpoint2 = endpoint2.trim_start_matches("http://");
        let ws2 = discover_ws_debugger_url(bare_endpoint2).await.unwrap();
        assert_eq!(ws2, "ws://127.0.0.1:9222/devtools/browser/FALLBACK");
        h2.abort();

        // Case 3: /json/list skips devtools:// pages and selects real page target.
        let (endpoint3, h3) = spawn_http_stub(
            "200 OK",
            r#"[{"type":"page","url":"devtools://devtools/bundled/inspector.html","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/DEVTOOLS"},{"type":"page","url":"https://docs.rs","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/REAL"}]"#,
            "{}",
        )
        .await;
        let ws3 = discover_ws_debugger_url(&endpoint3).await.unwrap();
        assert_eq!(ws3, "ws://127.0.0.1:9222/devtools/page/REAL");
        h3.abort();

        // Case 4: neither endpoint yields a debugger URL -> ProtocolError.
        let (endpoint4, h4) = spawn_http_stub("200 OK", "[]", "{}").await;
        assert!(discover_ws_debugger_url(&endpoint4).await.is_err());
        h4.abort();
    }

    #[tokio::test]
    async fn cdp_client_handles_timeout_events_and_server_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/page/edge");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut reader) = ws.split();

            // Send unsolicited event immediately upon connection.
            let _ = sink
                .send(Message::Text(
                    json!({
                        "method": "Page.frameNavigated",
                        "params": { "frame": { "url": "https://example.com" } }
                    })
                    .to_string()
                    .into(),
                ))
                .await;

            while let Some(Ok(Message::Text(text))) = reader.next().await {
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap();
                match method {
                    "Test.stall" => {
                        // Intentionally never reply to trigger client timeout.
                    }
                    "Test.drop" => {
                        // Drop socket with request in-flight.
                        let _ = sink.send(Message::Close(None)).await;
                        break;
                    }
                    _ => {
                        let _ = sink
                            .send(Message::Text(
                                json!({ "id": id, "result": { "ok": true } })
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                }
            }
        });

        let client = CdpClient::connect(&ws_url).await.unwrap();
        let mut evt_rx = client.subscribe_events();

        // Verify normal call works.
        let ok = client.call("Test.ok", json!({})).await.unwrap();
        assert_eq!(ok["ok"], true);

        // Verify timeout cleans up cleanly.
        let timeout_err = client
            .call_with_timeout("Test.stall", json!({}), Duration::from_millis(40))
            .await
            .unwrap_err();
        assert!(timeout_err.to_string().contains("timed out"));

        // Server close fails in-flight request instead of hanging.
        let drop_err = client
            .call_with_timeout("Test.drop", json!({}), Duration::from_secs(2))
            .await
            .unwrap_err();
        assert!(matches!(drop_err, SahasraError::ProtocolError(_)));

        // Event receiver may have seen the initial event or closed cleanly.
        let _ = evt_rx.try_recv();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn chromium_cdp_driver_reports_nav_errors_and_batch_stop_on_error() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h5");

        // Navigation errorText is surfaced as ProtocolError.
        let nav_err = driver.navigate("https://fail.invalid").await.unwrap_err();
        assert!(nav_err.to_string().contains("ERR_NAME_NOT_RESOLVED"));

        driver.navigate("https://example.com/form").await.unwrap();
        let _ = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();

        // Type with submit=true dispatches Enter key events.
        let res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Type {
                        handle: "@h5:e2".to_owned(),
                        text: "hi".to_owned(),
                        submit: true,
                    }],
                },
            )
            .await
            .unwrap();
        assert_eq!(res.applied, 1);
        assert!(res.eval_results.is_empty());

        // Batch stops on Eval exception before reaching the subsequent Click.
        let mouse_before = state.lock().await.mouse_events.len();
        let err = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Eval {
                            expression: "throw new Error('boom')".to_owned(),
                        },
                        ActKind::Click {
                            handle: "@h5:e3".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("boom"));
        assert_eq!(state.lock().await.mouse_events.len(), mouse_before);

        {
            let st = state.lock().await;
            assert!(st.key_events.iter().any(|e| e["key"] == "Enter"));
        }

        driver.close().await.unwrap();
        server.abort();
    }

    async fn assert_stale_action(driver: &ChromiumCdpDriver, hand: &HandId, action: ActKind) {
        let err = driver
            .act(
                hand,
                &ActRequest {
                    actions: vec![action],
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, SahasraError::ProtocolError(_)));
        assert!(err.to_string().contains(STALE_ELEMENT_REF_CODE));
    }

    async fn assert_stale_click(driver: &ChromiumCdpDriver, hand: &HandId, handle: &str) {
        let action = ActKind::Click {
            handle: handle.to_owned(),
        };
        assert_stale_action(driver, hand, action).await;
    }

    async fn assert_stale_type(
        driver: &ChromiumCdpDriver,
        hand: &HandId,
        handle: &str,
        text: &str,
    ) {
        let action = ActKind::Type {
            handle: handle.to_owned(),
            text: text.to_owned(),
            submit: false,
        };
        assert_stale_action(driver, hand, action).await;
    }

    #[tokio::test]
    async fn chromium_cdp_driver_invalidate_snapshots_marks_prior_handles_stale() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h7");
        let other_hand = HandId::new("h8");

        driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();

        let snap1 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(snap1.rev, 1);
        let old_textbox = snap1.nodes[1].handle.clone();
        let old_button = snap1.nodes[2].handle.clone();
        assert_eq!(old_textbox, "@h7:e2");
        assert_eq!(old_button, "@h7:e3");

        let other_snap = driver
            .snapshot(&other_hand, &SnapshotRequest::default())
            .await
            .unwrap();
        let other_button = other_snap.nodes[2].handle.clone();
        assert_eq!(other_button, "@h8:e3");

        // Prior handle succeeds before invalidation.
        let initial_act = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: old_button.clone(),
                    }],
                },
            )
            .await
            .unwrap();
        assert_eq!(initial_act.applied, 1);
        assert_eq!(initial_act.snapshot_rev, 1);

        let (mouse_before, keys_before) = {
            let st = state.lock().await;
            (st.mouse_events.len(), st.key_events.len())
        };

        // Out-of-band invalidation clears all active handles across tracked hands.
        driver.invalidate_snapshots().await;

        assert_stale_click(&driver, &hand, &old_button).await;
        assert_stale_type(&driver, &hand, &old_textbox, "STALE").await;
        assert_stale_click(&driver, &other_hand, &other_button).await;

        // Rejected stale actions must not dispatch pointer or keyboard events.
        {
            let st = state.lock().await;
            assert_eq!(st.mouse_events.len(), mouse_before);
            assert_eq!(st.key_events.len(), keys_before);
        }

        // Capturing a fresh snapshot issues new handles; old ones stay stale.
        let snap2 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(snap2.rev, 2);
        assert!(snap2.changed);
        let new_textbox = snap2.nodes[1].handle.clone();
        let new_button = snap2.nodes[2].handle.clone();
        assert_ne!(new_textbox, old_textbox);
        assert_ne!(new_button, old_button);

        assert_stale_click(&driver, &hand, &old_button).await;

        // Acting on the newly issued handles succeeds.
        let fresh_act = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: new_textbox,
                            text: "FRESH".to_owned(),
                            submit: false,
                        },
                        ActKind::Click { handle: new_button },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(fresh_act.applied, 2);
        assert_eq!(fresh_act.snapshot_rev, 2);

        {
            let st = state.lock().await;
            assert!(st.mouse_events.len() > mouse_before);
            assert!(st.key_events.len() > keys_before);
            assert_eq!(st.promo_value, "FRESH");
        }

        driver.close().await.unwrap();
        server.abort();
    }
}
