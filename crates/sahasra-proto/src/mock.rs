//! Deterministic in-memory [`MockBrowserDriver`] implementing [`BrowserDriver`]
//! for headless CI tests across `sahasra-proto`, `sahasra-runtime`, `sahasra-swarm`,
//! and `sahasrad` without requiring a local Chromium binary.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use async_trait::async_trait;
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ConsoleEntry, ConsoleLogResponse, ConsoleQuery, HandId,
    NetworkEntry, NetworkLogResponse, NetworkQuery, PdfExportRequest, PdfExportResponse,
    SahasraError, SahasraResult, ScreenshotRequest, ScreenshotResponse, SnapshotRequest,
    SnapshotResponse,
};
use tokio::sync::{Mutex, broadcast};

use crate::axtree::{BoundingBox, RawAxNode, SnapshotEngine};
use crate::cdp::{
    MAX_DEVTOOLS_LOG_ENTRIES, decode_base64, filter_console_entries, filter_network_entries,
    normalize_screenshot_format, parse_image_dimensions, validate_and_format_upload_basenames,
    validate_pdf_request,
};
use crate::driver::{
    BrowserDriver, DriverCapabilities, KeyInputEvent, NavigationResult, PointerInputEvent,
    ScreencastConfig, ScreencastFrameData, StorageSnapshot,
};

const MOCK_SCREENCAST_CAPACITY: usize = 32;
const MOCK_PNG_1X1_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const MOCK_JPEG_1X1_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=";
const MOCK_WEBP_1X1_B64: &str = "UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=";
/// Base64 encoding of `%PDF-1.4\n%%EOF\n` (15 bytes).
const MOCK_PDF_B64: &str = "JVBERi0xLjQKJSVFT0YK";

/// Pre-seeded page fixture for [`MockBrowserDriver`].
#[derive(Debug, Clone, PartialEq)]
pub struct MockPage {
    pub url: String,
    pub title: String,
    pub nodes: Vec<RawAxNode>,
}

impl MockPage {
    /// Creates a new mock page fixture for `url`.
    pub fn new(url: impl Into<String>, title: impl Into<String>, nodes: Vec<RawAxNode>) -> Self {
        Self {
            url: url.into(),
            title: title.into(),
            nodes,
        }
    }
}

#[derive(Debug)]
struct MockDriverState {
    current_url: String,
    current_title: String,
    current_nodes: Vec<RawAxNode>,
    pages: HashMap<String, MockPage>,
    snapshots: SnapshotEngine,
    storage: StorageSnapshot,
    screencast_tx: Option<broadcast::Sender<ScreencastFrameData>>,
    screencast_cfg: Option<ScreencastConfig>,
    next_frame_id: u64,
    next_nav_seq: u64,
    pointer_events: Vec<PointerInputEvent>,
    key_events: Vec<KeyInputEvent>,
    eval_expressions: Vec<String>,
    clicked_handles: Vec<String>,
    hovered_handles: Vec<String>,
    scrolled_events: Vec<(Option<String>, i32, i32)>,
    uploaded_files: Vec<(String, Vec<String>)>,
    console_entries: VecDeque<ConsoleEntry>,
    total_console_captured: usize,
    network_entries: VecDeque<NetworkEntry>,
    total_network_captured: usize,
    closed: bool,
}

impl MockDriverState {
    fn new() -> Self {
        Self {
            current_url: "about:blank".to_owned(),
            current_title: String::new(),
            current_nodes: Vec::new(),
            pages: HashMap::new(),
            snapshots: SnapshotEngine::new(),
            storage: StorageSnapshot {
                url: "about:blank".to_owned(),
                ..StorageSnapshot::default()
            },
            screencast_tx: None,
            screencast_cfg: None,
            next_frame_id: 0,
            next_nav_seq: 0,
            pointer_events: Vec::new(),
            key_events: Vec::new(),
            eval_expressions: Vec::new(),
            clicked_handles: Vec::new(),
            hovered_handles: Vec::new(),
            scrolled_events: Vec::new(),
            uploaded_files: Vec::new(),
            console_entries: VecDeque::new(),
            total_console_captured: 0,
            network_entries: VecDeque::new(),
            total_network_captured: 0,
            closed: false,
        }
    }

