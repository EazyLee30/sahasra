//! Lightweight Eco engine CDP drivers, Lite Profile Chromium (`R-11`) fallback,
//! capability probing, DOM-to-AXTree fallback extraction, and deterministic routing policy.

use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, BrowserEngine, ConsoleLogResponse, ConsoleQuery,
    EnclaveConfig, EngineMode, HandId, InteractionMode, MigrationPolicy, NetworkLogResponse,
    NetworkQuery, PdfExportRequest, PdfExportResponse, SahasraError, SahasraResult,
    ScreenshotRequest, ScreenshotResponse, SnapshotRequest, SnapshotResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use tracing::debug;

use crate::axtree::{
    BoundingBox, RawAxNode, ResolvedElement, STALE_ELEMENT_REF_CODE, SnapshotEngine,
    SnapshotSequence, canonical_ax_role, canonical_ax_text, merge_iframe_ax_nodes,
    parse_cdp_ax_tree, parse_cdp_ax_tree_by_dom_ids, parse_cdp_ax_tree_scoped,
};
use crate::cdp::{
    CdpClient, ChromiumCdpDriver, MAX_WAIT_TIMEOUT_MS, MIN_WAIT_TIMEOUT_MS, SELECT_OPTION_JS,
    WAIT_POLL_INTERVAL, collect_child_frames_from_frame_tree, collect_dom_subtree_backend_ids,
    collect_matching_backend_ids, discover_ws_debugger_url, fetch_child_frame_ax_trees,
    is_backend_node_connected, is_cdp_selector_syntax_error, is_stale_dom_node_error,
    validate_and_canonicalize_upload_files,
};
use crate::driver::{
    BrowserDriver, DriverCapabilities, KeyInputEvent, MouseButton, NavigationResult,
    NetworkBodyAccess, PointerInputEvent, ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};

/// Canonical headless launch flags for Lite Profile Chromium (`R-11` resilient Eco fallback).
pub const LITE_CHROMIUM_ARGS: &[&str] = &[
    "--headless=new",
    "--disable-gpu",
    "--disable-extensions",
    "--mute-audio",
    "--blink-settings=imagesEnabled=false",
    "--disable-background-networking",
    "--no-first-run",
    "--no-default-browser-check",
];

/// Incremental Lite Profile flags appended onto a standard Chromium launch spec.
pub const LITE_CHROMIUM_PROFILE_FLAGS: &[&str] = &[
    "--disable-gpu",
    "--disable-extensions",
    "--mute-audio",
    "--blink-settings=imagesEnabled=false",
];

/// Default image, font, and media URL glob patterns blocked by [`LiteChromiumDriver`]
/// via CDP `Network.setBlockedURLs`.
pub const DEFAULT_LITE_BLOCKED_URL_PATTERNS: &[&str] = &[
    "*.png", "*.jpg", "*.jpeg", "*.gif", "*.webp", "*.svg", "*.ico", "*.woff", "*.woff2", "*.ttf",
    "*.otf", "*.mp4", "*.webm", "*.mp3", "*.wav",
];

/// Compliance boundary notice documenting strict BYOB out-of-process isolation for Lightpanda.
pub const LIGHTPANDA_BYOB_NOTICE: &str = "Lightpanda (AGPL-3.0-only) is strictly supported as an out-of-process BYOB (Bring Your Own Binary) external engine over CDP WebSocket. Sahasra never links, vendors, or bundles Lightpanda code or binaries.";

/// JavaScript DOM-to-[`RawAxNode`] extractor used when a minimal Eco CDP server does not
/// implement `Accessibility.getFullAXTree` (e.g., returns JSON-RPC `-32601`).
const DOM_AX_EXTRACTION_JS: &str = r#"(() => {
  if (typeof document === 'undefined') { return []; }
  const selector = [
    'a[href]', 'button', 'input', 'textarea', 'select',
    'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
    'img[alt]', 'label', 'dialog', '[role]', '[tabindex]'
  ].join(',');
  const elements = Array.from(document.querySelectorAll(selector));
  let nextId = typeof window !== 'undefined' && typeof window.__sahasraEcoNextId === 'number'
    ? window.__sahasraEcoNextId
    : 1;
  const mapRole = (el) => {
    const explicit = (el.getAttribute('role') || '').trim().toLowerCase();
    if (explicit) return explicit;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'a') return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'textarea') return 'textarea';
    if (tag === 'select') return 'combobox';
    if (tag === 'img') return 'img';
    if (tag === 'label') return 'label';
    if (tag === 'dialog') return 'dialog';
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'search') return 'searchbox';
      if (t === 'range') return 'slider';
      if (t === 'number') return 'spinbutton';
      return 'textbox';
    }
    return tag || 'generic';
  };
  const isHidden = (el) => {
    if (el.hidden || el.getAttribute('aria-hidden') === 'true') return true;
    if (typeof window !== 'undefined' && typeof window.getComputedStyle === 'function') {
      try {
        const st = window.getComputedStyle(el);
        if (st && (st.display === 'none' || st.visibility === 'hidden')) return true;
      } catch (_) {}
    }
    return false;
  };
  const getName = (el) => {
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria.trim();
    if (el.id) {
      const lbl = document.querySelector('label[for="' + el.id.replace(/"/g, '\\"') + '"]');
      if (lbl && lbl.textContent && lbl.textContent.trim()) return lbl.textContent.trim();
    }
    const ph = el.getAttribute('placeholder');
    if (ph && ph.trim()) return ph.trim();
    const alt = el.getAttribute('alt');
    if (alt && alt.trim()) return alt.trim();
    const title = el.getAttribute('title');
    if (title && title.trim()) return title.trim();
    const txt = (el.innerText || el.textContent || '').trim();
    return txt.slice(0, 200);
  };
  const out = [];
  for (const el of elements) {
    let ecoId = Number(el.getAttribute('data-sahasra-eco-id'));
    if (!Number.isFinite(ecoId) || ecoId <= 0) {
      ecoId = nextId++;
      try { el.setAttribute('data-sahasra-eco-id', String(ecoId)); } catch (_) {}
    }
    const tag = (el.tagName || '').toLowerCase();
    const value = (tag === 'input' || tag === 'textarea' || tag === 'select')
      ? (typeof el.value === 'string' ? el.value : '')
      : null;
    let bounds = null;
    if (typeof el.getBoundingClientRect === 'function') {
      try {
        const r = el.getBoundingClientRect();
        if (r && (r.width > 0 || r.height > 0)) {
          bounds = { x: r.x, y: r.y, width: r.width, height: r.height };
        }
      } catch (_) {}
    }
    const focusable = typeof el.tabIndex === 'number'
      ? el.tabIndex >= 0
      : (tag === 'button' || tag === 'a' || tag === 'input' || tag === 'textarea' || tag === 'select');
    out.push({
      role: mapRole(el),
      name: getName(el),
      value,
      focusable,
      hidden: isHidden(el),
      ignored: false,
      backend_dom_node_id: ecoId,
      bounds
    });
  }
  if (typeof window !== 'undefined') { window.__sahasraEcoNextId = nextId; }
  return out;
})()"#;

const CORE_CDP_ENABLE_METHODS: &[&str] = &[
    "Page.enable",
    "DOM.enable",
    "Accessibility.enable",
    "Runtime.enable",
    "Network.enable",
];

/// Configuration for [`LiteChromiumDriver`] (`R-11` resilient Eco fallback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiteChromiumConfig {
    pub block_media_and_fonts: bool,
    pub blocked_url_patterns: Vec<String>,
    pub extra_args: Vec<String>,
}

impl Default for LiteChromiumConfig {
    fn default() -> Self {
        Self {
            block_media_and_fonts: true,
            blocked_url_patterns: DEFAULT_LITE_BLOCKED_URL_PATTERNS
                .iter()
                .map(|pattern| (*pattern).to_owned())
                .collect(),
            extra_args: Vec::new(),
        }
    }
}

impl LiteChromiumConfig {
    /// Returns the complete Chromium CLI argument list for this Lite Profile configuration.
    pub fn launch_args(&self) -> Vec<String> {
        let mut args: Vec<String> = LITE_CHROMIUM_ARGS
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect();
        args.extend(self.extra_args.iter().cloned());
        args
    }

    /// Returns the static Eco-fallback [`DriverCapabilities`] advertised by [`LiteChromiumDriver`].
    pub fn capabilities() -> DriverCapabilities {
        DriverCapabilities {
            engine: BrowserEngine::Chromium,
            supports_js: true,
            supports_screencast: false,
            supports_input_dispatch: true,
            supports_zero_restart_takeover: false,
            supports_cookies_storage: true,
            license: "BSD-3-Clause".to_owned(),
        }
    }
}

/// Lite Profile Chromium [`BrowserDriver`] (`R-11` resilient Eco fallback).
///
/// Wraps [`ChromiumCdpDriver`] with screencast and zero-restart takeover disabled,
/// and optionally blocks images, fonts, and media via CDP `Network.setBlockedURLs`.
pub struct LiteChromiumDriver {
    inner: ChromiumCdpDriver,
    config: LiteChromiumConfig,
}

impl fmt::Debug for LiteChromiumDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiteChromiumDriver")
            .field("ws_url", &self.inner.client().ws_url())
            .field("capabilities", &self.inner.capabilities())
            .field("config", &self.config)
            .finish()
    }
}

impl LiteChromiumDriver {
    /// Connects to a CDP WebSocket URL with a custom [`LiteChromiumConfig`], enables core
    /// domains best-effort, and applies media/font URL blocking best-effort.
    pub async fn connect(
        ws_url: impl Into<String>,
        config: LiteChromiumConfig,
    ) -> SahasraResult<Self> {
        let client = CdpClient::connect(ws_url).await?;
        let driver = Self::from_client(client, config);
        enable_domains_best_effort(driver.client()).await;
        if let Err(err) = driver.apply_network_blocking().await {
            debug!("optional Lite Chromium network URL blocking unavailable: {err}");
        }
        Ok(driver)
    }

    /// Connects to a CDP WebSocket URL using [`LiteChromiumConfig::default`].
    pub async fn connect_default(ws_url: impl Into<String>) -> SahasraResult<Self> {
        Self::connect(ws_url, LiteChromiumConfig::default()).await
    }

    /// Discovers the page WebSocket debugger URL from an HTTP debugging endpoint and connects
    /// with `config`.
    pub async fn connect_http(
        http_endpoint: &str,
        config: LiteChromiumConfig,
    ) -> SahasraResult<Self> {
        let ws_url = discover_ws_debugger_url(http_endpoint).await?;
        Self::connect(ws_url, config).await
    }

    /// Wraps an already-connected [`CdpClient`] with Lite Profile capabilities and `config`.
    pub fn from_client(client: CdpClient, config: LiteChromiumConfig) -> Self {
        Self {
            inner: ChromiumCdpDriver::with_capabilities(client, LiteChromiumConfig::capabilities()),
            config,
        }
    }

    /// Best-effort enables `Network` and installs `Network.setBlockedURLs` when
    /// `config.block_media_and_fonts` is enabled and patterns are non-empty.
    pub async fn apply_network_blocking(&self) -> SahasraResult<()> {
        if !self.config.block_media_and_fonts || self.config.blocked_url_patterns.is_empty() {
            return Ok(());
        }
        if let Err(err) = self.client().call("Network.enable", json!({})).await {
            debug!("Network.enable unavailable before Network.setBlockedURLs: {err}");
        }
        self.client()
            .call(
                "Network.setBlockedURLs",
                json!({ "urls": self.config.blocked_url_patterns }),
            )
            .await?;
        Ok(())
    }

    /// Returns a reference to the underlying [`CdpClient`].
    pub fn client(&self) -> &CdpClient {
        self.inner.client()
    }

    /// Returns the active [`LiteChromiumConfig`].
    pub const fn config(&self) -> &LiteChromiumConfig {
        &self.config
    }
}

#[async_trait]
impl BrowserDriver for LiteChromiumDriver {
    fn capabilities(&self) -> DriverCapabilities {
        self.inner.capabilities()
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        self.inner.navigate(url).await
    }

    async fn current_url(&self) -> SahasraResult<String> {
        self.inner.current_url().await
    }

    async fn title(&self) -> SahasraResult<String> {
        self.inner.title().await
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        self.inner.snapshot(hand_id, req).await
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        if req
            .actions
            .iter()
            .any(|action| matches!(action, ActKind::Drag { .. }))
        {
            return Err(SahasraError::ProtocolError(
                "drag is not supported by the Lite Chromium Eco engine".to_owned(),
            ));
        }
        self.inner.act(hand_id, req).await
    }

    async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
        self.inner.export_storage().await
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        self.inner.import_storage(snapshot).await
    }

    async fn start_screencast(
        &self,
        _cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        Err(SahasraError::ProtocolError(
            "screencast is not supported by LiteChromiumDriver (Eco R-11 profile)".to_owned(),
        ))
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        Err(SahasraError::ProtocolError(
            "screencast is not supported by LiteChromiumDriver (Eco R-11 profile)".to_owned(),
        ))
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.inner.dispatch_pointer_input(event).await
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        self.inner.dispatch_key_input(event).await
    }

    async fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        self.inner.capture_screenshot(hand_id, req).await
    }

    async fn console_logs(
        &self,
        hand_id: &HandId,
        query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        self.inner.console_logs(hand_id, query).await
    }

    async fn network_logs(
        &self,
        hand_id: &HandId,
        query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        self.inner.network_logs(hand_id, query).await
    }

    async fn network_detail(
        &self,
        hand_id: &HandId,
        query: &NetworkDetailQuery,
        access: &dyn NetworkBodyAccess,
    ) -> SahasraResult<NetworkDetailResponse> {
        self.inner.network_detail(hand_id, query, access).await
    }

    async fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        self.inner.capture_pdf(hand_id, req).await
    }

    async fn close(&self) -> SahasraResult<()> {
        self.inner.close().await
    }
}

/// Runtime CDP capability probe results for an Eco browser endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct EcoCapabilityProbe {
    pub runtime_evaluate: bool,
    pub accessibility_tree: bool,
    pub dom_fallback_ready: bool,
    pub network_cookies: bool,
    pub page_screencast: bool,
}

/// Probes lightweight CDP method availability on `client` without starting any persistent streams.
pub async fn probe_cdp_capabilities(client: &CdpClient) -> EcoCapabilityProbe {
    let runtime_evaluate = evaluate_cdp_js(client, "1 + 1").await.is_ok();

    let accessibility_tree = match client.call("Accessibility.getFullAXTree", json!({})).await {
        Ok(_) => true,
        Err(err) => {
            if is_cdp_method_unsupported(&err) {
                debug!("Accessibility.getFullAXTree not supported by endpoint: {err}");
            } else {
                debug!("Accessibility.getFullAXTree probe failed: {err}");
            }
            false
        }
    };

    let dom_fallback_ready = if runtime_evaluate {
        matches!(
            evaluate_cdp_js(client, "typeof document !== 'undefined'").await,
            Ok(Value::Bool(true))
        )
    } else {
        false
    };

    let network_cookies = client.call("Network.getCookies", json!({})).await.is_ok();

    EcoCapabilityProbe {
        runtime_evaluate,
        accessibility_tree,
        dom_fallback_ready,
        network_cookies,
        // Conservative: never call Page.startScreencast during capability probing.
        page_screencast: false,
    }
}

/// CDP-compatible Eco [`BrowserDriver`] supporting graceful `Accessibility.getFullAXTree`
/// fallback to DOM-to-[`RawAxNode`] JS extraction and JS-backed actions when raw input
/// dispatch is unsupported.
pub struct EcoCdpDriver {
    inner: ChromiumCdpDriver,
    snapshots: Mutex<SnapshotEngine>,
    last_url: Mutex<String>,
    last_title: Mutex<String>,
    ax_tree_supported: AtomicBool,
    cached_probe: Mutex<Option<EcoCapabilityProbe>>,
}

impl fmt::Debug for EcoCdpDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EcoCdpDriver")
            .field("ws_url", &self.inner.client().ws_url())
            .field("capabilities", &self.inner.capabilities())
            .field(
                "ax_tree_supported",
                &self.ax_tree_supported.load(Ordering::SeqCst),
            )
            .finish_non_exhaustive()
    }
}

impl EcoCdpDriver {
    /// Capture the counters before hibernating or migrating this Hand.
    pub async fn snapshot_sequence(&self, hand: &HandId) -> SnapshotSequence {
        self.snapshots.lock().await.sequence(hand)
    }

    /// Initialize a fresh replacement driver before exposing it to any callers.
    pub async fn continue_snapshot_sequence(&self, hand: &HandId, sequence: SnapshotSequence) {
        self.snapshots
            .lock()
            .await
            .continue_sequence(hand, sequence);
    }

    /// Connects to a CDP WebSocket URL with `capabilities` and enables core domains best-effort.
    pub async fn connect(
        ws_url: impl Into<String>,
        capabilities: DriverCapabilities,
    ) -> SahasraResult<Self> {
        let client = CdpClient::connect(ws_url).await?;
        let driver = Self::with_capabilities(client, capabilities);
        enable_domains_best_effort(driver.client()).await;
        Ok(driver)
    }

    /// Discovers the page WebSocket debugger URL from an HTTP debugging endpoint and connects.
    pub async fn connect_http(
        http_endpoint: &str,
        capabilities: DriverCapabilities,
    ) -> SahasraResult<Self> {
        let ws_url = discover_ws_debugger_url(http_endpoint).await?;
        Self::connect(ws_url, capabilities).await
    }

    /// Wraps an already-connected [`CdpClient`] with explicit [`DriverCapabilities`].
    pub fn with_capabilities(client: CdpClient, capabilities: DriverCapabilities) -> Self {
        Self {
            inner: ChromiumCdpDriver::with_capabilities(client, capabilities),
            snapshots: Mutex::new(SnapshotEngine::new()),
            last_url: Mutex::new("about:blank".to_owned()),
            last_title: Mutex::new(String::new()),
            ax_tree_supported: AtomicBool::new(true),
            cached_probe: Mutex::new(None),
        }
    }

    /// Exposes the underlying [`CdpClient`].
    pub fn client(&self) -> &CdpClient {
        self.inner.client()
    }

    /// Probes CDP capabilities (caching the result after the first probe) and updates
    /// [`Self::is_ax_tree_supported`].
    pub async fn probe_capabilities(&self) -> EcoCapabilityProbe {
        if let Some(cached) = self.cached_probe.lock().await.clone() {
            return cached;
        }
        let probe = probe_cdp_capabilities(self.client()).await;
        self.ax_tree_supported
            .store(probe.accessibility_tree, Ordering::SeqCst);
        *self.cached_probe.lock().await = Some(probe.clone());
        probe
    }

    /// Returns whether `Accessibility.getFullAXTree` is currently believed to be supported.
    pub fn is_ax_tree_supported(&self) -> bool {
        self.ax_tree_supported.load(Ordering::SeqCst)
    }

    fn ensure_open(&self) -> SahasraResult<()> {
        if self.client().is_closed() {
            return Err(SahasraError::ProtocolError(format!(
                "EcoCdpDriver ({}) is closed",
                self.inner.capabilities().engine
            )));
        }
        Ok(())
    }

    async fn evaluate_js(&self, expression: &str) -> SahasraResult<Value> {
        evaluate_cdp_js(self.client(), expression).await
    }