    fn ensure_open(&self) -> SahasraResult<()> {
        if self.closed {
            return Err(SahasraError::ProtocolError(
                "MockBrowserDriver is closed".to_owned(),
            ));
        }
        Ok(())
    }

    fn apply_navigation(&mut self, url: &str) -> NavigationResult {
        self.next_nav_seq = self.next_nav_seq.saturating_add(1);
        let nav_seq = self.next_nav_seq;

        let page = self
            .pages
            .get(url)
            .cloned()
            .unwrap_or_else(|| synthesize_default_page(url, nav_seq));

        self.current_url = page.url.clone();
        self.current_title = page.title.clone();
        self.current_nodes = page.nodes;
        self.storage.url = self.current_url.clone();
        self.snapshots.invalidate_all();

        NavigationResult {
            url: self.current_url.clone(),
            title: self.current_title.clone(),
            frame_id: Some(format!("mock-frame-{nav_seq}")),
            loader_id: Some(format!("mock-loader-{nav_seq}")),
            http_status: Some(200),
        }
    }

    fn wait_for_selector(
        &self,
        selector: &str,
        state: sahasra_core::SelectorState,
    ) -> SahasraResult<()> {
        if state != sahasra_core::SelectorState::Attached {
            return Err(SahasraError::ProtocolError(
                "the mock driver only supports attached selector waits".to_owned(),
            ));
        }
        if !mock_selector_matches_nodes(&self.current_nodes, selector) {
            return Err(SahasraError::ProtocolError(format!(
                "mock WaitForSelector condition unmet for `{selector}`"
            )));
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one exhaustive arm per protocol action"
    )]
    fn apply_action(
        &mut self,
        hand_id: &HandId,
        action: &ActKind,
        eval_results: &mut Vec<serde_json::Value>,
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
                    "drag is not supported by the mock browser engine".to_owned(),
                ));
            }
            ActKind::Fill { .. }
            | ActKind::Clear { .. }
            | ActKind::Check { .. }
            | ActKind::Uncheck { .. }
            | ActKind::Focus { .. }
            | ActKind::DoubleClick { .. } => {
                return Err(SahasraError::ProtocolError(
                    "native form actions are not supported by the mock browser engine".to_owned(),
                ));
            }
            ActKind::Navigate { url } => {
                self.apply_navigation(url);
            }
            ActKind::Click { handle } => {
                self.snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                self.clicked_handles.push(handle.clone());
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let resolved = self
                    .snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                self.set_node_value(&resolved, text);
                if *submit {
                    self.key_events.push(KeyInputEvent::key_down("Enter"));
                    self.key_events.push(KeyInputEvent::key_up("Enter"));
                }
            }
            ActKind::Key { key } => {
                self.key_events.push(KeyInputEvent::key_down(key));
                self.key_events.push(KeyInputEvent::key_up(key));
            }
            ActKind::Eval { expression } => {
                self.eval_expressions.push(expression.clone());
                if expression.trim_start().starts_with("throw ") {
                    return Err(SahasraError::ProtocolError(format!(
                        "mock JS evaluation error: {expression}"
                    )));
                }
                eval_results.push(serde_json::json!({ "mock_eval": expression }));
            }
            ActKind::Hover { handle } => {
                self.snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                self.hovered_handles.push(handle.clone());
            }
            ActKind::Select { handle, value } => {
                let resolved = self
                    .snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                self.set_node_value(&resolved, value);
            }
            ActKind::Scroll {
                handle,
                delta_x,
                delta_y,
            } => {
                if let Some(h) = handle {
                    self.snapshots.resolve_handle_for_hand(hand_id, h, None)?;
                }
                self.scrolled_events
                    .push((handle.clone(), *delta_x, *delta_y));
            }
            ActKind::WaitForText { text, absent, .. } => {
                let found = self.current_title.contains(text)
                    || self.current_nodes.iter().any(|node| {
                        !node.hidden
                            && !node.ignored
                            && (node.name.contains(text)
                                || node.value.as_deref().is_some_and(|v| v.contains(text)))
                    });
                if found == *absent {
                    return Err(SahasraError::ProtocolError(format!(
                        "mock WaitForText condition unmet for {text:?} (absent={absent})"
                    )));
                }
            }
            ActKind::WaitForUrl { pattern, .. } => {
                if !self.current_url.contains(pattern) {
                    return Err(SahasraError::ProtocolError(format!(
                        "mock WaitForUrl condition unmet: {:?} does not contain {:?}",
                        self.current_url, pattern
                    )));
                }
            }
            ActKind::WaitForSelector {
                selector, state, ..
            } => self.wait_for_selector(selector, *state)?,
            ActKind::Upload { handle, files } => {
                let basenames = validate_and_format_upload_basenames(files)?;
                let resolved = self
                    .snapshots
                    .resolve_handle_for_hand(hand_id, handle, None)?;
                self.uploaded_files.push((handle.clone(), files.clone()));
                self.set_node_value(&resolved, &basenames);
            }
            ActKind::WaitMs { .. } => {}
        }
        Ok(())
    }

    fn set_node_value(&mut self, resolved: &crate::axtree::ResolvedElement, value: &str) {
        if let Some(target_node) = self.current_nodes.iter_mut().find(|node| {
            match (resolved.backend_dom_node_id, node.backend_dom_node_id) {
                (Some(a), Some(b)) => a == b,
                _ => {
                    node.role.eq_ignore_ascii_case(&resolved.node.role)
                        && node.name == resolved.node.name
                }
            }
        }) {
            target_node.value = Some(value.to_owned());
        }
    }
}

fn synthesize_default_page(url: &str, nav_seq: u64) -> MockPage {
    let base_dom = i64::try_from(nav_seq.saturating_mul(100)).unwrap_or(100);
    let title = format!("Mock Page ({url})");
    MockPage {
        url: url.to_owned(),
        title: title.clone(),
        nodes: vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: title,
                backend_dom_node_id: Some(base_dom + 1),
                bounds: Some(BoundingBox {
                    x: 24.0,
                    y: 24.0,
                    width: 400.0,
                    height: 40.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "link".to_owned(),
                name: "More information...".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(base_dom + 2),
                bounds: Some(BoundingBox {
                    x: 24.0,
                    y: 80.0,
                    width: 180.0,
                    height: 24.0,
                }),
                ..RawAxNode::default()
            },
        ],
    }
}

/// Deterministic in-memory [`BrowserDriver`] for headless CI and unit testing.
#[derive(Debug)]
pub struct MockBrowserDriver {
    capabilities: DriverCapabilities,
    state: Mutex<MockDriverState>,
}

impl Default for MockBrowserDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl MockBrowserDriver {
    /// Creates a new [`MockBrowserDriver`] advertising default Chromium capabilities.
    pub fn new() -> Self {
        Self::with_capabilities(DriverCapabilities::chromium())
    }

    /// Creates a new [`MockBrowserDriver`] advertising custom [`DriverCapabilities`]
    /// (for example to simulate Eco engines without screencast or takeover support).
    pub fn with_capabilities(capabilities: DriverCapabilities) -> Self {
        Self {
            capabilities,
            state: Mutex::new(MockDriverState::new()),
        }
    }

    /// Registers a [`MockPage`] fixture using builder chaining before sharing the driver.
    pub fn with_page(mut self, page: MockPage) -> Self {
        self.state.get_mut().pages.insert(page.url.clone(), page);
        self
    }

    /// Registers or replaces a [`MockPage`] fixture dynamically at runtime.
    pub async fn register_page(&self, page: MockPage) {
        self.state.lock().await.pages.insert(page.url.clone(), page);
    }

    /// Replaces the current page's raw AXTree nodes (for testing DOM updates and Delta Diffs).
    pub async fn set_current_nodes(&self, nodes: Vec<RawAxNode>) {
        self.state.lock().await.current_nodes = nodes;
    }