    async fn extract_dom_fallback_nodes(
        &self,
        selector: Option<&str>,
    ) -> SahasraResult<Vec<RawAxNode>> {
        let Some(sel) = selector else {
            let value = self.evaluate_js(DOM_AX_EXTRACTION_JS).await?;
            return parse_dom_fallback_nodes(&value);
        };
        let encoded_sel = serialize_js_literal(&sel, "snapshot selector")?;
        let scoped_script = DOM_AX_EXTRACTION_JS.replacen(
            "const elements = Array.from(document.querySelectorAll(selector));",
            &format!(
                "const scopeRoot = document.querySelector({encoded_sel}); if (!scopeRoot) {{ return {{ __sahasra_missing_selector: true }}; }} const elements = []; if (scopeRoot.matches && scopeRoot.matches(selector)) {{ elements.push(scopeRoot); }} elements.push(...Array.from(scopeRoot.querySelectorAll(selector)));"
            ),
            1,
        );
        let value = self.evaluate_js(&scoped_script).await?;
        if value
            .get("__sahasra_missing_selector")
            .and_then(Value::as_bool)
            == Some(true)
        {
            return Err(SahasraError::ProtocolError(format!(
                "snapshot selector `{sel}` matched no element"
            )));
        }
        parse_dom_fallback_nodes(&value)
    }

    async fn scope_cdp_ax_tree(
        &self,
        selector: &str,
        ax_payload: &Value,
    ) -> SahasraResult<Vec<RawAxNode>> {
        let encoded_sel = serialize_js_literal(&selector, "snapshot selector")?;
        let res = self
            .client()
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": format!("document.querySelector({encoded_sel})"),
                    "returnByValue": false,
                }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails").filter(|v| !v.is_null()) {
            let msg = exc
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("selector evaluation failed");
            return Err(SahasraError::ProtocolError(format!(
                "snapshot selector `{selector}` failed: {msg}"
            )));
        }
        let result = res.get("result");
        let is_null_or_undef = result.is_none_or(|r| {
            r.get("subtype").and_then(Value::as_str) == Some("null")
                || r.get("type").and_then(Value::as_str) == Some("undefined")
        });
        if is_null_or_undef {
            return Err(SahasraError::ProtocolError(format!(
                "snapshot selector `{selector}` matched no element"
            )));
        }
        let object_id = result
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "snapshot selector `{selector}` did not resolve to a DOM object"
                ))
            })?;
        let described = self
            .client()
            .call("DOM.describeNode", json!({ "objectId": object_id }))
            .await?;
        let backend_node_id = described
            .get("node")
            .and_then(|n| n.get("backendNodeId"))
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "DOM.describeNode returned no backendNodeId for selector `{selector}`"
                ))
            })?;

        if let Some(scoped) = parse_cdp_ax_tree_scoped(ax_payload, backend_node_id) {
            return Ok(scoped);
        }

        let deep = self
            .client()
            .call(
                "DOM.describeNode",
                json!({ "objectId": object_id, "depth": -1, "pierce": false }),
            )
            .await?;
        let mut allowed_ids = HashSet::new();
        allowed_ids.insert(backend_node_id);
        if let Some(root) = deep.get("node") {
            collect_dom_subtree_backend_ids(root, &mut allowed_ids);
        }
        Ok(parse_cdp_ax_tree_by_dom_ids(ax_payload, &allowed_ids))
    }

    async fn resolve_click_coordinates(&self, resolved: &ResolvedElement) -> Option<(f64, f64)> {
        if let Some(backend_node_id) = resolved.backend_dom_node_id
            && let Ok(val) = self
                .client()
                .call(
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": backend_node_id }),
                )
                .await
            && let Some(center) = extract_box_model_center(&val)
        {
            return Some(center);
        }
        resolved.bounds.map(BoundingBox::center)
    }

    async fn execute_click(&self, resolved: &ResolvedElement) -> SahasraResult<()> {
        if self.inner.capabilities().supports_input_dispatch
            && let Some((x, y)) = self.resolve_click_coordinates(resolved).await
        {
            self.inner
                .dispatch_pointer_input(PointerInputEvent::move_to(x, y))
                .await?;
            self.inner
                .dispatch_pointer_input(PointerInputEvent::down(x, y, MouseButton::Left))
                .await?;
            self.inner
                .dispatch_pointer_input(PointerInputEvent::up(x, y, MouseButton::Left))
                .await?;
            return Ok(());
        }

        let script = build_js_click_script(resolved)?;
        let result = self.evaluate_js(&script).await?;
        check_js_action_outcome(&result, "click", &resolved.handle)
    }

    async fn execute_type(
        &self,
        resolved: &ResolvedElement,
        text: &str,
        submit: bool,
    ) -> SahasraResult<()> {
        if self.inner.capabilities().supports_input_dispatch {
            let mut focused = false;
            if let Some(backend_id) = resolved.backend_dom_node_id
                && self
                    .client()
                    .call("DOM.focus", json!({ "backendNodeId": backend_id }))
                    .await
                    .is_ok()
            {
                focused = true;
            }
            if !focused && let Some((x, y)) = self.resolve_click_coordinates(resolved).await {
                self.inner
                    .dispatch_pointer_input(PointerInputEvent::move_to(x, y))
                    .await?;
                self.inner
                    .dispatch_pointer_input(PointerInputEvent::down(x, y, MouseButton::Left))
                    .await?;
                self.inner
                    .dispatch_pointer_input(PointerInputEvent::up(x, y, MouseButton::Left))
                    .await?;
            }
            self.inner.type_text(text, submit).await?;
            return Ok(());
        }

        let script = build_js_type_script(resolved, text, submit)?;
        let result = self.evaluate_js(&script).await?;
        check_js_action_outcome(&result, "type", &resolved.handle)
    }

    async fn execute_key(&self, key: &str) -> SahasraResult<()> {
        if self.inner.capabilities().supports_input_dispatch {
            self.inner
                .dispatch_key_input(KeyInputEvent::key_down(key))
                .await?;
            self.inner
                .dispatch_key_input(KeyInputEvent::key_up(key))
                .await?;
            return Ok(());
        }

        let script = build_js_key_script(key)?;
        let result = self.evaluate_js(&script).await?;
        check_js_action_outcome(&result, "key", key)
    }

    async fn execute_hover(&self, resolved: &ResolvedElement) -> SahasraResult<()> {
        if self.inner.capabilities().supports_input_dispatch {
            if let Some(backend_id) = resolved.backend_dom_node_id {
                let _ = self
                    .client()
                    .call(
                        "DOM.scrollIntoViewIfNeeded",
                        json!({ "backendNodeId": backend_id }),
                    )
                    .await;
            }
            if let Some((x, y)) = self.resolve_click_coordinates(resolved).await {
                return self
                    .inner
                    .dispatch_pointer_input(PointerInputEvent::move_to(x, y))
                    .await;
            }
        }

        let script = build_js_hover_script(resolved)?;
        let result = self.evaluate_js(&script).await?;
        check_js_action_outcome(&result, "hover", &resolved.handle)
    }

    async fn execute_select(&self, resolved: &ResolvedElement, value: &str) -> SahasraResult<()> {
        if self.ax_tree_supported.load(Ordering::SeqCst)
            && let Some(backend_id) = resolved.backend_dom_node_id
        {
            match self
                .client()
                .call("DOM.resolveNode", json!({ "backendNodeId": backend_id }))
                .await
            {
                Ok(resolve_res) => {
                    if let Some(object_id) = resolve_res
                        .get("object")
                        .and_then(|o| o.get("objectId"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let call_res = self
                            .client()
                            .call(
                                "Runtime.callFunctionOn",
                                json!({
                                    "objectId": object_id,
                                    "functionDeclaration": SELECT_OPTION_JS,
                                    "arguments": [{ "value": value }],
                                    "returnByValue": true,
                                }),
                            )
                            .await?;
                        if let Some(exc) = call_res.get("exceptionDetails").filter(|v| !v.is_null())
                        {
                            let msg = exc
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("select threw an exception");
                            return Err(SahasraError::ProtocolError(format!(
                                "select on `{}` failed: {msg}",
                                resolved.handle
                            )));
                        }
                        let outcome = call_res
                            .get("result")
                            .and_then(|r| r.get("value"))
                            .unwrap_or(&Value::Null);
                        return check_js_action_outcome(outcome, "select", &resolved.handle);
                    }
                }
                Err(err) if is_cdp_method_unsupported(&err) => {
                    debug!("DOM.resolveNode unavailable on Eco engine; using JS fallback: {err}");
                }
                Err(err) => return Err(err),
            }
        }

        let script = build_js_select_script(resolved, value)?;
        let result = self.evaluate_js(&script).await?;
        check_js_action_outcome(&result, "select", &resolved.handle)
    }

    async fn execute_scroll(
        &self,
        hand_id: &HandId,
        handle: Option<&str>,
        delta_x: i32,
        delta_y: i32,
    ) -> SahasraResult<()> {
        if let Some(h) = handle {
            let resolved = self
                .snapshots
                .lock()
                .await
                .resolve_handle_for_hand(hand_id, h, None)?;
            if self.inner.capabilities().supports_input_dispatch {
                if let Some(backend_id) = resolved.backend_dom_node_id {
                    let _ = self
                        .client()
                        .call(
                            "DOM.scrollIntoViewIfNeeded",
                            json!({ "backendNodeId": backend_id }),
                        )
                        .await;
                }
                if (delta_x != 0 || delta_y != 0)
                    && let Some((x, y)) = self.resolve_click_coordinates(&resolved).await
                {
                    return self
                        .inner
                        .dispatch_pointer_input(PointerInputEvent::wheel(
                            x,
                            y,
                            f64::from(delta_x),
                            f64::from(delta_y),
                        ))
                        .await;
                }
                return Ok(());
            }
            let script = build_js_scroll_script(&resolved, delta_x, delta_y)?;
            let result = self.evaluate_js(&script).await?;
            return check_js_action_outcome(&result, "scroll", &resolved.handle);
        }

        let _ = self
            .evaluate_js(&format!("window.scrollBy({delta_x}, {delta_y})"))
            .await?;
        Ok(())
    }

    async fn try_self_heal_backend_node_id(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
    ) -> SahasraResult<i64> {
        let target_name = canonical_ax_text(&resolved.node.name);
        if target_name.is_empty() {
            return Err(SahasraError::ProtocolError(format!(
                "{STALE_ELEMENT_REF_CODE}: handle `{}` (role=`{}`) is detached and has an empty accessible name; re-snapshot required",
                resolved.handle, resolved.node.role
            )));
        }
        let target_role = canonical_ax_role(&resolved.node.role);

        let ax_payload = self
            .client()
            .call("Accessibility.getFullAXTree", json!({}))
            .await?;
        let live_nodes = parse_cdp_ax_tree(&ax_payload);
        let matches = collect_matching_backend_ids(&live_nodes, &target_role, &target_name);

        match matches.as_slice() {
            [healed_id] => {
                if self
                    .snapshots
                    .lock()
                    .await
                    .update_handle_backend_dom_node_id(hand_id, &resolved.handle, *healed_id)
                {
                    Ok(*healed_id)
                } else {
                    Err(SahasraError::TargetNotActionable(format!(
                        "{STALE_ELEMENT_REF_CODE}: handle expired or replacement belongs to another active handle"
                    )))
                }
            }
            [] => Err(SahasraError::ProtocolError(format!(
                "{STALE_ELEMENT_REF_CODE}: handle `{}` (role=`{}`, name=`{}`) is detached and no live matching element was found",
                resolved.handle, resolved.node.role, resolved.node.name
            ))),
            many => Err(SahasraError::ProtocolError(format!(
                "{STALE_ELEMENT_REF_CODE}: handle `{}` (role=`{}`, name=`{}`) is detached and {} ambiguous live matches exist; re-snapshot required",
                resolved.handle,
                resolved.node.role,
                resolved.node.name,
                many.len()
            ))),
        }
    }

    async fn execute_upload(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
        canonical_paths: &[String],
    ) -> SahasraResult<()> {
        if self.ax_tree_supported.load(Ordering::SeqCst)
            && let Some(mut backend_id) = resolved.backend_dom_node_id
        {
            if is_backend_node_connected(self.client(), backend_id).await == Some(false) {
                backend_id = self
                    .try_self_heal_backend_node_id(hand_id, resolved)
                    .await?;
            }
            match self
                .client()
                .call(
                    "DOM.setFileInputFiles",
                    json!({
                        "backendNodeId": backend_id,
                        "files": canonical_paths,
                    }),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(err) if is_stale_dom_node_error(&err) => {
                    let healed_id = self
                        .try_self_heal_backend_node_id(hand_id, resolved)
                        .await?;
                    self.client()
                        .call(
                            "DOM.setFileInputFiles",
                            json!({
                                "backendNodeId": healed_id,
                                "files": canonical_paths,
                            }),
                        )
                        .await?;
                    return Ok(());
                }
                Err(err) => return Err(err),
            }
        }

        let eco_id = resolved.backend_dom_node_id.ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "upload handle `{}` has no DOM identifier",
                resolved.handle
            ))
        })?;
        let selector = format!("[data-sahasra-eco-id=\"{eco_id}\"]");
        let encoded_sel = serialize_js_literal(&selector, "upload target selector")?;
        let res = self
            .client()
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": format!("document.querySelector({encoded_sel})"),
                    "returnByValue": false,
                }),
            )
            .await?;
        let object_id = res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "upload target `{}` could not be resolved to a DOM object",
                    resolved.handle
                ))
            })?;
        self.client()
            .call(
                "DOM.setFileInputFiles",
                json!({
                    "objectId": object_id,
                    "files": canonical_paths,
                }),
            )
            .await?;
        Ok(())
    }

    async fn wait_for_text(&self, text: &str, absent: bool, timeout_ms: u64) -> SahasraResult<()> {
        let timeout =
            Duration::from_millis(timeout_ms.clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS));
        let deadline = tokio::time::Instant::now() + timeout;

        loop {
            match self
                .evaluate_js("(document.body && document.body.innerText) || ''")
                .await
            {
                Ok(val) => {
                    let found = val.as_str().unwrap_or_default().contains(text);
                    if found != absent {
                        return Ok(());
                    }
                }
                Err(err) => {
                    if self.client().is_closed() {
                        return Err(err);
                    }
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                let verb = if absent { "disappear" } else { "appear" };
                return Err(SahasraError::ProtocolError(format!(
                    "WaitForText timed out after {}ms waiting for text {text:?} to {verb}",
                    timeout.as_millis()
                )));
            }
            tokio::time::sleep(WAIT_POLL_INTERVAL.min(deadline - now)).await;
        }
    }

    async fn wait_for_url(&self, pattern: &str, timeout_ms: u64) -> SahasraResult<()> {
        let timeout =
            Duration::from_millis(timeout_ms.clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS));
        let deadline = tokio::time::Instant::now() + timeout;
        let mut last_seen = String::new();

        loop {
            match self.evaluate_js("window.location.href").await {
                Ok(val) => {
                    if let Some(href) = val.as_str() {
                        href.clone_into(&mut last_seen);
                        if href.contains(pattern) {
                            *self.last_url.lock().await = href.to_owned();
                            return Ok(());
                        }
                    }
                }
                Err(err) => {
                    if self.client().is_closed() {
                        return Err(err);
                    }
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(SahasraError::ProtocolError(format!(
                    "WaitForUrl timed out after {}ms waiting for URL containing {pattern:?} (last URL: {last_seen:?})",
                    timeout.as_millis()
                )));
            }
            tokio::time::sleep(WAIT_POLL_INTERVAL.min(deadline - now)).await;
        }
    }

    async fn wait_for_selector(
        &self,
        selector: &str,
        state: sahasra_core::SelectorState,
        timeout_ms: u64,
    ) -> SahasraResult<()> {
        let encoded_sel = serialize_js_literal(&selector, "wait selector")?;
        let expr = crate::cdp::selector_wait_expression(&encoded_sel, state);
        let timeout =
            Duration::from_millis(timeout_ms.clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS));
        let deadline = tokio::time::Instant::now() + timeout;

        loop {
            match self.evaluate_js(&expr).await {
                Ok(Value::Bool(true)) => return Ok(()),
                Ok(_) => {}
                Err(err) => {
                    if self.client().is_closed() || is_cdp_selector_syntax_error(&err) {
                        return Err(err);
                    }
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(SahasraError::ProtocolError(format!(
                    "WaitForSelector timed out after {}ms waiting for selector `{selector}` to be {state:?}",
                    timeout.as_millis()
                )));
            }
            tokio::time::sleep(WAIT_POLL_INTERVAL.min(deadline - now)).await;
        }
    }
    async fn resolve_hand_handle(
        &self,
        hand_id: &HandId,
        handle: &str,
    ) -> SahasraResult<ResolvedElement> {
        self.snapshots
            .lock()
            .await
            .resolve_handle_for_hand(hand_id, handle, None)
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
                return Err(SahasraError::ProtocolError(
                    "drag is not supported by the external Eco engine".to_owned(),
                ));
            }
            ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Focus { .. }
            | ActKind::DoubleClick { .. } => {
                return Err(SahasraError::ProtocolError(
                    "native form actions are not supported by the external Eco engine".to_owned(),
                ));
            }
            ActKind::Navigate { url } => {
                self.navigate(url).await?;
            }
            ActKind::Click { handle } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_click(&resolved).await?;
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_type(&resolved, text, *submit).await?;
            }
            ActKind::Key { key } => {
                self.execute_key(key).await?;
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
            ActKind::Hover { handle } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_hover(&resolved).await?;
            }
            ActKind::Select { handle, value } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_select(&resolved, value).await?;
            }
            ActKind::Scroll {
                handle,
                delta_x,
                delta_y,
            } => {
                self.execute_scroll(hand_id, handle.as_deref(), *delta_x, *delta_y)
                    .await?;
            }
            ActKind::WaitForText {
                text,
                absent,
                timeout_ms,
            } => {
                self.wait_for_text(text, *absent, *timeout_ms).await?;
            }
            ActKind::WaitForUrl {
                pattern,
                timeout_ms,
            } => {
                self.wait_for_url(pattern, *timeout_ms).await?;
            }
            ActKind::WaitForSelector {
                selector,
                state,
                timeout_ms,
            } => {
                self.wait_for_selector(selector, *state, *timeout_ms)
                    .await?;
            }
            ActKind::Upload { handle, files } => {
                let canonical_paths = validate_and_canonicalize_upload_files(files)?;
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_upload(hand_id, &resolved, &canonical_paths)
                    .await?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl BrowserDriver for EcoCdpDriver {
    fn capabilities(&self) -> DriverCapabilities {
        self.inner.capabilities()
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        self.ensure_open()?;
        let nav = self.inner.navigate(url).await?;
        self.snapshots.lock().await.invalidate_all();
        *self.last_url.lock().await = nav.url.clone();
        *self.last_title.lock().await = nav.title.clone();
        Ok(nav)
    }

    async fn current_url(&self) -> SahasraResult<String> {
        self.ensure_open()?;
        let url = self.inner.current_url().await?;
        if !url.is_empty() {
            *self.last_url.lock().await = url.clone();
        }
        Ok(url)
    }

    async fn title(&self) -> SahasraResult<String> {
        self.ensure_open()?;
        let title = self.inner.title().await?;
        *self.last_title.lock().await = title.clone();
        Ok(title)
    }

    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse> {
        self.ensure_open()?;
        let url = match self.current_url().await {
            Ok(u) if !u.is_empty() => u,
            _ => self.last_url.lock().await.clone(),
        };
        let title = match self.title().await {
            Ok(t) => t,
            Err(_) => self.last_title.lock().await.clone(),
        };

        let scoped_selector = req
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let raw_nodes = if self.ax_tree_supported.load(Ordering::SeqCst) {
            match self
                .client()
                .call("Accessibility.getFullAXTree", json!({}))
                .await
            {
                Ok(ax_payload) => {
                    let main_nodes = if let Some(selector) = scoped_selector {
                        self.scope_cdp_ax_tree(selector, &ax_payload).await?
                    } else {
                        parse_cdp_ax_tree(&ax_payload)
                    };
                    if req.include_iframes && scoped_selector.is_none() {
                        match self.client().call("Page.getFrameTree", json!({})).await {
                            Ok(frame_tree) => {
                                let child_frames =
                                    collect_child_frames_from_frame_tree(&frame_tree, &url, None);
                                let child_trees =
                                    fetch_child_frame_ax_trees(self.client(), &child_frames).await;
                                merge_iframe_ax_nodes(main_nodes, child_trees, req.include_text)
                            }
                            Err(err) => {
                                debug!("Page.getFrameTree unavailable on Eco engine: {err}");
                                main_nodes
                            }
                        }
                    } else {
                        main_nodes
                    }
                }
                Err(err) if is_cdp_method_unsupported(&err) => {
                    debug!(
                        "Accessibility.getFullAXTree unsupported on `{}` ({err}); switching to DOM extraction fallback",
                        self.inner.capabilities().engine
                    );
                    self.ax_tree_supported.store(false, Ordering::SeqCst);
                    self.extract_dom_fallback_nodes(scoped_selector).await?
                }
                Err(err) => return Err(err),
            }
        } else {
            self.extract_dom_fallback_nodes(scoped_selector).await?
        };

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
            self.execute_single_action(hand_id, action, &mut eval_results)
                .await?;
            applied += 1;
        }

        let url = match self.current_url().await {
            Ok(u) if !u.is_empty() => u,
            _ => self.last_url.lock().await.clone(),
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
        if !self.inner.capabilities().supports_cookies_storage {
            return Err(SahasraError::ProtocolError(format!(
                "cookie/storage export is not supported by engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.export_storage().await
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.inner.capabilities().supports_cookies_storage {
            return Err(SahasraError::ProtocolError(format!(
                "cookie/storage import is not supported by engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.import_storage(snapshot).await?;
        if !snapshot.url.is_empty() {
            self.snapshots.lock().await.invalidate_all();
            *self.last_url.lock().await = snapshot.url.clone();
        }
        Ok(())
    }

    async fn start_screencast(
        &self,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        self.ensure_open()?;
        if !self.inner.capabilities().supports_screencast {
            return Err(SahasraError::ProtocolError(format!(
                "screencast is not supported by Eco engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.start_screencast(cfg).await
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.inner.capabilities().supports_screencast {
            return Err(SahasraError::ProtocolError(format!(
                "screencast is not supported by Eco engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.stop_screencast().await
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.inner.capabilities().supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "pointer input dispatch is not supported by Eco engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.dispatch_pointer_input(event).await
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.inner.capabilities().supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "keyboard input dispatch is not supported by Eco engine `{}`",
                self.inner.capabilities().engine
            )));
        }
        self.inner.dispatch_key_input(event).await
    }

    async fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        self.ensure_open()?;
        self.inner.capture_screenshot(hand_id, req).await
    }

    async fn console_logs(
        &self,
        hand_id: &HandId,
        query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        self.ensure_open()?;
        self.inner.console_logs(hand_id, query).await
    }

    async fn network_logs(
        &self,
        hand_id: &HandId,
        query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        self.ensure_open()?;
        self.inner.network_logs(hand_id, query).await
    }

    async fn network_detail(
        &self,
        hand_id: &HandId,
        query: &NetworkDetailQuery,
        access: &dyn NetworkBodyAccess,
    ) -> SahasraResult<NetworkDetailResponse> {
        self.ensure_open()?;
        self.inner.network_detail(hand_id, query, access).await
    }

    async fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        self.ensure_open()?;
        self.inner.capture_pdf(hand_id, req).await
    }

    async fn close(&self) -> SahasraResult<()> {
        self.inner.close().await
    }
}

macro_rules! impl_eco_driver_delegation {
    ($wrapper:ty) => {
        #[async_trait]
        impl BrowserDriver for $wrapper {
            fn capabilities(&self) -> DriverCapabilities {
                self.0.capabilities()
            }

            async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
                self.0.navigate(url).await
            }

            async fn current_url(&self) -> SahasraResult<String> {
                self.0.current_url().await
            }

            async fn title(&self) -> SahasraResult<String> {
                self.0.title().await
            }

            async fn snapshot(
                &self,
                hand_id: &HandId,
                req: &SnapshotRequest,
            ) -> SahasraResult<SnapshotResponse> {
                self.0.snapshot(hand_id, req).await
            }

            async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
                self.0.act(hand_id, req).await
            }

            async fn export_storage(&self) -> SahasraResult<StorageSnapshot> {
                self.0.export_storage().await
            }

            async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
                self.0.import_storage(snapshot).await
            }

            async fn start_screencast(
                &self,
                cfg: ScreencastConfig,
            ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
                self.0.start_screencast(cfg).await
            }

            async fn stop_screencast(&self) -> SahasraResult<()> {
                self.0.stop_screencast().await
            }

            async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
                self.0.dispatch_pointer_input(event).await
            }

            async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
                self.0.dispatch_key_input(event).await
            }

            async fn capture_screenshot(
                &self,
                hand_id: &HandId,
                req: &ScreenshotRequest,
            ) -> SahasraResult<ScreenshotResponse> {
                self.0.capture_screenshot(hand_id, req).await
            }

            async fn console_logs(
                &self,
                hand_id: &HandId,
                query: &ConsoleQuery,
            ) -> SahasraResult<ConsoleLogResponse> {
                self.0.console_logs(hand_id, query).await
            }

            async fn network_logs(
                &self,
                hand_id: &HandId,
                query: &NetworkQuery,
            ) -> SahasraResult<NetworkLogResponse> {
                self.0.network_logs(hand_id, query).await
            }

            async fn network_detail(
                &self,
                hand_id: &HandId,
                query: &NetworkDetailQuery,
                access: &dyn NetworkBodyAccess,
            ) -> SahasraResult<NetworkDetailResponse> {
                self.0.network_detail(hand_id, query, access).await
            }

            async fn capture_pdf(
                &self,
                hand_id: &HandId,
                req: &PdfExportRequest,
            ) -> SahasraResult<PdfExportResponse> {
                self.0.capture_pdf(hand_id, req).await
            }

            async fn close(&self) -> SahasraResult<()> {
                self.0.close().await
            }
        }
    };
}

/// CDP driver for the lightweight Apache-2.0 `Obscura` Eco engine.
#[derive(Debug)]
pub struct ObscuraCdpDriver(EcoCdpDriver);

impl ObscuraCdpDriver {
    /// Connects directly to an Obscura CDP WebSocket URL.
    pub async fn connect(ws_url: impl Into<String>) -> SahasraResult<Self> {
        let inner = EcoCdpDriver::connect(
            ws_url,
            DriverCapabilities::for_engine(BrowserEngine::Obscura),
        )
        .await?;
        Ok(Self(inner))
    }

    /// Discovers the Obscura page WebSocket URL from `http_endpoint` and connects.
    pub async fn connect_http(http_endpoint: &str) -> SahasraResult<Self> {
        let inner = EcoCdpDriver::connect_http(
            http_endpoint,
            DriverCapabilities::for_engine(BrowserEngine::Obscura),
        )
        .await?;
        Ok(Self(inner))
    }

    /// Wraps an already-connected [`CdpClient`] with Obscura capabilities.
    pub fn from_client(client: CdpClient) -> Self {
        Self(EcoCdpDriver::with_capabilities(
            client,
            DriverCapabilities::for_engine(BrowserEngine::Obscura),
        ))
    }

    /// Returns a reference to the underlying [`CdpClient`].
    pub fn client(&self) -> &CdpClient {
        self.0.client()
    }

    /// Probes CDP capabilities supported by this Obscura endpoint.
    pub async fn probe_capabilities(&self) -> EcoCapabilityProbe {
        self.0.probe_capabilities().await
    }

    /// Returns a reference to the wrapped [`EcoCdpDriver`].
    pub const fn inner(&self) -> &EcoCdpDriver {
        &self.0
    }
}

impl_eco_driver_delegation!(ObscuraCdpDriver);

/// CDP driver for the lightweight `MIT OR Apache-2.0` `Moli` Eco engine.
#[derive(Debug)]
pub struct MoliCdpDriver(EcoCdpDriver);

impl MoliCdpDriver {
    /// Connects directly to a Moli CDP WebSocket URL.
    pub async fn connect(ws_url: impl Into<String>) -> SahasraResult<Self> {
        let inner =
            EcoCdpDriver::connect(ws_url, DriverCapabilities::for_engine(BrowserEngine::Moli))
                .await?;
        Ok(Self(inner))
    }

    /// Discovers the Moli page WebSocket URL from `http_endpoint` and connects.
    pub async fn connect_http(http_endpoint: &str) -> SahasraResult<Self> {
        let inner = EcoCdpDriver::connect_http(
            http_endpoint,
            DriverCapabilities::for_engine(BrowserEngine::Moli),
        )
        .await?;
        Ok(Self(inner))
    }

    /// Wraps an already-connected [`CdpClient`] with Moli capabilities.
    pub fn from_client(client: CdpClient) -> Self {
        Self(EcoCdpDriver::with_capabilities(
            client,
            DriverCapabilities::for_engine(BrowserEngine::Moli),
        ))
    }

    /// Returns a reference to the underlying [`CdpClient`].
    pub fn client(&self) -> &CdpClient {
        self.0.client()
    }

    /// Probes CDP capabilities supported by this Moli endpoint.
    pub async fn probe_capabilities(&self) -> EcoCapabilityProbe {
        self.0.probe_capabilities().await
    }

    /// Returns a reference to the wrapped [`EcoCdpDriver`].
    pub const fn inner(&self) -> &EcoCdpDriver {
        &self.0
    }
}

impl_eco_driver_delegation!(MoliCdpDriver);

/// Out-of-process BYOB CDP driver for external `Lightpanda` (`AGPL-3.0-only`).
///
/// Communicates exclusively over CDP WebSocket without linking or bundling Lightpanda code.
#[derive(Debug)]
pub struct LightpandaExternalDriver(EcoCdpDriver);

impl LightpandaExternalDriver {
    /// Connects directly to a user-provided external Lightpanda CDP WebSocket URL.
    pub async fn connect(ws_url: impl Into<String>) -> SahasraResult<Self> {
        let inner = EcoCdpDriver::connect(
            ws_url,
            DriverCapabilities::for_engine(BrowserEngine::Lightpanda),
        )
        .await?;
        Ok(Self(inner))
    }

    /// Discovers the Lightpanda page WebSocket URL from `http_endpoint` and connects.
    pub async fn connect_http(http_endpoint: &str) -> SahasraResult<Self> {
        let inner = EcoCdpDriver::connect_http(
            http_endpoint,
            DriverCapabilities::for_engine(BrowserEngine::Lightpanda),
        )
        .await?;
        Ok(Self(inner))
    }

    /// Wraps an already-connected [`CdpClient`] with Lightpanda BYOB capabilities.
    pub fn from_client(client: CdpClient) -> Self {
        Self(EcoCdpDriver::with_capabilities(
            client,
            DriverCapabilities::for_engine(BrowserEngine::Lightpanda),
        ))
    }

    /// Returns a reference to the underlying [`CdpClient`].
    pub fn client(&self) -> &CdpClient {
        self.0.client()
    }

    /// Probes CDP capabilities supported by this external Lightpanda endpoint.
    pub async fn probe_capabilities(&self) -> EcoCapabilityProbe {
        self.0.probe_capabilities().await
    }

    /// Returns a reference to the wrapped [`EcoCdpDriver`].
    pub const fn inner(&self) -> &EcoCdpDriver {
        &self.0
    }

    /// Returns the compliance notice confirming strict out-of-process BYOB CDP isolation.
    pub const fn byob_isolation_notice() -> &'static str {
        LIGHTPANDA_BYOB_NOTICE
    }

    /// Always returns `true`, confirming this driver operates strictly out-of-process (BYOB).
    pub const fn is_byob_external() -> bool {
        true
    }
}

impl_eco_driver_delegation!(LightpandaExternalDriver);

/// Host availability flags used by [`EcoRoutingPolicy::decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct AvailableEngines {
    pub obscura: bool,
    pub moli: bool,
    pub lightpanda_byob: bool,
    pub chromium: bool,
    pub camoufox: bool,
}

/// Lightweight summary combining built-in pure-Rust `NativeHttpEcoDriver` availability with
/// external Eco binaries and `R-11` Lite Chromium fallback readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeEcoSupportSummary {
    /// Whether the built-in pure-Rust `NativeHttpEcoDriver` is compiled in (always `true`).
    pub native_http_eco: bool,
    /// Whether any external Eco browser binary (`obscura`, `moli`, or BYOB `lightpanda`)
    /// is available on the host.
    pub external_eco_binaries: bool,
    /// Whether host Chromium is available for `R-11` Lite Profile Chromium fallback.
    pub lite_chromium_fallback_ready: bool,
}

impl AvailableEngines {
    /// Returns `true` if `engine` is available on the host.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn supports(&self, engine: BrowserEngine) -> bool {
        match engine {
            BrowserEngine::NativeHttpEco => self.native_http_eco(),
            BrowserEngine::Obscura => self.obscura,
            BrowserEngine::Moli => self.moli,
            BrowserEngine::Lightpanda => self.lightpanda_byob,
            BrowserEngine::Chromium => self.chromium,
            BrowserEngine::Camoufox => self.camoufox,
        }
    }

    /// Returns `true` because the built-in pure-Rust `NativeHttpEcoDriver` is always
    /// compiled in with zero external browser binaries required.
    pub const fn native_http_eco_available() -> bool {
        true
    }

    /// Returns `true` indicating the built-in pure-Rust `NativeHttpEcoDriver` is always
    /// available regardless of host external binaries.
    #[allow(clippy::unused_self, clippy::trivially_copy_pass_by_ref)]
    pub const fn native_http_eco(&self) -> bool {
        Self::native_http_eco_available()
    }

    /// Returns `true` if any external Eco binary or the built-in pure-Rust
    /// `NativeHttpEcoDriver` is available.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn has_any_eco_engine(&self) -> bool {
        self.obscura || self.moli || self.lightpanda_byob || self.native_http_eco()
    }

    /// Returns a [`NativeEcoSupportSummary`] combining built-in native HTTP Eco availability,
    /// external Eco binary availability, and Lite Chromium fallback readiness.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub const fn eco_support_summary(&self) -> NativeEcoSupportSummary {
        NativeEcoSupportSummary {
            native_http_eco: self.native_http_eco(),
            external_eco_binaries: self.obscura || self.moli || self.lightpanda_byob,
            lite_chromium_fallback_ready: self.chromium,
        }
    }
}