    /// Emits a synthetic screencast frame to all active subscribers.
    pub async fn emit_screencast_frame(&self, data_b64: impl Into<String>) -> SahasraResult<u64> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let Some(tx) = st.screencast_tx.clone() else {
            return Err(SahasraError::ProtocolError(
                "mock screencast is not active".to_owned(),
            ));
        };
        let cfg = st
            .screencast_cfg
            .clone()
            .unwrap_or_else(ScreencastConfig::default);
        st.next_frame_id = st.next_frame_id.saturating_add(1);
        let frame_id = st.next_frame_id;
        let session_id = i64::try_from(frame_id).unwrap_or(i64::MAX);
        let frame = ScreencastFrameData {
            frame_id,
            session_id,
            format: cfg.format,
            width: cfg.max_width,
            height: cfg.max_height,
            device_scale: 1.0,
            data_b64: data_b64.into(),
            timestamp_ms: Some(frame_id.saturating_mul(100)),
        };
        let _ = tx.send(frame);
        Ok(frame_id)
    }

    /// Returns a snapshot of all pointer input events dispatched to this mock driver.
    pub async fn recorded_pointer_events(&self) -> Vec<PointerInputEvent> {
        self.state.lock().await.pointer_events.clone()
    }

    /// Returns a snapshot of all keyboard input events dispatched to this mock driver.
    pub async fn recorded_key_events(&self) -> Vec<KeyInputEvent> {
        self.state.lock().await.key_events.clone()
    }

    /// Returns a snapshot of all JavaScript expressions evaluated via [`ActKind::Eval`].
    pub async fn recorded_evals(&self) -> Vec<String> {
        self.state.lock().await.eval_expressions.clone()
    }

    /// Returns a snapshot of all element handles clicked via [`ActKind::Click`].
    pub async fn recorded_clicks(&self) -> Vec<String> {
        self.state.lock().await.clicked_handles.clone()
    }

    /// Returns a snapshot of all element handles hovered via [`ActKind::Hover`].
    pub async fn recorded_hovers(&self) -> Vec<String> {
        self.state.lock().await.hovered_handles.clone()
    }

    /// Returns a snapshot of all scroll operations dispatched via [`ActKind::Scroll`].
    pub async fn recorded_scrolls(&self) -> Vec<(Option<String>, i32, i32)> {
        self.state.lock().await.scrolled_events.clone()
    }

    /// Returns a snapshot of all file upload operations dispatched via [`ActKind::Upload`].
    pub async fn recorded_uploads(&self) -> Vec<(String, Vec<String>)> {
        self.state.lock().await.uploaded_files.clone()
    }

    /// Appends a synthetic [`ConsoleEntry`] into the mock DevTools console ring buffer.
    pub async fn push_console_entry(&self, entry: ConsoleEntry) {
        let mut st = self.state.lock().await;
        if st.console_entries.len() >= MAX_DEVTOOLS_LOG_ENTRIES {
            st.console_entries.pop_front();
        }
        st.console_entries.push_back(entry);
        st.total_console_captured = st.total_console_captured.saturating_add(1);
    }

    /// Appends a synthetic [`NetworkEntry`] into the mock DevTools network ring buffer.
    pub async fn push_network_entry(&self, entry: NetworkEntry) {
        let mut st = self.state.lock().await;
        if st.network_entries.len() >= MAX_DEVTOOLS_LOG_ENTRIES {
            st.network_entries.pop_front();
        }
        st.network_entries.push_back(entry);
        st.total_network_captured = st.total_network_captured.saturating_add(1);
    }

    /// Returns `true` if [`BrowserDriver::close`] has been invoked.
    pub async fn is_closed(&self) -> bool {
        self.state.lock().await.closed
    }
}

#[async_trait]
impl BrowserDriver for MockBrowserDriver {
    fn capabilities(&self) -> DriverCapabilities {
        self.capabilities.clone()
    }

    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        Ok(st.apply_navigation(url))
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
        let raw_nodes = st.current_nodes.clone();
        Ok(st.snapshots.capture(hand_id, &url, &title, &raw_nodes, req))
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        let mut applied = 0usize;
        let mut eval_results = Vec::new();