/// Page/runtime signals influencing Eco routing, fallback, or Full-engine upgrades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EcoPageSignals {
    pub requires_takeover: bool,
    pub heavy_spa: bool,
    pub eco_probe_failed: bool,
}

/// Structured reason explaining why [`EcoRoutingPolicy::decide`] selected a fallback or upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcoFallbackReason {
    NoNativeEcoBinary,
    EcoProbeOrRenderFailed,
    TakeoverUpgradeToFull,
    HeavySpaUpgradeToFull,
}

impl EcoFallbackReason {
    /// Returns the canonical `snake_case` wire label for this fallback reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoNativeEcoBinary => "no_native_eco_binary",
            Self::EcoProbeOrRenderFailed => "eco_probe_or_render_failed",
            Self::TakeoverUpgradeToFull => "takeover_upgrade_to_full",
            Self::HeavySpaUpgradeToFull => "heavy_spa_upgrade_to_full",
        }
    }
}

impl fmt::Display for EcoFallbackReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Deterministic engine selection outcome produced by [`EcoRoutingPolicy::decide`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoRouteDecision {
    pub requested_mode: EngineMode,
    pub resolved_engine: BrowserEngine,
    pub effective_mode: EngineMode,
    pub lite_chromium_fallback: bool,
    pub byob_agpl_external: bool,
    pub fallback_reason: Option<EcoFallbackReason>,
}

/// Pure, deterministic routing and fallback policy for Eco vs Full engine selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EcoRoutingPolicy {
    pub allow_lite_chromium_fallback: bool,
    pub allow_byob_lightpanda: bool,
}

impl Default for EcoRoutingPolicy {
    fn default() -> Self {
        Self {
            allow_lite_chromium_fallback: true,
            allow_byob_lightpanda: true,
        }
    }
}

impl EcoRoutingPolicy {
    /// Returns `true` because the built-in pure-Rust `NativeHttpEcoDriver` is always
    /// compiled in with zero external browser binaries required.
    pub const fn native_http_eco_available() -> bool {
        true
    }

    /// Returns `true` when the enclave policy, interaction mode, and page signals allow
    /// running the session on the built-in pure-Rust `NativeHttpEcoDriver`.
    #[allow(clippy::unused_self, clippy::trivially_copy_pass_by_ref)]
    pub fn can_use_native_http_eco(
        &self,
        enclave: &EnclaveConfig,
        interaction_mode: InteractionMode,
        signals: &EcoPageSignals,
    ) -> bool {
        enclave.engine.migration_policy != MigrationPolicy::RequireFullFromStart
            && interaction_mode != InteractionMode::Takeover
            && !signals.requires_takeover
            && !signals.heavy_spa
            && !signals.eco_probe_failed
    }

    /// Evaluates the requested engine mode, enclave policy, interaction mode, available binaries,
    /// and page signals to produce a deterministic [`EcoRouteDecision`].
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub fn decide(
        &self,
        requested_engine_mode: EngineMode,
        enclave: &EnclaveConfig,
        interaction_mode: InteractionMode,
        available: &AvailableEngines,
        signals: &EcoPageSignals,
    ) -> SahasraResult<EcoRouteDecision> {
        match requested_engine_mode {
            EngineMode::Full => Self::decide_full(enclave, available),
            EngineMode::Eco => self.decide_eco(enclave, interaction_mode, available, signals),
        }
    }

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn decide_full(
        enclave: &EnclaveConfig,
        available: &AvailableEngines,
    ) -> SahasraResult<EcoRouteDecision> {
        let resolved_engine = if enclave.engine.driver.engine_mode() == EngineMode::Full
            && available.supports(enclave.engine.driver)
        {
            enclave.engine.driver
        } else if available.chromium {
            BrowserEngine::Chromium
        } else {
            return Err(SahasraError::BrowserNotFound(
                "no Full browser engine available; install Chromium/Chrome or set SAHASRA_CHROMIUM_BIN"
                    .to_owned(),
            ));
        };

        Ok(EcoRouteDecision {
            requested_mode: EngineMode::Full,
            resolved_engine,
            effective_mode: EngineMode::Full,
            lite_chromium_fallback: false,
            byob_agpl_external: false,
            fallback_reason: None,
        })
    }

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn decide_eco(
        &self,
        enclave: &EnclaveConfig,
        interaction_mode: InteractionMode,
        available: &AvailableEngines,
        signals: &EcoPageSignals,
    ) -> SahasraResult<EcoRouteDecision> {
        if enclave.engine.migration_policy == MigrationPolicy::RequireFullFromStart {
            return Err(SahasraError::InvalidConfig(
                "enclave migration_policy is `require_full_from_start`, which forbids Eco mode"
                    .to_owned(),
            ));
        }

        if interaction_mode == InteractionMode::Takeover || signals.requires_takeover {
            if enclave.engine.migration_policy == MigrationPolicy::Forbid {
                return Err(SahasraError::PolicyDenied(
                    "Eco mode cannot upgrade to Full engine for takeover when migration_policy is `forbid`"
                        .to_owned(),
                ));
            }
            if !available.chromium {
                return Err(SahasraError::BrowserNotFound(
                    "takeover upgrade from Eco to Full requires Chromium (set SAHASRA_CHROMIUM_BIN)"
                        .to_owned(),
                ));
            }
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Chromium,
                effective_mode: EngineMode::Full,
                lite_chromium_fallback: false,
                byob_agpl_external: false,
                fallback_reason: Some(EcoFallbackReason::TakeoverUpgradeToFull),
            });
        }

        if signals.heavy_spa && enclave.engine.migration_policy != MigrationPolicy::Forbid {
            if !available.chromium {
                return Err(SahasraError::BrowserNotFound(
                    "heavy SPA upgrade from Eco to Full requires Chromium (set SAHASRA_CHROMIUM_BIN)"
                        .to_owned(),
                ));
            }
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Chromium,
                effective_mode: EngineMode::Full,
                lite_chromium_fallback: false,
                byob_agpl_external: false,
                fallback_reason: Some(EcoFallbackReason::HeavySpaUpgradeToFull),
            });
        }

        if signals.eco_probe_failed {
            if self.allow_lite_chromium_fallback && available.chromium {
                return Ok(EcoRouteDecision {
                    requested_mode: EngineMode::Eco,
                    resolved_engine: BrowserEngine::Chromium,
                    effective_mode: EngineMode::Eco,
                    lite_chromium_fallback: true,
                    byob_agpl_external: false,
                    fallback_reason: Some(EcoFallbackReason::EcoProbeOrRenderFailed),
                });
            }
            return Err(SahasraError::BrowserNotFound(
                "Eco engine probe/render failed and Lite Chromium fallback is unavailable (set SAHASRA_CHROMIUM_BIN)"
                    .to_owned(),
            ));
        }

        self.pick_eco_engine(enclave.engine.driver, available)
    }

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn pick_eco_engine(
        &self,
        configured_driver: BrowserEngine,
        available: &AvailableEngines,
    ) -> SahasraResult<EcoRouteDecision> {
        if configured_driver.engine_mode() == EngineMode::Eco {
            let configured_available = match configured_driver {
                BrowserEngine::Lightpanda => {
                    self.allow_byob_lightpanda && available.lightpanda_byob
                }
                other => available.supports(other),
            };
            if configured_available {
                return Ok(EcoRouteDecision {
                    requested_mode: EngineMode::Eco,
                    resolved_engine: configured_driver,
                    effective_mode: EngineMode::Eco,
                    lite_chromium_fallback: false,
                    byob_agpl_external: configured_driver == BrowserEngine::Lightpanda,
                    fallback_reason: None,
                });
            }
        }

        if available.obscura {
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Obscura,
                effective_mode: EngineMode::Eco,
                lite_chromium_fallback: false,
                byob_agpl_external: false,
                fallback_reason: None,
            });
        }

        if available.moli {
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Moli,
                effective_mode: EngineMode::Eco,
                lite_chromium_fallback: false,
                byob_agpl_external: false,
                fallback_reason: None,
            });
        }

        if self.allow_byob_lightpanda && available.lightpanda_byob {
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Lightpanda,
                effective_mode: EngineMode::Eco,
                lite_chromium_fallback: false,
                byob_agpl_external: true,
                fallback_reason: None,
            });
        }

        if self.allow_lite_chromium_fallback && available.chromium {
            return Ok(EcoRouteDecision {
                requested_mode: EngineMode::Eco,
                resolved_engine: BrowserEngine::Chromium,
                effective_mode: EngineMode::Eco,
                lite_chromium_fallback: true,
                byob_agpl_external: false,
                fallback_reason: Some(EcoFallbackReason::NoNativeEcoBinary),
            });
        }

        Err(SahasraError::BrowserNotFound(
            "no Eco browser engine or Lite Chromium fallback available; set SAHASRA_OBSCURA_BIN, SAHASRA_MOLI_BIN, SAHASRA_LIGHTPANDA_BIN, or SAHASRA_CHROMIUM_BIN"
                .to_owned(),
        ))
    }
}