        for action in &req.actions {
            if let ActKind::WaitMs { ms } = action {
                self.state.lock().await.ensure_open()?;
                if *ms > 0 {
                    tokio::time::sleep(Duration::from_millis(*ms)).await;
                }
                applied += 1;
                continue;
            }

            let mut st = self.state.lock().await;
            st.ensure_open()?;
            st.apply_action(hand_id, action, &mut eval_results)?;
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
        let st = self.state.lock().await;
        st.ensure_open()?;
        if !self.capabilities.supports_cookies_storage {
            return Err(SahasraError::ProtocolError(format!(
                "storage export is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        let mut snap = st.storage.clone();
        snap.url.clone_from(&st.current_url);
        Ok(snap)
    }

    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        if !self.capabilities.supports_cookies_storage {
            return Err(SahasraError::ProtocolError(format!(
                "storage import is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        if !snapshot.url.is_empty() && st.current_url != snapshot.url {
            st.apply_navigation(&snapshot.url);
        }
        st.storage = snapshot.clone();
        Ok(())
    }

    async fn start_screencast(
        &self,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        if !self.capabilities.supports_screencast {
            return Err(SahasraError::ProtocolError(format!(
                "screencast is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        let (tx, rx) = broadcast::channel(MOCK_SCREENCAST_CAPACITY);
        st.next_frame_id = st.next_frame_id.saturating_add(1);
        let frame_id = st.next_frame_id;
        let session_id = i64::try_from(frame_id).unwrap_or(i64::MAX);
        let format = if cfg.format.is_empty() {
            "jpeg".to_owned()
        } else {
            cfg.format.clone()
        };
        let initial_frame = ScreencastFrameData {
            frame_id,
            session_id,
            format,
            width: cfg.max_width,
            height: cfg.max_height,
            device_scale: 1.0,
            data_b64: format!("MOCK_FRAME_{frame_id}"),
            timestamp_ms: Some(frame_id.saturating_mul(100)),
        };
        let _ = tx.send(initial_frame);
        st.screencast_tx = Some(tx);
        st.screencast_cfg = Some(cfg);
        Ok(rx)
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.screencast_tx = None;
        st.screencast_cfg = None;
        Ok(())
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "pointer input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        st.pointer_events.push(event);
        Ok(())
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "keyboard input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        st.key_events.push(event);
        Ok(())
    }

    async fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        let (format, mime_type) = normalize_screenshot_format(&req.format)?;
        let data_b64 = match format {
            "jpeg" => MOCK_JPEG_1X1_B64,
            "webp" => MOCK_WEBP_1X1_B64,
            _ => MOCK_PNG_1X1_B64,
        };
        let bytes = decode_base64(data_b64).unwrap_or_default();
        let (width, height) = parse_image_dimensions(format, &bytes).unwrap_or((1, 1));
        Ok(ScreenshotResponse {
            hand_id: hand_id.clone(),
            format: format.to_owned(),
            mime_type: mime_type.to_owned(),
            width,
            height,
            byte_len: bytes.len(),
            data_b64: data_b64.to_owned(),
        })
    }

    async fn console_logs(
        &self,
        hand_id: &HandId,
        query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        let mut st = self.state.lock().await;
        st.ensure_open()?;
        let entries = filter_console_entries(&st.console_entries, query);
        let total_captured = st.total_console_captured;
        if query.clear {
            st.console_entries.clear();
            st.total_console_captured = 0;
        }
        Ok(ConsoleLogResponse {
            hand_id: hand_id.clone(),
            entries,
            total_captured,
        })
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

    async fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        let st = self.state.lock().await;
        st.ensure_open()?;
        validate_pdf_request(req)?;
        let bytes = decode_base64(MOCK_PDF_B64).unwrap_or_default();
        Ok(PdfExportResponse {
            hand_id: hand_id.clone(),
            mime_type: "application/pdf".to_owned(),
            byte_len: bytes.len(),
            data_b64: MOCK_PDF_B64.to_owned(),
        })
    }

    async fn close(&self) -> SahasraResult<()> {
        let mut st = self.state.lock().await;
        st.closed = true;
        st.screencast_tx = None;
        st.screencast_cfg = None;
        Ok(())
    }
}

fn mock_selector_matches_nodes(nodes: &[RawAxNode], selector: &str) -> bool {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return false;
    }
    let token = trimmed.trim_start_matches(['#', '.']).to_ascii_lowercase();
    if token.is_empty() {
        return false;
    }
    nodes.iter().any(|node| {
        if node.hidden || node.ignored {
            return false;
        }
        let role_lower = node.role.to_ascii_lowercase();
        let role_matches = role_lower == token
            || matches!(
                (token.as_str(), role_lower.as_str()),
                ("a", "link")
                    | ("select", "combobox" | "select")
                    | ("input", "textbox" | "searchbox" | "checkbox" | "radio")
                    | ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", "heading")
                    | ("p", "paragraph")
                    | ("textarea", "textbox" | "textarea")
            );
        role_matches || node.name.to_ascii_lowercase().contains(&token)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;

    use sahasra_core::{BrowserEngine, SnapshotMode};

    use super::*;
    use crate::axtree::STALE_ELEMENT_REF_CODE;
    use crate::driver::{CookieRecord, MouseButton};

    fn checkout_page_fixture() -> MockPage {
        MockPage::new(
            "https://shop.example.com/checkout",
            "Checkout",
            vec![
                RawAxNode {
                    role: "heading".to_owned(),
                    name: "Order Summary".to_owned(),
                    backend_dom_node_id: Some(1),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "textbox".to_owned(),
                    name: "Promo code".to_owned(),
                    value: Some(String::new()),
                    focusable: true,
                    backend_dom_node_id: Some(2),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "button".to_owned(),
                    name: "Apply".to_owned(),
                    focusable: true,
                    backend_dom_node_id: Some(3),
                    ..RawAxNode::default()
                },
            ],
        )
    }

    #[tokio::test]
    async fn mock_driver_navigate_snapshot_diff_and_act_batch() {
        let driver = MockBrowserDriver::new().with_page(checkout_page_fixture());
        let hand = HandId::new("h1");

        let nav = driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();
        assert_eq!(nav.url, "https://shop.example.com/checkout");
        assert_eq!(nav.title, "Checkout");
        assert_eq!(driver.current_url().await.unwrap(), nav.url);
        assert_eq!(driver.title().await.unwrap(), "Checkout");

        let full = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(full.rev, 1);
        assert_eq!(full.nodes.len(), 3);
        assert_eq!(full.nodes[1].handle, "@h1:e2");
        assert_eq!(full.nodes[2].handle, "@h1:e3");

        let no_change = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: Some(1),
                    ..SnapshotRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(!no_change.changed);
        assert!(no_change.text.is_empty());

        let act_resp = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Type {
                            handle: "@h1:e2".to_owned(),
                            text: "SAVE10".to_owned(),
                            submit: true,
                        },
                        ActKind::Click {
                            handle: "@h1:e3".to_owned(),
                        },
                        ActKind::WaitMs { ms: 5 },
                        ActKind::Eval {
                            expression: "document.title".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap();
        assert_eq!(act_resp.applied, 4);
        assert_eq!(act_resp.snapshot_rev, 1);
        assert_eq!(
            act_resp.eval_results,
            vec![serde_json::json!({ "mock_eval": "document.title" })]
        );
        assert_eq!(driver.recorded_clicks().await, vec!["@h1:e3"]);
        assert_eq!(driver.recorded_evals().await, vec!["document.title"]);

        let diff = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: Some(1),
                    ..SnapshotRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(diff.changed);
        assert_eq!(diff.rev, 2);
        assert!(
            diff.text
                .contains("~ @h1:e2 textbox \"Promo code\" value=\"SAVE10\"")
        );

        let err_batch = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Key {
                            key: "Tab".to_owned(),
                        },
                        ActKind::Eval {
                            expression: "throw new Error('fail')".to_owned(),
                        },
                        ActKind::Click {
                            handle: "@h1:e3".to_owned(),
                        },
                    ],
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err_batch, SahasraError::ProtocolError(_)));
        assert_eq!(driver.recorded_clicks().await.len(), 1);
    }

    #[tokio::test]
    async fn mock_driver_storage_screencast_takeover_stale_ref_and_close() {
        let driver = MockBrowserDriver::new().with_page(checkout_page_fixture());
        let hand = HandId::new("h1");
        driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();
        let _ = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();

        let mut ls = BTreeMap::new();
        ls.insert("promo".to_owned(), "SAVE10".to_owned());
        let storage_in = StorageSnapshot {
            url: "https://shop.example.com/checkout".to_owned(),
            cookies: vec![CookieRecord {
                name: "sid".to_owned(),
                value: "xyz".to_owned(),
                domain: "shop.example.com".to_owned(),
                path: "/".to_owned(),
                secure: true,
                http_only: true,
                same_site: Some("Strict".to_owned()),
                expires: None,
            }],
            local_storage: ls,
        };
        driver.import_storage(&storage_in).await.unwrap();
        assert_eq!(driver.export_storage().await.unwrap(), storage_in);

        let mut rx = driver
            .start_screencast(ScreencastConfig::focus_preset())
            .await
            .unwrap();
        let initial_frame = rx.recv().await.unwrap();
        assert_eq!(initial_frame.frame_id, 1);
        assert_eq!(initial_frame.width, 1280);

        let second_id = driver.emit_screencast_frame("CUSTOM_B64").await.unwrap();
        assert_eq!(second_id, 2);
        let second_frame = rx.recv().await.unwrap();
        assert_eq!(second_frame.data_b64, "CUSTOM_B64");
        driver.stop_screencast().await.unwrap();

        driver
            .dispatch_pointer_input(PointerInputEvent::down(50.0, 60.0, MouseButton::Left))
            .await
            .unwrap();
        driver
            .dispatch_key_input(KeyInputEvent::key_down("Escape"))
            .await
            .unwrap();
        assert_eq!(driver.recorded_pointer_events().await.len(), 1);
        assert!(
            driver
                .recorded_key_events()
                .await
                .iter()
                .any(|k| k.key == "Escape")
        );

        driver.navigate("https://example.org/next").await.unwrap();
        let stale = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: "@h1:e3".to_owned(),
                    }],
                },
            )
            .await
            .unwrap_err();
        assert!(stale.to_string().contains(STALE_ELEMENT_REF_CODE));

        driver.close().await.unwrap();
        assert!(driver.is_closed().await);
        assert!(driver.navigate("https://example.com").await.is_err());
    }

    #[tokio::test]
    async fn eco_capability_mock_rejects_screencast_and_input_dispatch() {
        let driver = MockBrowserDriver::with_capabilities(DriverCapabilities::for_engine(
            BrowserEngine::Lightpanda,
        ));
        assert!(!driver.capabilities().supports_screencast);
        assert!(!driver.capabilities().supports_zero_restart_takeover);

        assert!(
            driver
                .start_screencast(ScreencastConfig::default())
                .await
                .is_err()
        );
        assert!(
            driver
                .dispatch_pointer_input(PointerInputEvent::move_to(10.0, 20.0))
                .await
                .is_err()
        );
        assert!(
            driver
                .dispatch_key_input(KeyInputEvent::key_down("a"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn mock_driver_synthesizes_unregistered_pages_and_supports_dynamic_updates() {
        let driver = MockBrowserDriver::new();
        let hand = HandId::new("h2");

        // Unregistered URL produces a deterministic page with heading + link.
        let nav = driver.navigate("https://docs.rs/tokio").await.unwrap();
        assert_eq!(nav.http_status, Some(200));
        let snap1 = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(snap1.nodes.len(), 2);
        assert_eq!(snap1.nodes[0].role, "heading");
        assert_eq!(snap1.nodes[1].role, "link");

        // Dynamic DOM update triggers Delta Diff.
        driver
            .set_current_nodes(vec![
                RawAxNode {
                    role: "heading".to_owned(),
                    name: "Tokio Docs".to_owned(),
                    backend_dom_node_id: Some(500),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "button".to_owned(),
                    name: "Copy".to_owned(),
                    focusable: true,
                    backend_dom_node_id: Some(501),
                    ..RawAxNode::default()
                },
            ])
            .await;

        let diff = driver
            .snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Diff,
                    since_rev: Some(1),
                    ..SnapshotRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(diff.changed);
        assert_eq!(diff.removed_handles.len(), 2);
        assert_eq!(diff.nodes.len(), 2);

        // Register a new page and import storage pointing at it -> navigates and keeps storage.
        driver
            .register_page(MockPage::new(
                "https://app.example.com/dashboard",
                "Dashboard",
                vec![RawAxNode {
                    role: "heading".to_owned(),
                    name: "Dashboard".to_owned(),
                    ..RawAxNode::default()
                }],
            ))
            .await;
        let mut ls = BTreeMap::new();
        ls.insert("jwt".to_owned(), "tok".to_owned());
        driver
            .import_storage(&StorageSnapshot {
                url: "https://app.example.com/dashboard".to_owned(),
                cookies: Vec::new(),
                local_storage: ls.clone(),
            })
            .await
            .unwrap();
        assert_eq!(
            driver.current_url().await.unwrap(),
            "https://app.example.com/dashboard"
        );
        assert_eq!(driver.title().await.unwrap(), "Dashboard");
        assert_eq!(driver.export_storage().await.unwrap().local_storage, ls);
    }
}