async fn enable_domains_best_effort(client: &CdpClient) {
    for method in CORE_CDP_ENABLE_METHODS {
        if let Err(err) = client.call(method, json!({})).await {
            debug!("optional CDP domain `{method}` unavailable: {err}");
        }
    }
}

async fn evaluate_cdp_js(client: &CdpClient, expression: &str) -> SahasraResult<Value> {
    let res = client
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
        let msg = crate::cdp::extract_eval_exception_message(exc);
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

fn is_cdp_method_unsupported(err: &SahasraError) -> bool {
    let SahasraError::ProtocolError(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("-32601")
        || lower.contains("method not found")
        || lower.contains("wasn't found")
        || lower.contains("not implemented")
        || lower.contains("unsupported")
}

fn parse_dom_fallback_nodes(value: &Value) -> SahasraResult<Vec<RawAxNode>> {
    let decoded: Value = match value {
        Value::String(raw_json) => serde_json::from_str(raw_json).map_err(|err| {
            SahasraError::ProtocolError(format!(
                "failed to parse DOM fallback AX JSON payload: {err}"
            ))
        })?,
        other => other.clone(),
    };

    if decoded.is_null() {
        return Ok(Vec::new());
    }

    if decoded.is_object() && decoded.get("nodes").and_then(Value::as_array).is_some() {
        return Ok(parse_cdp_ax_tree(&decoded));
    }

    let Some(items) = decoded.as_array() else {
        return Err(SahasraError::ProtocolError(
            "DOM fallback extraction returned non-array payload".to_owned(),
        ));
    };

    let mut nodes = Vec::with_capacity(items.len());
    for item in items {
        let role = extract_string_or_value(item.get("role")).unwrap_or_default();
        let name = extract_string_or_value(item.get("name")).unwrap_or_default();
        let val = extract_string_or_value(item.get("value"));
        let focusable = item
            .get("focusable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hidden = item.get("hidden").and_then(Value::as_bool).unwrap_or(false);
        let ignored = item
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let backend_dom_node_id = item
            .get("backend_dom_node_id")
            .or_else(|| item.get("backendDOMNodeId"))
            .and_then(Value::as_i64);
        let bounds = item.get("bounds").and_then(|b| {
            Some(BoundingBox {
                x: b.get("x")?.as_f64()?,
                y: b.get("y")?.as_f64()?,
                width: b.get("width")?.as_f64()?,
                height: b.get("height")?.as_f64()?,
            })
        });

        nodes.push(RawAxNode {
            role,
            name,
            value: val,
            states: crate::axtree::AxStates::default(),
            table: crate::axtree::TableLayout::default(),
            focusable,
            hidden,
            ignored,
            backend_dom_node_id,
            bounds,
        });
    }

    Ok(nodes)
}

fn extract_string_or_value(field: Option<&Value>) -> Option<String> {
    let field = field?;
    if let Some(s) = field.as_str() {
        return Some(s.to_owned());
    }
    let inner = field.get("value")?;
    match inner {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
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
    Some((xs.iter().sum::<f64>() / 4.0, ys.iter().sum::<f64>() / 4.0))
}

fn serialize_js_literal<T: Serialize>(value: &T, label: &str) -> SahasraResult<String> {
    serde_json::to_string(value).map_err(|err| {
        SahasraError::ProtocolError(format!("failed to serialize JS {label}: {err}"))
    })
}

fn build_js_target_descriptor(resolved: &ResolvedElement) -> SahasraResult<String> {
    let center = resolved.bounds.map(BoundingBox::center);
    let descriptor = json!({
        "handle": resolved.handle,
        "backendId": resolved.backend_dom_node_id,
        "role": resolved.node.role,
        "name": resolved.node.name,
        "cx": center.map(|(x, _)| x),
        "cy": center.map(|(_, y)| y),
    });
    serialize_js_literal(&descriptor, "target descriptor")
}

const JS_FIND_TARGET_FN: &str = r#"const findTarget = (target) => {
  if (typeof document === 'undefined') { return null; }
  if (target.backendId !== null && target.backendId !== undefined) {
    const byId = document.querySelector('[data-sahasra-eco-id="' + target.backendId + '"]');
    if (byId) { return byId; }
  }
  if (typeof target.cx === 'number' && typeof target.cy === 'number' && typeof document.elementFromPoint === 'function') {
    const atPoint = document.elementFromPoint(target.cx, target.cy);
    if (atPoint) { return atPoint; }
  }
  const role = String(target.role || '').toLowerCase();
  const name = String(target.name || '').trim().toLowerCase();
  const candidates = Array.from(document.querySelectorAll('button,a,input,textarea,select,[role],[tabindex]'));
  for (const el of candidates) {
    const elRole = (el.getAttribute('role') || el.tagName || '').toLowerCase();
    const label = (el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.innerText || el.textContent || '').trim().toLowerCase();
    const roleMatch = !role || elRole === role || (role === 'textbox' && elRole === 'input') || (role === 'link' && elRole === 'a');
    if (roleMatch && (!name || label === name || label.includes(name))) {
      return el;
    }
  }
  return null;
};"#;

fn build_js_click_script(resolved: &ResolvedElement) -> SahasraResult<String> {
    let target = build_js_target_descriptor(resolved)?;
    Ok(format!(
        "(() => {{ const target = {target}; {JS_FIND_TARGET_FN} const el = findTarget(target); if (!el) {{ return {{ ok: false, error: 'element not found' }}; }} if (typeof el.focus === 'function') {{ el.focus(); }} if (typeof el.click === 'function') {{ el.click(); }} else {{ el.dispatchEvent(new MouseEvent('click', {{ bubbles: true, cancelable: true }})); }} return {{ ok: true }}; }})()"
    ))
}

fn build_js_type_script(
    resolved: &ResolvedElement,
    text: &str,
    submit: bool,
) -> SahasraResult<String> {
    let target = build_js_target_descriptor(resolved)?;
    let encoded_text = serialize_js_literal(&text, "type text")?;
    Ok(format!(
        "(() => {{ const target = {target}; const text = {encoded_text}; const submit = {submit}; {JS_FIND_TARGET_FN} const el = findTarget(target); if (!el) {{ return {{ ok: false, error: 'element not found' }}; }} if (typeof el.focus === 'function') {{ el.focus(); }} if ('value' in el) {{ el.value = text; }} else if (el.isContentEditable) {{ el.textContent = text; }} el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); if (submit) {{ el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', bubbles: true, cancelable: true }})); el.dispatchEvent(new KeyboardEvent('keyup', {{ key: 'Enter', bubbles: true, cancelable: true }})); if (el.form) {{ if (typeof el.form.requestSubmit === 'function') {{ el.form.requestSubmit(); }} else if (typeof el.form.submit === 'function') {{ el.form.submit(); }} }} }} return {{ ok: true }}; }})()"
    ))
}

fn build_js_key_script(key: &str) -> SahasraResult<String> {
    let encoded_key = serialize_js_literal(&key, "key name")?;
    Ok(format!(
        "(() => {{ const key = {encoded_key}; const el = (typeof document !== 'undefined' && (document.activeElement || document.body || document)) || null; if (!el) {{ return {{ ok: false, error: 'no active DOM target' }}; }} el.dispatchEvent(new KeyboardEvent('keydown', {{ key, bubbles: true, cancelable: true }})); el.dispatchEvent(new KeyboardEvent('keyup', {{ key, bubbles: true, cancelable: true }})); return {{ ok: true }}; }})()"
    ))
}

fn build_js_hover_script(resolved: &ResolvedElement) -> SahasraResult<String> {
    let target = build_js_target_descriptor(resolved)?;
    Ok(format!(
        "(() => {{ const target = {target}; {JS_FIND_TARGET_FN} const el = findTarget(target); if (!el) {{ return {{ ok: false, error: 'element not found' }}; }} if (typeof el.scrollIntoView === 'function') {{ el.scrollIntoView({{ block: 'center', inline: 'center' }}); }} el.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true, cancelable: true }})); el.dispatchEvent(new MouseEvent('mouseenter', {{ bubbles: false }})); el.dispatchEvent(new MouseEvent('mousemove', {{ bubbles: true, cancelable: true }})); return {{ ok: true }}; }})()"
    ))
}

fn build_js_select_script(resolved: &ResolvedElement, value: &str) -> SahasraResult<String> {
    let target = build_js_target_descriptor(resolved)?;
    let encoded_value = serialize_js_literal(&value, "select value")?;
    Ok(format!(
        "(() => {{ const target = {target}; const desired = {encoded_value}; {JS_FIND_TARGET_FN} const el = findTarget(target); if (!el) {{ return {{ ok: false, error: 'element not found' }}; }} const fn = ({SELECT_OPTION_JS}); return fn.call(el, desired); }})()"
    ))
}

fn build_js_scroll_script(
    resolved: &ResolvedElement,
    delta_x: i32,
    delta_y: i32,
) -> SahasraResult<String> {
    let target = build_js_target_descriptor(resolved)?;
    Ok(format!(
        "(() => {{ const target = {target}; {JS_FIND_TARGET_FN} const el = findTarget(target); if (!el) {{ return {{ ok: false, error: 'element not found' }}; }} if (typeof el.scrollIntoView === 'function') {{ el.scrollIntoView({{ block: 'center', inline: 'center' }}); }} if ({delta_x} !== 0 || {delta_y} !== 0) {{ if (typeof el.scrollBy === 'function') {{ el.scrollBy({delta_x}, {delta_y}); }} else {{ window.scrollBy({delta_x}, {delta_y}); }} }} return {{ ok: true }}; }})()"
    ))
}

fn check_js_action_outcome(result: &Value, action: &str, target: &str) -> SahasraResult<()> {
    if result.get("ok").and_then(Value::as_bool) == Some(false) {
        if let Some(reason) = result["blocked"].as_str() {
            return Err(SahasraError::TargetNotActionable(reason.to_owned()));
        }
        let reason = result
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("DOM action failed");
        return Err(SahasraError::ProtocolError(format!(
            "Eco JS fallback `{action}` failed for `{target}`: {reason}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sahasra_core::{EnclaveConfig, InteractionMode, MigrationPolicy};

    use super::{AvailableEngines, EcoPageSignals, EcoRoutingPolicy, NativeEcoSupportSummary};

    #[test]
    fn available_engines_native_http_eco_helpers_and_summary() -> Result<(), serde_json::Error> {
        assert!(AvailableEngines::native_http_eco_available());

        let none = AvailableEngines::default();
        assert!(none.native_http_eco());
        assert!(none.has_any_eco_engine());
        assert_eq!(
            none.eco_support_summary(),
            NativeEcoSupportSummary {
                native_http_eco: true,
                external_eco_binaries: false,
                lite_chromium_fallback_ready: false,
            }
        );

        let chromium_only = AvailableEngines {
            chromium: true,
            ..AvailableEngines::default()
        };
        assert!(chromium_only.native_http_eco());
        assert!(chromium_only.has_any_eco_engine());
        assert_eq!(
            chromium_only.eco_support_summary(),
            NativeEcoSupportSummary {
                native_http_eco: true,
                external_eco_binaries: false,
                lite_chromium_fallback_ready: true,
            }
        );

        for external in [
            AvailableEngines {
                obscura: true,
                ..AvailableEngines::default()
            },
            AvailableEngines {
                moli: true,
                ..AvailableEngines::default()
            },
            AvailableEngines {
                lightpanda_byob: true,
                ..AvailableEngines::default()
            },
        ] {
            assert!(external.native_http_eco());
            assert!(external.has_any_eco_engine());
            let summary = external.eco_support_summary();
            assert!(summary.native_http_eco);
            assert!(summary.external_eco_binaries);
            assert!(!summary.lite_chromium_fallback_ready);
        }

        let all = AvailableEngines {
            obscura: true,
            moli: true,
            lightpanda_byob: true,
            chromium: true,
            camoufox: true,
        };
        let summary = all.eco_support_summary();
        assert_eq!(
            summary,
            NativeEcoSupportSummary {
                native_http_eco: true,
                external_eco_binaries: true,
                lite_chromium_fallback_ready: true,
            }
        );

        let serialized = serde_json::to_string(&summary)?;
        let decoded: NativeEcoSupportSummary = serde_json::from_str(&serialized)?;
        assert_eq!(decoded, summary);
        Ok(())
    }

    #[test]
    fn eco_routing_policy_can_use_native_http_eco_matrix() {
        assert!(EcoRoutingPolicy::native_http_eco_available());

        let policy = EcoRoutingPolicy::default();
        let strict_policy = EcoRoutingPolicy {
            allow_lite_chromium_fallback: false,
            allow_byob_lightpanda: false,
        };
        let default_enclave = EnclaveConfig::default_for("native-eco-default");
        let no_signals = EcoPageSignals::default();

        assert!(policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Headless,
            &no_signals,
        ));
        assert!(strict_policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Headless,
            &no_signals,
        ));
        assert!(policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Observe,
            &no_signals,
        ));

        let mut forbid_enclave = EnclaveConfig::default_for("native-eco-forbid");
        forbid_enclave.engine.migration_policy = MigrationPolicy::Forbid;
        assert!(policy.can_use_native_http_eco(
            &forbid_enclave,
            InteractionMode::Headless,
            &no_signals,
        ));

        assert!(!policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Takeover,
            &no_signals,
        ));

        let takeover_signal = EcoPageSignals {
            requires_takeover: true,
            ..EcoPageSignals::default()
        };
        assert!(!policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Headless,
            &takeover_signal,
        ));

        let heavy_spa_signal = EcoPageSignals {
            heavy_spa: true,
            ..EcoPageSignals::default()
        };
        assert!(!policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Headless,
            &heavy_spa_signal,
        ));

        let probe_failed_signal = EcoPageSignals {
            eco_probe_failed: true,
            ..EcoPageSignals::default()
        };
        assert!(!policy.can_use_native_http_eco(
            &default_enclave,
            InteractionMode::Headless,
            &probe_failed_signal,
        ));

        let mut require_full_enclave = EnclaveConfig::default_for("native-eco-require-full");
        require_full_enclave.engine.migration_policy = MigrationPolicy::RequireFullFromStart;
        assert!(!policy.can_use_native_http_eco(
            &require_full_enclave,
            InteractionMode::Headless,
            &no_signals,
        ));
    }

    #[tokio::test]
    async fn eco_cdp_driver_act_populates_eval_results() -> Result<(), Box<dyn std::error::Error>> {
        use futures_util::{SinkExt as _, StreamExt as _};
        use sahasra_core::{ActKind, ActRequest, BrowserEngine, HandId};
        use serde_json::{Value, json};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        use crate::driver::{BrowserDriver as _, DriverCapabilities};

        use super::EcoCdpDriver;

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let ws_url = format!("ws://{addr}/devtools/page/eco-eval");

        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut reader) = ws.split();
            let mut current_url = "about:blank".to_owned();
            let mut current_title = "Eco Eval Title".to_owned();

            while let Some(Ok(msg)) = reader.next().await {
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let Ok(req) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let Some(id) = req.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let method = req
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                let response = match method {
                    "Page.navigate" => {
                        if let Some(url) = params.get("url").and_then(Value::as_str) {
                            url.clone_into(&mut current_url);
                            current_title = "Eco Eval Title".to_owned();
                        }
                        json!({ "id": id, "result": { "frameId": "E1", "loaderId": "L1" } })
                    }
                    "Runtime.evaluate" => {
                        let expr = params
                            .get("expression")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let value = match expr {
                            "window.location.href" => json!(current_url),
                            "document.title" => json!(current_title),
                            "21 * 2" => json!(42),
                            _ => json!({ "evaluated": expr }),
                        };
                        json!({ "id": id, "result": { "result": { "value": value } } })
                    }
                    _ => json!({ "id": id, "result": {} }),
                };

                if sink
                    .send(Message::Text(response.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let driver = EcoCdpDriver::connect(
            &ws_url,
            DriverCapabilities::for_engine(BrowserEngine::Obscura),
        )
        .await?;
        let hand = HandId::new("eco-eval");
        driver.navigate("https://eco.example.com/eval").await?;

        let act_res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Eval {
                            expression: "21 * 2".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "document.title".to_owned(),
                        },
                    ],
                },
            )
            .await?;

        assert_eq!(act_res.applied, 2);
        assert_eq!(
            act_res.eval_results,
            vec![json!(42), json!("Eco Eval Title")]
        );

        driver.close().await?;
        server.abort();
        Ok(())
    }
}
