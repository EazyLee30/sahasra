//! Thin native Chrome DevTools Protocol (CDP) JSON-RPC 2.0 WebSocket client
//! and [`ChromiumCdpDriver`] implementation of [`BrowserDriver`].

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use futures_util::future::join_all;
use futures_util::{Sink, SinkExt, StreamExt};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActKind, ActRequest, ActResponse, ClickButton, ClickModifier, ConsoleEntry, ConsoleLogResponse,
    ConsoleQuery, HandId, NetworkEntry, NetworkLogResponse, NetworkQuery, PdfExportRequest,
    PdfExportResponse, SahasraError, SahasraResult, ScreenshotRequest, ScreenshotResponse,
    SnapshotRequest, SnapshotResponse, sha256_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OnceCell, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::instrument::WithSubscriber as _;
use tracing::{debug, warn};

use crate::axtree::{
    RawAxNode, ResolvedElement, STALE_ELEMENT_REF_CODE, SnapshotEngine, SnapshotSequence,
    canonical_ax_role, canonical_ax_text, merge_iframe_ax_nodes, parse_cdp_ax_tree,
    parse_cdp_ax_tree_by_dom_ids, parse_cdp_ax_tree_scoped,
};
use crate::browser_dialogs::BrowserDialogs;
use crate::driver::{
    BrowserDriver, CookieRecord, DriverCapabilities, KeyEventKind, KeyInputEvent, META_KEY_MASK,
    MouseButton, NavigationResult, NetworkBodyAccess, PointerEventKind, PointerInputEvent,
    ScreencastConfig, ScreencastFrameData, StorageSnapshot, parse_key_action,
};

mod confirmation;
mod drag;
mod guard;
mod hidden_upload;
mod network_detail;
mod timing;

use confirmation::FillRule;
use network_detail::{NetworkDetailStore, network_buffer_options};

const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(30);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const OUTBOUND_CHANNEL_CAPACITY: usize = 256;
const PIPELINE_CHUNK_SIZE: usize = 64;
const EVENT_BROADCAST_CAPACITY: usize = 256;
const SCREENCAST_BROADCAST_CAPACITY: usize = 32;
pub(crate) const MAX_DEVTOOLS_LOG_ENTRIES: usize = 256;
pub(crate) const MAX_IFRAMES_PER_SNAPSHOT: usize = 16;
const PDF_MIN_SCALE: f64 = 0.1;
const PDF_MAX_SCALE: f64 = 2.0;
pub(crate) const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const MIN_WAIT_TIMEOUT_MS: u64 = 50;
pub(crate) const MAX_WAIT_TIMEOUT_MS: u64 = 30_000;
const URL_AND_TITLE_EXPR: &str = "({u:window.location.href,t:document.title})";
// This cheap hint is not an authorization check. Only a matching document in
// an isolated CDP world may contribute upload-only handles.
const SNAPSHOT_METADATA_EXPR: &str = r"({u:window.location.href,t:document.title,f:(()=>{
  try {
    const inputs = Document.prototype.querySelectorAll.call(document, 'input[type=file i]');
    if (inputs.length > 32) return false;
    for (const input of inputs) {
      const style = getComputedStyle(input);
      if (style.display === 'none' || style.visibility === 'hidden') return true;
    }
  } catch {}
  return false;
})()})";
const IFRAME_LOCAL_ELEMENT_CENTER_JS: &str = r"function(scrollIntoView) {
  if (!this || typeof this.getBoundingClientRect !== 'function') {
    return null;
  }
  if (scrollIntoView && typeof this.scrollIntoView === 'function') {
    try { this.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
  }
  const r = this.getBoundingClientRect();
  if (!r || (r.width === 0 && r.height === 0)) {
    return null;
  }
  return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
}";
const IFRAME_OWNER_CONTENT_ORIGIN_JS: &str = r"function() {
  if (!this || typeof this.getBoundingClientRect !== 'function') {
    return null;
  }
  const r = this.getBoundingClientRect();
  const win = this.ownerDocument && this.ownerDocument.defaultView;
  const cs = win && typeof win.getComputedStyle === 'function'
    ? win.getComputedStyle(this)
    : null;
  const bl = cs ? (parseFloat(cs.borderLeftWidth) || 0) : 0;
  const bt = cs ? (parseFloat(cs.borderTopWidth) || 0) : 0;
  const pl = cs ? (parseFloat(cs.paddingLeft) || 0) : 0;
  const pt = cs ? (parseFloat(cs.paddingTop) || 0) : 0;
  return { x: r.left + bl + pl, y: r.top + bt + pt };
}";
const IFRAME_ELEMENT_CENTER_JS: &str = r"function(scrollIntoView) {
  if (!this || typeof this.getBoundingClientRect !== 'function') {
    return null;
  }
  if (scrollIntoView) {
    let w = this.ownerDocument && this.ownerDocument.defaultView;
    const frames = [];
    let guard = 0;
    while (w && w !== w.parent && guard++ < 16) {
      try {
        if (!w.frameElement) break;
        frames.push(w.frameElement);
        w = w.parent;
      } catch (_) {
        break;
      }
    }
    for (let i = frames.length - 1; i >= 0; i--) {
      if (typeof frames[i].scrollIntoView === 'function') {
        try { frames[i].scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
      }
    }
    if (typeof this.scrollIntoView === 'function') {
      try { this.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
    }
  }
  const r = this.getBoundingClientRect();
  if (!r || (r.width === 0 && r.height === 0)) {
    return null;
  }
  let x = r.left + r.width / 2;
  let y = r.top + r.height / 2;
  let win = this.ownerDocument && this.ownerDocument.defaultView;
  let guard = 0;
  while (win && win !== win.parent && guard++ < 16) {
    let fe = null;
    try { fe = win.frameElement; } catch (_) { return null; }
    if (!fe) return null;
    const fr = fe.getBoundingClientRect();
    const cs = win.parent && typeof win.parent.getComputedStyle === 'function'
      ? win.parent.getComputedStyle(fe)
      : null;
    const bl = cs ? (parseFloat(cs.borderLeftWidth) || 0) : 0;
    const bt = cs ? (parseFloat(cs.borderTopWidth) || 0) : 0;
    const pl = cs ? (parseFloat(cs.paddingLeft) || 0) : 0;
    const pt = cs ? (parseFloat(cs.paddingTop) || 0) : 0;
    x += fr.left + bl + pl;
    y += fr.top + bt + pt;
    win = win.parent;
  }
  if (win && win !== win.parent) {
    return null;
  }
  return { x, y };
}";
pub(crate) const SELECT_OPTION_JS: &str = r#"function(target, requireLayout) {
  const blocked = reason => ({ ok: false, blocked: reason });
  if (!this || String(this.tagName || '').toLowerCase() !== 'select') {
    return blocked('target element is not a <select> control');
  }
  // closest() stops at a shadow root and skips assigned slots. Recheck the
  // composed ancestors at dispatch time, even for a previously enabled menu.
  const disabled = el => {
    if (el.disabled || el.matches?.(':disabled')) return true;
    for (let node = el; node; node = node.assignedSlot || node.parentElement || node.getRootNode?.().host) {
      if (node === this && el !== this) break; // Already checked the menu.
      if (node.matches?.('[inert], [aria-disabled="true" i], optgroup[disabled]')) return true;
    }
    return false;
  };
  if (this.isConnected === false) return blocked('STALE_ELEMENT_REF: detached select');
  if (disabled(this)) return blocked('select is disabled or inert');
  if (this.matches?.('[aria-readonly="true" i]')) return blocked('select is read-only');
  if (requireLayout && (!this.getClientRects().length ||
      this.ownerDocument.defaultView.getComputedStyle(this).visibility !== 'visible'))
    return blocked('select is not visible');

  const text = String(target);
  const trimmed = text.trim();
  const lower = trimmed.toLowerCase();
  const label = opt => (opt.label || opt.textContent || '').trim();
  const options = Array.from(this.options || []);
  const match = opts => opts.find(opt => opt.value === text)
    || opts.find(opt => label(opt) === trimmed)
    || opts.find(opt => String(opt.value || '').trim().toLowerCase() === lower
      || label(opt).toLowerCase() === lower);
  const matched = match(options.filter(opt => !disabled(opt)));
  if (!matched) {
    if (match(options)) return blocked('matching option is disabled or inert');
    return blocked('no <option> matched "' + text + '" among ' + options.length + ' options');
  }

  // Selecting by value can activate an earlier, disabled duplicate.
  this.selectedIndex = options.indexOf(matched);
  if (!matched.selected)
    return { ok: false, error: 'failed to select the matched option' };
  this.dispatchEvent(new Event('input', { bubbles: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
  return { ok: true, value: this.value };
}"#;

// The same probe runs before DOM.focus and again before dispatch because
// focusing a field can redirect focus or change the field's editability.
const TYPE_TARGET_JS: &str = r#"async function(typeCheck, replacementLength) {
    if (typeCheck !== "editable") await Promise.resolve();
    if (!this.isConnected) return {detached: true};
    if (typeCheck !== "frame" && typeCheck !== "focus") {
        const editor = this.localName === "input"
            ? ["text", "search", "tel", "url", "password", "email", "number"].includes(this.type)
            : this.localName === "textarea" ||
              (this.isContentEditable && this.localName !== "button" && this.localName !== "select");
        if (!editor) return {blocked: "expected an editable text input, textarea or contenteditable element"};
        if (this.matches(":disabled")) return {blocked: "target is disabled"};
        for (let el = this; el; el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
            if (el.matches('[inert], [aria-disabled="true" i]'))
                return {blocked: "target is disabled or inert"};
        }
        if (this.readOnly || this.matches('[aria-readonly="true" i]'))
            return {blocked: "target is read-only"};
        // Selection handlers may queue further microtasks after the edit
        // preparation probe. Recheck at the last native input boundary.
        if (replacementLength != null && this.type !== "number" &&
            this.maxLength >= 0 && replacementLength > this.maxLength)
            return {blocked: "replacement text exceeds maxlength"};
        const doc = this.ownerDocument;
        if (!this.getClientRects().length || doc.defaultView.getComputedStyle(this).visibility !== "visible")
            return {blocked: "target is not visible"};
    }
    if (typeCheck !== "editable") {
        for (let el = this; el;) {
            const root = el.getRootNode();
            if (root.activeElement !== el)
                return {blocked: "target did not retain keyboard focus"};
            el = root.host;
        }
    }
    return {ready: true};
}"#;

// Prepare or inspect the resolved DOM object. CDP input performs the edits so
// Chromium and page listeners see native events.
const FORM_ACTION_JS: &str = r#"function(action, arg) {
    const fail = error => ({error});
    const blocked = reason => ({blocked: reason});
    if (!this.isConnected || this.nodeType !== 1)
        return blocked("STALE_ELEMENT_REF: target is not a connected element");
    const doc = this.ownerDocument;
    const root = this.getRootNode();
    const editable = this.isContentEditable && !this.parentElement?.isContentEditable;
    const emptyEditable = () => !this.firstChild ||
        (this.childNodes.length === 1 && this.firstChild.nodeName === "BR");
    const value = () => editable ? (emptyEditable() ? "" : this.innerText) : this.value;
    if (action === "checked") return {value: this.checked};

    // Map the viewport through the frame's content box. A bounding rectangle
    // only encodes the transform reliably when both axes retain their direction.
    const mapFramePoint = ({ x, y }, toParent) => {
        const unresolved = () => blocked("cannot resolve the target frame's pointer geometry");
        if (!["frame", "iframe"].includes(this.localName)) return unresolved();
        const win = doc.defaultView;
        for (let el = this; el; el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
            const style = win.getComputedStyle(el);
            if (el.namespaceURI !== "http://www.w3.org/1999/xhtml" ||
                (style.zoom && !["1", "normal"].includes(style.zoom)) ||
                (style.perspective && style.perspective !== "none") ||
                (style.rotate && style.rotate !== "none") ||
                (style.scale && style.scale !== "none") ||
                (style.translate && style.translate !== "none") ||
                (style.offsetPath && style.offsetPath !== "none")) return unresolved();
            if (style.transform !== "none") {
                const matrix = new win.DOMMatrixReadOnly(style.transform);
                if (!matrix.is2D || matrix.b !== 0 || matrix.c !== 0 ||
                    !(matrix.a > 0 && matrix.d > 0)) return unresolved();
            }
        }
        const css = win.getComputedStyle(this);
        const rect = this.getBoundingClientRect();
        const left = parseFloat(css.borderLeftWidth) + parseFloat(css.paddingLeft);
        const right = parseFloat(css.borderRightWidth) + parseFloat(css.paddingRight);
        const top = parseFloat(css.borderTopWidth) + parseFloat(css.paddingTop);
        const bottom = parseFloat(css.borderBottomWidth) + parseFloat(css.paddingBottom);
        if (!css.width.endsWith("px") || !css.height.endsWith("px")) return unresolved();
        const borderBox = css.boxSizing === "border-box";
        const width = parseFloat(css.width) - (borderBox ? left + right : 0);
        const height = parseFloat(css.height) - (borderBox ? top + bottom : 0);
        const sx = rect.width / (width + left + right);
        const sy = rect.height / (height + top + bottom);
        if (![sx, sy, width, height].every(v => Number.isFinite(v) && v > 0))
            return unresolved();

        const cx = toParent ? x : (x - rect.left) / sx - left;
        const cy = toParent ? y : (y - rect.top) / sy - top;
        if (!(cx >= 0 && cx < width && cy >= 0 && cy < height))
            return blocked("pointer falls outside the target frame's content box");
        return {value: toParent ? [
            rect.left + sx * (cx + left), rect.top + sy * (cy + top)
        ] : [cx, cy]};
    };
    if (action === "frame_map") return mapFramePoint(arg, true);
    const pointerCheck = action === "pointer" || action === "frame_point";
    const allowDisabled = pointerCheck && arg.allowDisabled;
    if (!allowDisabled && this.matches(":disabled")) return blocked("target is disabled");
    for (let el = this; el; el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
        if (el.matches("[inert]") || (!allowDisabled && el.matches('button:disabled, [aria-disabled="true" i]')))
            return blocked("target is disabled or inert");
    }
    if (!this.getClientRects().length || doc.defaultView.getComputedStyle(this).visibility !== "visible")
        return blocked("target is not visible");

    if (action === "check" || action === "uncheck") {
        if (this.localName !== "input" ||
            (this.type !== "checkbox" && !(action === "check" && this.type === "radio")))
            return fail(action === "check" ? "expected a native checkbox or radio button" : "expected a native checkbox");
        return {value: this.checked};
    }
    if (pointerCheck) {
        const { x, y } = arg;
        let hit = doc.elementFromPoint(x, y);
        while (hit) {
            const shadow = hit.shadowRoot || (root.host === hit ? root : null);
            const inner = shadow?.elementFromPoint(x, y);
            if (!inner || inner === hit) break;
            hit = inner;
        }
        if (action === "frame_point") {
            if (hit !== this || !["frame", "iframe"].includes(this.localName))
                return blocked("target frame does not receive pointer events at the element's center");
            return mapFramePoint(arg, false);
        }
        for (let el = hit; el; el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
            if (el === this) return {value: true};
        }
        return blocked("target does not receive pointer events at its center");
    }

    const overLimit = () => !editable && this.type !== "number" &&
        this.maxLength >= 0 && arg.text.length > this.maxLength;
    if (action === "edit" || action === "activated_edit") {
        const singleLine = this.localName === "input" &&
            ["text", "search", "tel", "url", "password", "email", "number"].includes(this.type);
        if (!editable && !singleLine && this.localName !== "textarea")
            return fail("expected a text input, textarea or contenteditable host");
        if (this.readOnly || this.matches('[aria-readonly="true" i]'))
            return blocked("target is read-only");
        if (arg.digits && !(singleLine && ["text", "tel", "search"].includes(this.type)))
            return blocked("digit normalization requires a text, tel or search input");
        if (singleLine && arg.text.includes("\n"))
            return fail("single-line text inputs cannot contain line breaks");
        // HTML measures maxlength in UTF-16 code units, as does JS .length.
        // Reject before focus/selection can replace the previous value.
        if (overLimit()) return action === "edit"
            ? {tooLong: true} : blocked("replacement text exceeds maxlength");
        // Avoid blurring another page for a disabled or read-only target.
        if (action === "edit" && !doc.hasFocus()) return {value: "activate"};
    }
    this.focus();
    if (!this.isConnected || root.activeElement !== this)
        return blocked("target did not receive focus");
    if (action === "focus") return {value: false};
    // A focus listener can update the input constraints.
    if (overLimit()) return blocked("replacement text exceeds maxlength");
    if (editable ? arg.text === "" && emptyEditable() : value() === arg.text)
        return {value: false};

    if (editable) {
        const range = doc.createRange();
        range.selectNodeContents(this);
        const selection = root.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
    } else {
        this.select();
    }
    // Focus/selection listeners can also change maxlength in a microtask.
    return Promise.resolve().then(() => {
        if (!this.isConnected || root.activeElement !== this)
            return blocked("target lost focus during selection");
        if (overLimit()) return blocked("replacement text exceeds maxlength");
        return {value: true};
    });
}"#;

enum FormAction<'a> {
    Fill(&'a str, FillRule),
    Clear,
    SetChecked(bool),
    Focus,
    DoubleClick,
}

impl FormAction<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Fill(_, _) => "fill",
            Self::Clear => "clear",
            Self::SetChecked(true) => "check",
            Self::SetChecked(false) => "uncheck",
            Self::Focus => "focus",
            Self::DoubleClick => "double_click",
        }
    }
}

struct FormActionTarget {
    backend_id: i64,
    session_id: Option<String>,
    remote_object: String,
}

/// Unsolicited CDP protocol event broadcast by [`CdpClient`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdpEvent {
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

type PendingResponse = (
    oneshot::Sender<SahasraResult<Value>>,
    Option<Box<timing::Timer>>,
);
type PendingMap = HashMap<u64, PendingResponse>;
type DevToolsSinkSlot = Arc<StdMutex<Option<Arc<StdMutex<DevToolsLogStore>>>>>;

/// Unregister responses even when a caller stops waiting because a dialog opened.
struct PendingCalls<'a> {
    pending: &'a StdMutex<PendingMap>,
    ids: &'a [u64],
}

impl Drop for PendingCalls<'_> {
    fn drop(&mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        // A cancelled call may still own a diagnostic timer. Keep stderr I/O
        // outside the shared pending-map lock. Completed calls allocate nothing.
        let cancelled: Vec<_> = self
            .ids
            .iter()
            .filter_map(|id| pending.remove(id))
            .collect();
        drop(pending);
        drop(cancelled);
    }
}

#[derive(Default)]
struct DevToolsLogStore {
    console: VecDeque<ConsoleEntry>,
    total_console_captured: usize,
    network: VecDeque<NetworkEntry>,
    total_network_captured: usize,
    network_detail: NetworkDetailStore,
    pending_network_starts: HashMap<String, (Option<f64>, Instant)>,
    hidden_download_urls: VecDeque<[u8; 32]>,
    hidden_download_requests: VecDeque<String>,
}

impl DevToolsLogStore {
    fn hide_download_url(&mut self, url: &str) {
        let digest = sha256_bytes(url.as_bytes());
        self.hidden_download_urls.retain(|value| *value != digest);
        if self.hidden_download_urls.len() >= 32 {
            self.hidden_download_urls.pop_front();
        }
        self.hidden_download_urls.push_back(digest);
        self.network.retain(|entry| entry.url != url);
    }

    fn is_hidden_download_event(&mut self, params: &Value) -> bool {
        let Some(id) = params["requestId"].as_str() else {
            return false;
        };
        if self
            .hidden_download_requests
            .iter()
            .any(|known| known == id)
        {
            return true;
        }
        if self.hidden_download_urls.is_empty()
            || ![
                &params["request"],
                &params["response"],
                &params["redirectResponse"],
            ]
            .into_iter()
            .filter_map(|payload| payload["url"].as_str())
            .any(|url| {
                self.hidden_download_urls
                    .contains(&sha256_bytes(url.as_bytes()))
            })
        {
            return false;
        }
        if self.hidden_download_requests.len() >= MAX_DEVTOOLS_LOG_ENTRIES {
            self.hidden_download_requests.pop_front();
        }
        self.hidden_download_requests.push_back(id.to_owned());
        self.network.retain(|entry| entry.request_id != id);
        self.pending_network_starts.remove(id);
        true
    }

    fn record_event(&mut self, method: &str, params: &Value, is_root_target: bool) {
        match method {
            "Runtime.consoleAPICalled" => self.record_console_api(params),
            "Runtime.exceptionThrown" => self.record_exception_thrown(params),
            "Network.requestWillBeSent" => self.record_request_will_be_sent(params, is_root_target),
            "Network.responseReceived" => self.record_response_received(params),
            "Network.loadingFailed" => self.record_loading_failed(params),
            "Network.loadingFinished" => self.record_loading_finished(params),
            _ => {}
        }
        if is_root_target && method != "Network.requestWillBeSent" {
            self.network_detail.update(method, params);
        }
    }

    fn push_console(&mut self, entry: ConsoleEntry) {
        if self.console.len() >= MAX_DEVTOOLS_LOG_ENTRIES {
            self.console.pop_front();
        }
        self.console.push_back(entry);
        self.total_console_captured = self.total_console_captured.saturating_add(1);
    }

    fn push_network(&mut self, entry: NetworkEntry) {
        if self.network.len() >= MAX_DEVTOOLS_LOG_ENTRIES
            && let Some(evicted) = self.network.pop_front()
            && !self
                .network
                .iter()
                .any(|item| item.request_id == evicted.request_id)
        {
            self.pending_network_starts.remove(&evicted.request_id);
        }
        self.network.push_back(entry);
        self.total_network_captured = self.total_network_captured.saturating_add(1);
    }

    fn record_console_api(&mut self, params: &Value) {
        let raw_type = params
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("log")
            .trim()
            .to_ascii_lowercase();
        let level = if raw_type == "warning" {
            "warn".to_owned()
        } else if raw_type.is_empty() {
            "log".to_owned()
        } else {
            raw_type
        };

        let text = params
            .get("args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .map(format_cdp_remote_object)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();

        let timestamp_ms = extract_runtime_timestamp_ms(params.get("timestamp"));
        let (url, line) = extract_first_stack_frame(params.get("stackTrace"));

        self.push_console(ConsoleEntry {
            level,
            text,
            timestamp_ms,
            url,
            line,
        });
    }

    fn record_exception_thrown(&mut self, params: &Value) {
        let details = params.get("exceptionDetails");
        let text = details
            .and_then(|d| d.get("exception"))
            .and_then(|exc| {
                exc.get("description")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        exc.get("value")
                            .filter(|v| !v.is_null())
                            .map(|_| format_cdp_remote_object(exc))
                            .filter(|s| !s.is_empty())
                    })
            })
            .or_else(|| {
                details
                    .and_then(|d| d.get("text"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| "Uncaught exception".to_owned());

        let (frame_url, frame_line) =
            extract_first_stack_frame(details.and_then(|d| d.get("stackTrace")));
        let url = details
            .and_then(|d| d.get("url"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(frame_url);
        let line = details
            .and_then(|d| d.get("lineNumber"))
            .and_then(Value::as_i64)
            .and_then(|n| u32::try_from(n).ok())
            .or(frame_line);
        let timestamp_ms = extract_runtime_timestamp_ms(params.get("timestamp"));

        self.push_console(ConsoleEntry {
            level: "exception".to_owned(),
            text,
            timestamp_ms,
            url,
            line,
        });
    }

    fn record_request_will_be_sent(&mut self, params: &Value, is_root_target: bool) {
        let Some(request_id) = params
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let monotonic_secs = params.get("timestamp").and_then(Value::as_f64);
        if let Some(redirect) = params.get("redirectResponse").filter(|v| v.is_object()) {
            let duration_ms = compute_network_duration_ms(
                self.pending_network_starts.get(request_id),
                monotonic_secs,
            );
            if let Some(prev) = self
                .network
                .iter_mut()
                .rev()
                .find(|entry| entry.request_id == request_id)
            {
                if let Some(status) = redirect
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                {
                    prev.status = Some(status);
                }
                if let Some(mime) = redirect
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    prev.mime_type = Some(mime.to_owned());
                }
                if prev.duration_ms.is_none() {
                    prev.duration_ms = duration_ms;
                }
            }
        }

        let req = params.get("request");
        let method = req
            .and_then(|r| r.get("method"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("GET")
            .to_owned();
        let url = req
            .and_then(|r| r.get("url"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let resource_type = params
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let timestamp_ms = params
            .get("wallTime")
            .and_then(Value::as_f64)
            .and_then(f64_seconds_to_ms)
            .unwrap_or_else(now_epoch_ms);

        self.pending_network_starts
            .insert(request_id.to_owned(), (monotonic_secs, Instant::now()));
        self.push_network(NetworkEntry {
            request_id: request_id.to_owned(),
            method,
            url,
            status: None,
            mime_type: None,
            resource_type,
            duration_ms: None,
            failed: false,
            error_text: None,
            timestamp_ms,
        });
        if is_root_target && let Some(entry) = self.network.back() {
            self.network_detail.request(params, entry);
        }
    }

    fn record_response_received(&mut self, params: &Value) {
        let Some(request_id) = params
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let response = params.get("response");
        let status = response
            .and_then(|r| r.get("status"))
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok());
        let mime_type = response
            .and_then(|r| r.get("mimeType"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let resource_type = params
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let duration_ms = compute_network_duration_ms(
            self.pending_network_starts.get(request_id),
            params.get("timestamp").and_then(Value::as_f64),
        );

        if let Some(entry) = self
            .network
            .iter_mut()
            .rev()
            .find(|item| item.request_id == request_id)
        {
            if status.is_some() {
                entry.status = status;
            }
            if mime_type.is_some() {
                entry.mime_type = mime_type;
            }
            if entry.resource_type.is_none() {
                entry.resource_type = resource_type;
            }
            if duration_ms.is_some() {
                entry.duration_ms = duration_ms;
            }
        } else {
            let url = response
                .and_then(|r| r.get("url"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.push_network(NetworkEntry {
                request_id: request_id.to_owned(),
                method: "GET".to_owned(),
                url,
                status,
                mime_type,
                resource_type,
                duration_ms,
                failed: false,
                error_text: None,
                timestamp_ms: now_epoch_ms(),
            });
        }
    }

    fn record_loading_failed(&mut self, params: &Value) {
        let Some(request_id) = params
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let error_text = params
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                (params.get("canceled").and_then(Value::as_bool) == Some(true))
                    .then(|| "canceled".to_owned())
            });
        let start = self.pending_network_starts.remove(request_id);
        let duration_ms = compute_network_duration_ms(
            start.as_ref(),
            params.get("timestamp").and_then(Value::as_f64),
        );

        if let Some(entry) = self
            .network
            .iter_mut()
            .rev()
            .find(|item| item.request_id == request_id)
        {
            entry.failed = true;
            if error_text.is_some() {
                entry.error_text = error_text;
            }
            if entry.duration_ms.is_none() {
                entry.duration_ms = duration_ms;
            }
        } else {
            self.push_network(NetworkEntry {
                request_id: request_id.to_owned(),
                method: "GET".to_owned(),
                url: String::new(),
                status: None,
                mime_type: None,
                resource_type: params
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                duration_ms,
                failed: true,
                error_text,
                timestamp_ms: now_epoch_ms(),
            });
        }
    }

    fn record_loading_finished(&mut self, params: &Value) {
        let Some(request_id) = params
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let start = self.pending_network_starts.remove(request_id);
        let duration_ms = compute_network_duration_ms(
            start.as_ref(),
            params.get("timestamp").and_then(Value::as_f64),
        );
        if let Some(entry) = self
            .network
            .iter_mut()
            .rev()
            .find(|item| item.request_id == request_id)
            && entry.duration_ms.is_none()
        {
            entry.duration_ms = duration_ms;
        }
    }

    fn query_console(&mut self, hand_id: &HandId, query: &ConsoleQuery) -> ConsoleLogResponse {
        let entries = filter_console_entries(&self.console, query);
        let total_captured = self.total_console_captured;
        if query.clear {
            self.console.clear();
            self.total_console_captured = 0;
        }
        ConsoleLogResponse {
            hand_id: hand_id.clone(),
            entries,
            total_captured,
        }
    }

    fn query_network(&mut self, hand_id: &HandId, query: &NetworkQuery) -> NetworkLogResponse {
        let entries = filter_network_entries(&self.network, query);
        let total_captured = self.total_network_captured;
        if query.clear {
            self.network.clear();
            self.pending_network_starts.clear();
            self.network_detail.clear();
            self.total_network_captured = 0;
        }
        NetworkLogResponse {
            hand_id: hand_id.clone(),
            entries,
            total_captured,
        }
    }
}

/// Concurrent JSON-RPC 2.0 WebSocket client for Chrome DevTools Protocol endpoints.
pub struct CdpClient {
    ws_url: String,
    default_timeout: Duration,
    next_id: AtomicU64,
    outbound_tx: mpsc::Sender<String>,
    pending: Arc<StdMutex<PendingMap>>,
    events_tx: broadcast::Sender<CdpEvent>,
    devtools_sink: DevToolsSinkSlot,
    pub(crate) dialogs: Arc<BrowserDialogs>,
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
        self.detach_devtools_store();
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
        let (ws_stream, _) = tokio_tungstenite::connect_async_with_config(&ws_url, None, true)
            .await
            .map_err(|err| {
                SahasraError::ProtocolError(format!("failed to connect CDP `{ws_url}`: {err}"))
            })?;

        let (outbound_tx, outbound_rx) = mpsc::channel::<String>(OUTBOUND_CHANNEL_CAPACITY);
        let pending = Arc::new(StdMutex::new(HashMap::new()));
        let (events_tx, _) = broadcast::channel::<CdpEvent>(EVENT_BROADCAST_CAPACITY);
        let devtools_sink: DevToolsSinkSlot = Arc::new(StdMutex::new(None));
        let dialogs = Arc::new(BrowserDialogs::default());
        let closed = Arc::new(AtomicBool::new(false));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let io_handle = tokio::spawn(run_cdp_io_loop(
            ws_stream,
            outbound_rx,
            Arc::clone(&pending),
            events_tx.clone(),
            Arc::clone(&devtools_sink),
            Arc::clone(&dialogs),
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
            devtools_sink,
            dialogs,
            closed,
            shutdown_tx,
            io_handle: Mutex::new(Some(io_handle)),
        })
    }

    fn attach_devtools_store(&self, store: Arc<StdMutex<DevToolsLogStore>>) {
        if let Ok(mut guard) = self.devtools_sink.lock() {
            *guard = Some(store);
        }
    }

    fn detach_devtools_store(&self) {
        if let Ok(mut guard) = self.devtools_sink.lock() {
            *guard = None;
        }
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

    /// Sends a CDP JSON-RPC 2.0 request on the default session or an attached flattened
    /// child target `session_id` and awaits its correlated response.
    pub async fn call_in_session(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> SahasraResult<Value> {
        self.call_in_session_with_timeout(session_id, method, params, self.default_timeout)
            .await
    }

    /// Sends a CDP JSON-RPC 2.0 request and awaits its correlated response up to `timeout`.
    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> SahasraResult<Value> {
        self.call_in_session_with_timeout(None, method, params, timeout)
            .await
    }

    async fn call_in_session_with_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> SahasraResult<Value> {
        self.while_no_dialog(self.call_uninterrupted(session_id, method, params, timeout))
            .await
    }

    /// Stops waiting for a page operation if a JavaScript dialog needs a response.
    pub async fn while_no_dialog<T>(
        &self,
        operation: impl std::future::Future<Output = SahasraResult<T>>,
    ) -> SahasraResult<T> {
        self.dialogs.interrupt(operation).await
    }

    pub(crate) async fn call_uninterrupted(
        &self,
        session_id: Option<&str>,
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
            let mut guard = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if self.is_closed() {
                return Err(SahasraError::ProtocolError(format!(
                    "CDP client closed before dispatching `{method}`"
                )));
            }
            guard.insert(id, (tx, timing::start(method)));
        }
        let _cleanup = PendingCalls {
            pending: &self.pending,
            ids: &[id],
        };

        let mut req_obj = Map::new();
        req_obj.insert("id".to_owned(), json!(id));
        req_obj.insert("method".to_owned(), json!(method));
        req_obj.insert("params".to_owned(), params);
        if let Some(sid) = session_id {
            req_obj.insert("sessionId".to_owned(), json!(sid));
        }

        let payload = serde_json::to_string(&Value::Object(req_obj)).map_err(|err| {
            SahasraError::ProtocolError(format!("failed to serialize CDP call `{method}`: {err}"))
        })?;

        if let Err(err) = self.outbound_tx.send(payload).await {
            return Err(SahasraError::ProtocolError(format!(
                "CDP transport closed while sending `{method}`: {err}"
            )));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(SahasraError::ProtocolError(format!(
                "CDP response channel dropped for `{method}`"
            ))),
            Err(_) => Err(SahasraError::ProtocolError(format!(
                "CDP method `{method}` timed out after {}ms",
                timeout.as_millis()
            ))),
        }
    }

    /// Sends a sequence of CDP JSON-RPC 2.0 requests in strict FIFO wire order
    /// without waiting for intermediate round-trips, then awaits all responses.
    ///
    /// Large sequences are chunked to stay well below [`OUTBOUND_CHANNEL_CAPACITY`]
    /// so outbound backpressure cannot deadlock with inbound response reading.
    async fn call_pipelined(&self, calls: &[(&str, Value)]) -> SahasraResult<Vec<Value>> {
        self.call_pipelined_with_timeout(calls, self.default_timeout)
            .await
    }

    async fn call_pipelined_with_timeout(
        &self,
        calls: &[(&str, Value)],
        timeout: Duration,
    ) -> SahasraResult<Vec<Value>> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        if self.is_closed() {
            return Err(SahasraError::ProtocolError(format!(
                "CDP client is closed (cannot call `{}`)",
                calls[0].0
            )));
        }

        let mut results = Vec::with_capacity(calls.len());
        for chunk in calls.chunks(PIPELINE_CHUNK_SIZE) {
            self.while_no_dialog(self.send_pipelined_chunk(chunk, timeout, &mut results))
                .await?;
        }
        Ok(results)
    }

    async fn send_pipelined_chunk(
        &self,
        chunk: &[(&str, Value)],
        timeout: Duration,
        results: &mut Vec<Value>,
    ) -> SahasraResult<()> {
        let mut prepared: Vec<(u64, &str, String)> = Vec::with_capacity(chunk.len());
        let mut receivers: Vec<(&str, oneshot::Receiver<SahasraResult<Value>>)> =
            Vec::with_capacity(chunk.len());

        for (method, params) in chunk {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let payload = serde_json::to_string(&json!({
                "id": id,
                "method": method,
                "params": params,
            }))
            .map_err(|err| {
                SahasraError::ProtocolError(format!(
                    "failed to serialize CDP call `{method}`: {err}"
                ))
            })?;
            prepared.push((id, *method, payload));
        }

        let ids: Vec<_> = prepared.iter().map(|(id, _, _)| *id).collect();
        {
            let mut guard = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if self.is_closed() {
                return Err(SahasraError::ProtocolError(format!(
                    "CDP client closed before dispatching `{}`",
                    chunk[0].0
                )));
            }
            for (id, method, _) in &prepared {
                let (tx, rx) = oneshot::channel();
                guard.insert(*id, (tx, timing::start(method)));
                receivers.push((*method, rx));
            }
        }
        let _cleanup = PendingCalls {
            pending: &self.pending,
            ids: &ids,
        };

        for (_, method, payload) in prepared {
            if let Err(err) = self.outbound_tx.send(payload).await {
                return Err(SahasraError::ProtocolError(format!(
                    "CDP transport closed while sending `{method}`: {err}"
                )));
            }
        }

        let deadline = tokio::time::Instant::now() + timeout;
        let mut first_err: Option<SahasraError> = None;
        for (method, rx) in receivers {
            let outcome = match tokio::time::timeout_at(deadline, rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(SahasraError::ProtocolError(format!(
                    "CDP response channel dropped for `{method}`"
                ))),
                Err(_) => {
                    return Err(SahasraError::ProtocolError(format!(
                        "CDP method `{method}` timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
            };
            match outcome {
                Ok(val) => {
                    if first_err.is_none() {
                        results.push(val);
                    }
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Gracefully shuts down the WebSocket transport and fails any in-flight requests.
    pub async fn close(&self) -> SahasraResult<()> {
        self.detach_devtools_store();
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
        self.dialogs.clear();
        fail_all_pending(&self.pending, "CDP client closed");
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_cdp_io_loop(
    ws_stream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    mut outbound_rx: mpsc::Receiver<String>,
    pending: Arc<StdMutex<PendingMap>>,
    events_tx: broadcast::Sender<CdpEvent>,
    devtools_sink: DevToolsSinkSlot,
    dialogs: Arc<BrowserDialogs>,
    closed: Arc<AtomicBool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (mut ws_sink, mut ws_reader) = ws_stream.split();
    let mut exit_reason = "CDP WebSocket connection closed".to_owned();
    // Tungstenite's trace output includes raw incoming messages and response bodies.
    let wire_dispatch = tracing::Dispatch::none();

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
                if let Err(err) = flush_outbound_batch(&mut ws_sink, payload, &mut outbound_rx).await {
                    exit_reason = format!("CDP WebSocket send error: {err}");
                    warn!("{exit_reason}");
                    break;
                }
            }
            incoming = ws_reader.next().with_subscriber(wire_dispatch.clone()) => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_cdp_text_frame(text.as_str(), &pending, &events_tx, &devtools_sink, &dialogs);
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
    dialogs.clear();
    fail_all_pending(&pending, &exit_reason);
}

async fn flush_outbound_batch<S>(
    ws_sink: &mut S,
    first_payload: String,
    outbound_rx: &mut mpsc::Receiver<String>,
) -> Result<(), tokio_tungstenite::tungstenite::Error>
where
    S: Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    ws_sink.feed(Message::Text(first_payload.into())).await?;
    for _ in 0..(PIPELINE_CHUNK_SIZE - 1) {
        match outbound_rx.try_recv() {
            Ok(next_payload) => {
                ws_sink.feed(Message::Text(next_payload.into())).await?;
            }
            Err(_) => break,
        }
    }
    ws_sink.flush().await
}

fn is_devtools_log_method(method: &str) -> bool {
    matches!(
        method,
        "Runtime.consoleAPICalled"
            | "Runtime.exceptionThrown"
            | "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFailed"
            | "Network.loadingFinished"
            | "Network.dataReceived"
    )
}

fn handle_cdp_text_frame(
    text: &str,
    pending: &StdMutex<PendingMap>,
    events_tx: &broadcast::Sender<CdpEvent>,
    devtools_sink: &DevToolsSinkSlot,
    dialogs: &BrowserDialogs,
) {
    let parsed: Value = match serde_json::from_str(text) {
        Ok(val) => val,
        Err(err) => {
            debug!("ignoring malformed CDP JSON frame: {err}");
            return;
        }
    };

    if let Some(id) = parsed.get("id").and_then(Value::as_u64) {
        let sender = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some((tx, _timer)) = sender {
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
        if dialogs.consume(&event) {
            return;
        }
        if is_devtools_log_method(method) || method.starts_with("Network.") {
            let store = devtools_sink.lock().ok().and_then(|g| g.clone());
            if let Some(store) = store
                && let Ok(mut guard) = store.lock()
            {
                // Omit the controlled request and its headers from both DevTools logs and
                // subscriptions, including the script recorder. The download gate uses a
                // separate CDP connection and still receives the exact URL.
                if method.starts_with("Network.") && guard.is_hidden_download_event(&event.params) {
                    return;
                }
                guard.record_event(method, &event.params, event.session_id.is_none());
            }
        }
        let _ = events_tx.send(event);
    }
}

fn fail_all_pending(pending: &StdMutex<PendingMap>, reason: &str) {
    let failed = std::mem::take(&mut *pending.lock().unwrap_or_else(PoisonError::into_inner));
    for (tx, _timer) in failed.into_values() {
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

#[derive(Default)]
enum ScreencastState {
    #[default]
    Idle,
    // A cancelled or interrupted protocol call can have reached Chrome.
    // Disarm that producer before letting another viewer start one.
    NeedsStop,
    Streaming(ScreencastSession),
}

struct ScreencastSession {
    config: ScreencastConfig,
    // Keep the forwarding task as the only owner of the channel. If it
    // exits, receivers must see Closed and switch to the fallback.
    frames: broadcast::WeakSender<ScreencastFrameData>,
    forwarder: JoinHandle<()>,
}

impl Drop for ScreencastSession {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

#[derive(Debug, Clone)]
struct IframeNodeTarget {
    real_backend_node_id: i64,
    frame_id: String,
    cdp_session: Option<String>,
}

/// Production [`BrowserDriver`] backed by a native [`CdpClient`] connection to Chromium
/// (or any standard CDP-compatible browser engine).
pub struct ChromiumCdpDriver {
    client: Arc<CdpClient>,
    capabilities: DriverCapabilities,
    snapshots: Mutex<SnapshotEngine>,
    last_observation: Mutex<Option<guard::Observation>>,
    iframe_backend_frames: Mutex<HashMap<i64, IframeNodeTarget>>,
    handle_documents: Mutex<HashMap<i64, i64>>,
    hidden_uploads: Mutex<HashMap<String, hidden_upload::Binding>>,
    oopif_sessions: Mutex<HashMap<String, String>>,
    oopif_frame_indices: Mutex<HashMap<String, i64>>,
    devtools_logs: Arc<StdMutex<DevToolsLogStore>>,
    last_url: Mutex<String>,
    last_title: Mutex<String>,
    screencast: Mutex<ScreencastState>,
    keyboard_input: Arc<Mutex<()>>,
    browser_is_macos: OnceCell<bool>,
    insert_text_supported: AtomicBool,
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
        self.client.detach_devtools_store();
        // Dropping the session aborts its forwarding task.
        *self.screencast.get_mut() = ScreencastState::Idle;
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
        if capabilities.engine == sahasra_core::BrowserEngine::Chromium {
            client.dialogs.enable();
        }
        let devtools_logs = Arc::new(StdMutex::new(DevToolsLogStore::default()));
        client.attach_devtools_store(Arc::clone(&devtools_logs));
        Self {
            client: Arc::new(client),
            capabilities,
            snapshots: Mutex::new(SnapshotEngine::new()),
            iframe_backend_frames: Mutex::new(HashMap::new()),
            handle_documents: Mutex::new(HashMap::new()),
            last_observation: Mutex::new(None),
            hidden_uploads: Mutex::new(HashMap::new()),
            oopif_sessions: Mutex::new(HashMap::new()),
            oopif_frame_indices: Mutex::new(HashMap::new()),
            devtools_logs,
            last_url: Mutex::new("about:blank".to_owned()),
            last_title: Mutex::new(String::new()),
            screencast: Mutex::new(ScreencastState::Idle),
            keyboard_input: Arc::new(Mutex::new(())),
            browser_is_macos: OnceCell::new(),
            insert_text_supported: AtomicBool::new(true),
            closed: AtomicBool::new(false),
        }
    }

    /// Exposes the underlying [`CdpClient`] for advanced CDP calls or event subscriptions.
    pub fn client(&self) -> &CdpClient {
        &self.client
    }

    /// Excludes an authorized attachment URL and its request events from browser diagnostics.
    pub fn hide_controlled_download_url(&self, url: &str) -> SahasraResult<()> {
        self.devtools_logs
            .lock()
            .map_err(|_| {
                SahasraError::Internal("could not protect download diagnostics".to_owned())
            })?
            .hide_download_url(url);
        Ok(())
    }

    /// Invalidates all cached snapshot handles across tracked hands.
    ///
    /// Call this after out-of-band page transitions (such as `Page.reload` or
    /// `Page.navigateToHistoryEntry`) that bypass [`BrowserDriver::navigate`] so
    /// previously issued `@hN:eM` handles fail with `STALE_ELEMENT_REF` until a
    /// fresh [`BrowserDriver::snapshot`] is captured.
    pub async fn invalidate_snapshots(&self) {
        self.snapshots.lock().await.invalidate_all();
        self.last_observation.lock().await.take();
        self.iframe_backend_frames.lock().await.clear();
        self.handle_documents.lock().await.clear();
        self.hidden_uploads.lock().await.clear();
        self.oopif_sessions.lock().await.clear();
        self.oopif_frame_indices.lock().await.clear();
    }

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
        self.last_observation.lock().await.take();
    }

    /// Continues the Hand's handle and revision sequences on a fresh page driver.
    /// The caller must serialize page operations and retire `previous` after this call.
    pub async fn inherit_snapshot_sequence(&self, previous: &Self) {
        let mut destination = self.snapshots.lock().await;
        let mut snapshots = std::mem::take(&mut *previous.snapshots.lock().await);
        snapshots.invalidate_for_target_change();
        *destination = snapshots;
        self.last_observation.lock().await.take();
    }

    async fn enable_core_domains(&self) {
        let (page, dom, accessibility, runtime, network) = tokio::join!(
            self.client.call("Page.enable", json!({})),
            self.client.call("DOM.enable", json!({})),
            self.client.call("Accessibility.enable", json!({})),
            self.client.call("Runtime.enable", json!({})),
            self.enable_network_capture(),
        );
        for (method, res) in [
            ("Page.enable", page),
            ("DOM.enable", dom),
            ("Accessibility.enable", accessibility),
            ("Runtime.enable", runtime),
            ("Network.enable", network),
        ] {
            if let Err(err) = res {
                debug!("optional CDP domain `{method}` unavailable: {err}");
            }
        }
    }

    async fn enable_network_capture(&self) -> SahasraResult<Value> {
        match self
            .client
            .call("Network.enable", network_buffer_options())
            .await
        {
            Ok(value) => Ok(value),
            Err(_) => self.client.call("Network.enable", json!({})).await,
        }
    }

    /// Read URL and title in one evaluation and refresh both caches.
    /// Return `None` if the endpoint does not return a usable pair.
    pub async fn read_page_metadata(&self) -> SahasraResult<Option<(String, String)>> {
        Ok(self
            .read_metadata(URL_AND_TITLE_EXPR)
            .await?
            .map(|(u, t, _)| (u, t)))
    }

    async fn read_metadata(
        &self,
        expression: &str,
    ) -> SahasraResult<Option<(String, String, bool)>> {
        self.ensure_open()?;
        let value = self.evaluate_js(expression).await?;
        let (Some(url), Some(title)) = (
            value
                .get("u")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty()),
            value.get("t").and_then(Value::as_str),
        ) else {
            return Ok(None);
        };
        url.clone_into(&mut *self.last_url.lock().await);
        title.clone_into(&mut *self.last_title.lock().await);
        Ok(Some((url.to_owned(), title.to_owned(), value["f"] == true)))
    }

    async fn fetch_url_and_title(&self) -> (String, String) {
        let (url, title, _) = self.fetch_metadata(URL_AND_TITLE_EXPR).await;
        (url, title)
    }

    async fn fetch_metadata(&self, expression: &str) -> (String, String, bool) {
        match self.read_metadata(expression).await {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                // Compatibility fallback for stub CDP endpoints that only recognize
                // literal `window.location.href` / `document.title` expressions.
                let (url_res, title_res) = tokio::join!(self.current_url(), self.title());
                let url = match url_res {
                    Ok(u) => u,
                    Err(_) => self.last_url.lock().await.clone(),
                };
                let title = match title_res {
                    Ok(t) => t,
                    Err(_) => self.last_title.lock().await.clone(),
                };
                (url, title, false)
            }
            Err(_) => {
                let url = self.last_url.lock().await.clone();
                let title = self.last_title.lock().await.clone();
                (url, title, false)
            }
        }
    }

    async fn navigate_raw(&self, url: &str) -> SahasraResult<(Option<String>, Option<String>)> {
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

        self.invalidate_snapshots().await;
        {
            *self.last_url.lock().await = url.to_owned();
            self.last_title.lock().await.clear();
        }

        let frame_id = res
            .get("frameId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let loader_id = res
            .get("loaderId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok((frame_id, loader_id))
    }

    pub(crate) fn ensure_open(&self) -> SahasraResult<()> {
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
            let msg = extract_eval_exception_message(exc);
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

    async fn resolve_selector_object_id(
        &self,
        selector: &str,
        context_label: &str,
    ) -> SahasraResult<String> {
        let encoded_sel = serde_json::to_string(selector).map_err(|err| {
            SahasraError::ProtocolError(format!("failed to serialize CSS selector: {err}"))
        })?;
        let res = self
            .client
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": format!("document.querySelector({encoded_sel})"),
                    "returnByValue": false,
                }),
            )
            .await?;

        if let Some(exc) = res.get("exceptionDetails").filter(|v| !v.is_null()) {
            let msg = extract_eval_exception_message(exc);
            return Err(SahasraError::ProtocolError(format!(
                "{context_label} selector `{selector}` evaluation failed: {msg}"
            )));
        }

        let result = res.get("result");
        let is_null_or_undef = result.is_none_or(|r| {
            r.get("subtype").and_then(Value::as_str) == Some("null")
                || r.get("type").and_then(Value::as_str) == Some("undefined")
        });
        if is_null_or_undef {
            return Err(SahasraError::ProtocolError(format!(
                "{context_label} selector `{selector}` matched no element"
            )));
        }

        result
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "{context_label} selector `{selector}` did not resolve to a DOM object"
                ))
            })
    }

    async fn capture_scoped_ax_nodes(
        &self,
        selector: &str,
        object_id: &str,
        ax_payload: &Value,
    ) -> SahasraResult<Vec<crate::axtree::RawAxNode>> {
        let described = self
            .client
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

        // Fallback when the matched container node itself is elided from the AXTree
        // (e.g. `display: contents` wrappers): describe the DOM subtree and retain
        // all AXNodes matching descendant backendDOMNodeIds.
        let deep = self
            .client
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

    async fn capture_scoped_ax_nodes_and_frame_ids(
        &self,
        selector: &str,
        object_id: &str,
        ax_payload: &Value,
    ) -> SahasraResult<(Vec<RawAxNode>, HashSet<String>)> {
        let deep = self
            .client
            .call(
                "DOM.describeNode",
                json!({ "objectId": object_id, "depth": -1, "pierce": false }),
            )
            .await?;
        let root = deep.get("node").ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "DOM.describeNode returned no node for selector `{selector}`"
            ))
        })?;
        let backend_node_id = root
            .get("backendNodeId")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "DOM.describeNode returned no backendNodeId for selector `{selector}`"
                ))
            })?;

        let mut frame_ids = HashSet::new();
        collect_dom_subtree_frame_ids(root, &mut frame_ids);

        let nodes = if let Some(scoped) = parse_cdp_ax_tree_scoped(ax_payload, backend_node_id) {
            scoped
        } else {
            let mut allowed_ids = HashSet::new();
            allowed_ids.insert(backend_node_id);
            collect_dom_subtree_backend_ids(root, &mut allowed_ids);
            parse_cdp_ax_tree_by_dom_ids(ax_payload, &allowed_ids)
        };
        Ok((nodes, frame_ids))
    }

    // A stale reference may be repaired only inside the document where its
    // handle was issued. All actions use the same frame and ownership checks.
    async fn try_self_heal_backend_node_id(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
    ) -> SahasraResult<i64> {
        let stale = |reason| {
            SahasraError::TargetNotActionable(format!(
                "{STALE_ELEMENT_REF_CODE}: cannot heal handle `{}`: {reason}. Take a new snapshot",
                resolved.handle
            ))
        };
        if guard::strict_targets() {
            return Err(stale("guarded actions require the original node"));
        }
        let backend_id = resolved
            .backend_dom_node_id
            .ok_or_else(|| stale("original DOM node is unknown"))?;
        let target_name = canonical_ax_text(&resolved.node.name);
        if target_name.is_empty() {
            return Err(stale("target has no accessible name"));
        }
        let document_id = self
            .handle_documents
            .lock()
            .await
            .get(&backend_id)
            .copied()
            .ok_or_else(|| stale("original document is unknown"))?;
        let mut frame = self
            .iframe_backend_frames
            .lock()
            .await
            .get(&backend_id)
            .cloned();
        if backend_id < 0 && frame.is_none() {
            return Err(stale("original iframe is unknown"));
        }
        let (session, params) = match &frame {
            Some(frame) if frame.cdp_session.is_none() => {
                (None, json!({ "frameId": frame.frame_id }))
            }
            Some(frame) => (frame.cdp_session.as_deref(), json!({})),
            None => (None, json!({})),
        };
        let ax_payload = self
            .client
            .call_in_session(session, "Accessibility.getFullAXTree", params)
            .await
            .map_err(|_| stale("original frame is unavailable"))?;
        if ax_document_id(&ax_payload) != Some(document_id) {
            return Err(stale("original document has changed"));
        }
        let matches = collect_matching_backend_ids(
            &parse_cdp_ax_tree(&ax_payload),
            &canonical_ax_role(&resolved.node.role),
            &target_name,
        );
        let [candidate] = matches.as_slice() else {
            return Err(stale(if matches.is_empty() {
                "no matching node in the original document"
            } else {
                "ambiguous matches in the original document"
            }));
        };
        let healed_id = if let Some(frame) = frame.as_mut() {
            frame.real_backend_node_id = *candidate;
            if frame.cdp_session.is_some() {
                let index = self.allocate_oopif_frame_index(&frame.frame_id).await;
                encode_oopif_backend_node_id(index, *candidate)
            } else {
                *candidate
            }
        } else {
            *candidate
        };
        let mut snapshots = self.snapshots.lock().await;
        let current = snapshots.resolve_handle_for_hand(hand_id, &resolved.handle, None)?;
        if current.backend_dom_node_id != Some(backend_id)
            || !snapshots.update_handle_backend_dom_node_id(hand_id, &resolved.handle, healed_id)
        {
            return Err(stale(
                "handle expired or replacement belongs to another active handle",
            ));
        }
        if let Some(frame) = frame {
            self.iframe_backend_frames
                .lock()
                .await
                .insert(healed_id, frame);
        }
        self.last_observation.lock().await.take();
        self.update_handle_documents(&snapshots, [(healed_id, document_id)])
            .await;
        Ok(healed_id)
    }

    async fn resolve_backend_target(&self, stored_dom_id: i64) -> (Option<String>, i64) {
        if let Some(target) = self.iframe_backend_frames.lock().await.get(&stored_dom_id) {
            return (target.cdp_session.clone(), target.real_backend_node_id);
        }
        (None, stored_dom_id)
    }

    async fn scroll_node_into_view_if_needed(&self, backend_node_id: i64) -> SahasraResult<()> {
        self.scroll_node_into_view_in_session(None, backend_node_id)
            .await
    }

    async fn scroll_node_into_view_in_session(
        &self,
        session_id: Option<&str>,
        backend_node_id: i64,
    ) -> SahasraResult<()> {
        match self
            .client
            .call_in_session(
                session_id,
                "DOM.scrollIntoViewIfNeeded",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_cdp_method_unsupported_err(&err) => {
                debug!("DOM.scrollIntoViewIfNeeded unavailable: {err}");
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    async fn try_iframe_element_center(
        &self,
        session_id: Option<&str>,
        backend_node_id: i64,
        scroll_into_view: bool,
    ) -> SahasraResult<Option<(f64, f64)>> {
        let resolve_res = match self
            .client
            .call_in_session(
                session_id,
                "DOM.resolveNode",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
        {
            Ok(val) => val,
            Err(err) if is_stale_dom_node_error(&err) => return Err(err),
            Err(err) => {
                debug!("DOM.resolveNode unavailable for iframe coordinate resolution: {err}");
                return Ok(None);
            }
        };

        let Some(object_id) = resolve_res
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };

        let call_res = match self
            .client
            .call_in_session(
                session_id,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": IFRAME_ELEMENT_CENTER_JS,
                    "arguments": [{ "value": scroll_into_view }],
                    "returnByValue": true,
                }),
            )
            .await
        {
            Ok(val) => val,
            Err(err) => {
                debug!("Runtime.callFunctionOn failed for iframe coordinate resolution: {err}");
                return Ok(None);
            }
        };

        if call_res
            .get("exceptionDetails")
            .is_some_and(|v| !v.is_null())
        {
            return Ok(None);
        }

        let center = call_res.get("result").and_then(|r| r.get("value"));
        let x = center.and_then(|v| v.get("x")).and_then(Value::as_f64);
        let y = center.and_then(|v| v.get("y")).and_then(Value::as_f64);
        match (x, y) {
            (Some(cx), Some(cy)) if cx.is_finite() && cy.is_finite() => Ok(Some((cx, cy))),
            _ => Ok(None),
        }
    }

    async fn resolve_iframe_owner_chain(
        &self,
        target_frame_id: &str,
    ) -> Option<Vec<(Option<String>, i64)>> {
        let frame_tree = self
            .client
            .call("Page.getFrameTree", json!({}))
            .await
            .ok()?;
        let targets_resp = self.client.call("Target.getTargets", json!({})).await.ok();
        let ancestor_pairs =
            collect_frame_ancestor_pairs(&frame_tree, targets_resp.as_ref(), target_frame_id)?;
        if ancestor_pairs.is_empty() {
            return Some(Vec::new());
        }
        let oopif_sessions = self.oopif_sessions.lock().await.clone();
        let mut owner_chain = Vec::with_capacity(ancestor_pairs.len());
        for (fid, parent_fid) in ancestor_pairs {
            let parent_session = oopif_sessions.get(&parent_fid).cloned();
            let owner = self
                .client
                .call_in_session(
                    parent_session.as_deref(),
                    "DOM.getFrameOwner",
                    json!({ "frameId": fid }),
                )
                .await
                .ok()?;
            let owner_backend_id = owner.get("backendNodeId").and_then(Value::as_i64)?;
            owner_chain.push((parent_session, owner_backend_id));
        }
        Some(owner_chain)
    }

    async fn try_local_element_center(
        &self,
        session_id: Option<&str>,
        backend_node_id: i64,
        scroll_into_view: bool,
    ) -> SahasraResult<Option<(f64, f64)>> {
        let resolve_res = match self
            .client
            .call_in_session(
                session_id,
                "DOM.resolveNode",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
        {
            Ok(val) => val,
            Err(err) if is_stale_dom_node_error(&err) => return Err(err),
            Err(err) => {
                debug!("DOM.resolveNode unavailable for local element center: {err}");
                return Ok(None);
            }
        };

        let Some(object_id) = resolve_res
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };

        let call_res = match self
            .client
            .call_in_session(
                session_id,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": IFRAME_LOCAL_ELEMENT_CENTER_JS,
                    "arguments": [{ "value": scroll_into_view }],
                    "returnByValue": true,
                }),
            )
            .await
        {
            Ok(val) => val,
            Err(err) => {
                debug!("Runtime.callFunctionOn failed for local element center: {err}");
                return Ok(None);
            }
        };

        if call_res
            .get("exceptionDetails")
            .is_some_and(|v| !v.is_null())
        {
            return Ok(None);
        }

        let center = call_res.get("result").and_then(|r| r.get("value"));
        let x = center.and_then(|v| v.get("x")).and_then(Value::as_f64);
        let y = center.and_then(|v| v.get("y")).and_then(Value::as_f64);
        match (x, y) {
            (Some(cx), Some(cy)) if cx.is_finite() && cy.is_finite() => Ok(Some((cx, cy))),
            _ => Ok(None),
        }
    }

    async fn try_owner_content_origin_js(
        &self,
        session_id: Option<&str>,
        owner_backend_id: i64,
    ) -> Option<(f64, f64)> {
        let resolve_res = self
            .client
            .call_in_session(
                session_id,
                "DOM.resolveNode",
                json!({ "backendNodeId": owner_backend_id }),
            )
            .await
            .ok()?;
        let object_id = resolve_res
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        let call_res = self
            .client
            .call_in_session(
                session_id,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": IFRAME_OWNER_CONTENT_ORIGIN_JS,
                    "returnByValue": true,
                }),
            )
            .await
            .ok()?;
        if call_res
            .get("exceptionDetails")
            .is_some_and(|v| !v.is_null())
        {
            return None;
        }
        let origin = call_res.get("result").and_then(|r| r.get("value"))?;
        let x = origin.get("x").and_then(Value::as_f64)?;
        let y = origin.get("y").and_then(Value::as_f64)?;
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    async fn scroll_frame_target_into_view(
        &self,
        target: &IframeNodeTarget,
        owners: &[(Option<String>, i64)],
    ) -> SahasraResult<()> {
        for (parent_session, owner_id) in owners {
            let _ = self
                .scroll_node_into_view_in_session(parent_session.as_deref(), *owner_id)
                .await;
        }
        match self
            .scroll_node_into_view_in_session(
                target.cdp_session.as_deref(),
                target.real_backend_node_id,
            )
            .await
        {
            Ok(()) => {}
            Err(err) if is_stale_dom_node_error(&err) => return Err(err),
            Err(err) => {
                debug!(
                    "DOM.scrollIntoViewIfNeeded failed for iframe node {}: {err}",
                    target.real_backend_node_id
                );
            }
        }
        Ok(())
    }

    async fn try_cdp_iframe_element_center(
        &self,
        target: &IframeNodeTarget,
        scroll_into_view: bool,
    ) -> SahasraResult<Option<(f64, f64)>> {
        let Some(owner_chain) = self.resolve_iframe_owner_chain(&target.frame_id).await else {
            return Ok(None);
        };
        if owner_chain.is_empty() {
            return Ok(None);
        }

        if scroll_into_view {
            self.scroll_frame_target_into_view(target, &owner_chain)
                .await?;
        }

        let local_center = if let Some(center) = self
            .try_local_element_center(
                target.cdp_session.as_deref(),
                target.real_backend_node_id,
                scroll_into_view,
            )
            .await?
        {
            center
        } else {
            let box_val = self
                .client
                .call_in_session(
                    target.cdp_session.as_deref(),
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": target.real_backend_node_id }),
                )
                .await?;
            let Some(center) = extract_box_model_center(&box_val) else {
                return Ok(None);
            };
            center
        };

        // Measure each ancestor <iframe>'s content-box origin in its own parent frame's
        // viewport via `getBoundingClientRect() + border + padding`. Each measurement is
        // strictly parent-viewport-relative (never double-counting nested in-process frames).
        let mut js_offset_x = 0.0_f64;
        let mut js_offset_y = 0.0_f64;
        let mut all_owners_via_js = true;
        for (parent_session, owner_id) in &owner_chain {
            if let Some((ox, oy)) = self
                .try_owner_content_origin_js(parent_session.as_deref(), *owner_id)
                .await
            {
                js_offset_x += ox;
                js_offset_y += oy;
            } else {
                all_owners_via_js = false;
                break;
            }
        }

        let (offset_x, offset_y) = if all_owners_via_js {
            (js_offset_x, js_offset_y)
        } else {
            // Fallback when Runtime.callFunctionOn is unavailable on an owner frame:
            // Blink's `DOM.getBoxModel` returns quads in the local root frame's viewport,
            // so the immediate owner's content quad origin already includes outer in-process
            // frame offsets without double-counting.
            let Some((parent_session, immediate_owner)) = owner_chain.last() else {
                return Ok(None);
            };
            let Ok(box_val) = self
                .client
                .call_in_session(
                    parent_session.as_deref(),
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": *immediate_owner }),
                )
                .await
            else {
                return Ok(None);
            };
            let Some(origin) = extract_box_model_origin(&box_val) else {
                return Ok(None);
            };
            origin
        };

        let cx = offset_x + local_center.0;
        let cy = offset_y + local_center.1;
        if cx.is_finite() && cy.is_finite() {
            Ok(Some((cx, cy)))
        } else {
            Ok(None)
        }
    }

    async fn get_box_model_center_for_backend_id(
        &self,
        handle: &str,
        backend_node_id: i64,
        scroll_into_view: bool,
    ) -> SahasraResult<(f64, f64)> {
        let iframe_target = self
            .iframe_backend_frames
            .lock()
            .await
            .get(&backend_node_id)
            .cloned();
        if let Some(target) = iframe_target {
            if let Some(center) = self
                .try_cdp_iframe_element_center(&target, scroll_into_view)
                .await?
            {
                return Ok(center);
            }
            if let Some(center) = self
                .try_iframe_element_center(
                    target.cdp_session.as_deref(),
                    target.real_backend_node_id,
                    scroll_into_view,
                )
                .await?
            {
                return Ok(center);
            }
        }

        let (session_id, real_id) = self.resolve_backend_target(backend_node_id).await;
        if scroll_into_view {
            self.scroll_node_into_view_in_session(session_id.as_deref(), real_id)
                .await?;
        }
        let val = self
            .client
            .call_in_session(
                session_id.as_deref(),
                "DOM.getBoxModel",
                json!({ "backendNodeId": real_id }),
            )
            .await?;
        extract_box_model_center(&val).ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "DOM.getBoxModel returned no usable quad for handle `{handle}`"
            ))
        })
    }

    async fn resolve_element_center(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
        scroll_into_view: bool,
    ) -> SahasraResult<(f64, f64)> {
        if let Some(backend_node_id) = resolved.backend_dom_node_id {
            match self
                .get_box_model_center_for_backend_id(
                    &resolved.handle,
                    backend_node_id,
                    scroll_into_view,
                )
                .await
            {
                Ok(center) => return Ok(center),
                Err(err) if is_stale_dom_node_error(&err) => {
                    let healed_id = self
                        .try_self_heal_backend_node_id(hand_id, resolved)
                        .await?;
                    return self
                        .get_box_model_center_for_backend_id(
                            &resolved.handle,
                            healed_id,
                            scroll_into_view,
                        )
                        .await;
                }
                Err(err) => {
                    if let Some(bounds) = resolved.bounds {
                        debug!(
                            "DOM.getBoxModel failed for `{}` ({err}); using fallback bounds",
                            resolved.handle
                        );
                        return Ok(bounds.center());
                    }
                    return Err(err);
                }
            }
        }

        if let Some(bounds) = resolved.bounds {
            return Ok(bounds.center());
        }

        Err(SahasraError::ProtocolError(format!(
            "cannot determine coordinates for handle `{}`",
            resolved.handle
        )))
    }

    async fn execute_type_handle(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
        text: &str,
        submit: bool,
    ) -> SahasraResult<()> {
        let _guard = self.keyboard_input.lock().await;
        self.ensure_keyboard_input()?;
        let backend_id = resolved.backend_dom_node_id.ok_or_else(|| {
            SahasraError::TargetNotActionable(format!(
                "type on handle `{}` requires a DOM element",
                resolved.handle
            ))
        })?;
        let target = match self.focus_type_target(backend_id).await {
            Err(err) if is_stale_dom_node_error(&err) => {
                let healed_id = self
                    .try_self_heal_backend_node_id(hand_id, resolved)
                    .await?;
                self.focus_type_target(healed_id).await?
            }
            other => other?,
        };
        // A focus handler may redirect focus or remove the element. Do not
        // heal or retry the dispatch after a focus attempt has succeeded.
        let result = self.type_into_target(&target, text, submit, None).await;
        self.release_action_target(&target).await;
        result
    }

    async fn type_into_target(
        &self,
        target: &FormActionTarget,
        text: &str,
        submit: bool,
        replacement_length: Option<usize>,
    ) -> SahasraResult<()> {
        let calls = build_insert_text_cdp_calls(text, submit);
        if calls.is_empty() {
            return self
                .check_focus_path(target, "focused", replacement_length)
                .await;
        }
        let mut pending = calls.as_slice();
        while let Some(((method, params), remaining)) = pending.split_first() {
            if *method == "Input.insertText" {
                self.insert_type_run(target, params, replacement_length)
                    .await?;
                pending = remaining;
            } else {
                // The builder emits an Enter down/up pair for each newline and
                // for submit. Recheck before the pair, including after input handlers.
                self.check_focus_path(target, "focused", replacement_length)
                    .await?;
                self.client.call_pipelined(&pending[..2]).await?;
                pending = &pending[2..];
            }
        }
        Ok(())
    }

    async fn insert_type_run(
        &self,
        target: &FormActionTarget,
        params: &Value,
        replacement_length: Option<usize>,
    ) -> SahasraResult<()> {
        if self.insert_text_supported.load(Ordering::Relaxed) {
            self.check_focus_path(target, "focused", replacement_length)
                .await?;
            match self.client.call("Input.insertText", params.clone()).await {
                Ok(_) => return Ok(()),
                Err(err) if is_cdp_method_unsupported_err(&err) => {
                    self.insert_text_supported.store(false, Ordering::Relaxed);
                }
                Err(err) => return Err(err),
            }
        }
        let text = params["text"].as_str().ok_or_else(|| {
            SahasraError::Internal("type input call is missing its text".to_owned())
        })?;
        for ch in text.chars() {
            self.check_focus_path(target, "focused", replacement_length)
                .await?;
            let key = ch.to_string();
            let mut down = KeyInputEvent::key_down(&key);
            down.text = Some(key.clone());
            self.client
                .call_pipelined(&[
                    key_event_call(&down),
                    key_event_call(&KeyInputEvent::key_up(key)),
                ])
                .await?;
        }
        Ok(())
    }

    async fn focus_type_target(&self, backend_id: i64) -> SahasraResult<FormActionTarget> {
        let (session_id, real_id) = self.resolve_backend_target(backend_id).await;
        let target = self
            .resolve_action_target(backend_id, session_id, real_id)
            .await?;
        let result = async {
            self.check_type_target(&target, "editable", None).await?;
            // Chromium can set activeElement in a background page without
            // delivering its focus events until input activates the page.
            self.client.call("Page.bringToFront", json!({})).await?;
            self.client
                .call_in_session(
                    target.session_id.as_deref(),
                    "DOM.focus",
                    json!({ "backendNodeId": real_id }),
                )
                .await
        }
        .await;
        if let Err(err) = result {
            self.release_action_target(&target).await;
            return Err(err);
        }
        Ok(target)
    }

    async fn check_focus_path(
        &self,
        target: &FormActionTarget,
        check: &str,
        replacement_length: Option<usize>,
    ) -> SahasraResult<()> {
        let frame_id = self
            .iframe_backend_frames
            .lock()
            .await
            .get(&target.backend_id)
            .map(|frame| frame.frame_id.clone());
        if let Some(frame_id) = frame_id {
            // CDP input targets the page even when its native window is in the
            // background. Verify its DOM focus chain without relying on OS focus.
            let owners = self
                .resolve_iframe_owner_chain(&frame_id)
                .await
                .filter(|owners| !owners.is_empty())
                .ok_or_else(|| {
                    SahasraError::TargetNotActionable(
                        "could not verify the type target's frame focus".to_owned(),
                    )
                })?;
            for (session, backend_id) in owners {
                let owner = self
                    .resolve_action_target(backend_id, session, backend_id)
                    .await?;
                let result = self.check_type_target(&owner, "frame", None).await;
                self.release_action_target(&owner).await;
                result?;
            }
        }
        self.check_type_target(target, check, replacement_length)
            .await
    }

    async fn check_type_target(
        &self,
        target: &FormActionTarget,
        operation: &str,
        replacement_length: Option<usize>,
    ) -> SahasraResult<()> {
        let result = self
            .client
            .call_in_session(
                target.session_id.as_deref(),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": target.remote_object,
                    "functionDeclaration": TYPE_TARGET_JS,
                    "arguments": [{ "value": operation }, { "value": replacement_length }],
                    "awaitPromise": true,
                    "returnByValue": true,
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails").filter(|v| !v.is_null()) {
            return Err(SahasraError::TargetNotActionable(format!(
                "could not verify the type target: {}",
                extract_eval_exception_message(exception)
            )));
        }
        let outcome = &result["result"]["value"];
        if outcome["detached"].as_bool() == Some(true) {
            return Err(SahasraError::ProtocolError(format!(
                "{STALE_ELEMENT_REF_CODE}: type target node is detached"
            )));
        }
        if outcome["ready"].as_bool() == Some(true) {
            return Ok(());
        }
        Err(SahasraError::TargetNotActionable(
            outcome["blocked"]
                .as_str()
                .unwrap_or("could not verify the type target")
                .to_owned(),
        ))
    }

    async fn execute_select_handle(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
        value: &str,
    ) -> SahasraResult<()> {
        let backend_id = resolved.backend_dom_node_id.ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "select handle `{}` has no backendDOMNodeId",
                resolved.handle
            ))
        })?;
        let (mut session_id, real_id) = self.resolve_backend_target(backend_id).await;

        let resolve_res = match self
            .client
            .call_in_session(
                session_id.as_deref(),
                "DOM.resolveNode",
                json!({ "backendNodeId": real_id }),
            )
            .await
        {
            Ok(val) => val,
            Err(err) if is_stale_dom_node_error(&err) => {
                let healed_id = self
                    .try_self_heal_backend_node_id(hand_id, resolved)
                    .await?;
                let (healed_session, healed_real) = self.resolve_backend_target(healed_id).await;
                session_id = healed_session;
                self.client
                    .call_in_session(
                        session_id.as_deref(),
                        "DOM.resolveNode",
                        json!({ "backendNodeId": healed_real }),
                    )
                    .await?
            }
            Err(err) => return Err(err),
        };

        let object_id = resolve_res
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SahasraError::ProtocolError(format!(
                    "DOM.resolveNode returned no objectId for handle `{}`",
                    resolved.handle
                ))
            })?;

        let call_res = self
            .client
            .call_in_session(
                session_id.as_deref(),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": SELECT_OPTION_JS,
                    "arguments": [{ "value": value }, { "value": true }],
                    "returnByValue": true,
                }),
            )
            .await;
        let _ = self
            .client
            .call_in_session(
                session_id.as_deref(),
                "Runtime.releaseObject",
                json!({ "objectId": object_id }),
            )
            .await;
        let call_res = call_res?;

        if let Some(exc) = call_res.get("exceptionDetails").filter(|v| !v.is_null()) {
            let msg = extract_eval_exception_message(exc);
            return Err(SahasraError::ProtocolError(format!(
                "select on handle `{}` threw exception: {msg}",
                resolved.handle
            )));
        }

        let outcome = call_res
            .get("result")
            .and_then(|r| r.get("value"))
            .unwrap_or(&Value::Null);
        if let Some(reason) = outcome["blocked"].as_str() {
            return Err(SahasraError::TargetNotActionable(reason.to_owned()));
        }
        if outcome.get("ok").and_then(Value::as_bool) != Some(true) {
            let reason = outcome
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("failed to select matching option");
            return Err(SahasraError::ProtocolError(format!(
                "select on handle `{}` failed: {reason}",
                resolved.handle
            )));
        }

        Ok(())
    }

    async fn form_action_target(
        &self,
        hand_id: &HandId,
        handle: &str,
    ) -> SahasraResult<FormActionTarget> {
        let resolved = self.resolve_hand_handle(hand_id, handle).await?;
        let backend_id = resolved
            .backend_dom_node_id
            .ok_or_else(|| SahasraError::ProtocolError("target has no DOM element".to_owned()))?;
        let (session_id, real_id) = self.resolve_backend_target(backend_id).await;
        self.resolve_action_target(backend_id, session_id, real_id)
            .await
    }

    async fn resolve_action_target(
        &self,
        backend_id: i64,
        session_id: Option<String>,
        real_id: i64,
    ) -> SahasraResult<FormActionTarget> {
        let node = self
            .client
            .call_in_session(
                session_id.as_deref(),
                "DOM.resolveNode",
                json!({ "backendNodeId": real_id }),
            )
            .await
            .map_err(|err| {
                if is_stale_dom_node_error(&err) {
                    SahasraError::ProtocolError(format!("{STALE_ELEMENT_REF_CODE}: {err}"))
                } else {
                    err
                }
            })?;
        let object_id = node["object"]["objectId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| SahasraError::ProtocolError("target has no DOM object".to_owned()))?;
        Ok(FormActionTarget {
            backend_id,
            session_id,
            remote_object: object_id.to_owned(),
        })
    }

    async fn call_form_target(
        &self,
        target: &FormActionTarget,
        operation: &str,
        argument: Value,
    ) -> SahasraResult<Value> {
        let result = self
            .client
            .call_in_session(
                target.session_id.as_deref(),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": target.remote_object,
                    "functionDeclaration": FORM_ACTION_JS,
                    "arguments": [{ "value": operation }, { "value": argument }],
                    "awaitPromise": matches!(operation, "edit" | "activated_edit"),
                    "returnByValue": true,
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails").filter(|v| !v.is_null()) {
            return Err(SahasraError::ProtocolError(
                extract_eval_exception_message(exception).to_owned(),
            ));
        }
        let outcome = &result["result"]["value"];
        if operation == "edit" && outcome["tooLong"] == true {
            return Err(SahasraError::InputTooLong);
        }
        if let Some(reason) = outcome["blocked"].as_str() {
            return Err(SahasraError::TargetNotActionable(reason.to_owned()));
        }
        if let Some(reason) = outcome["error"].as_str() {
            return Err(SahasraError::ProtocolError(reason.to_owned()));
        }
        outcome.get("value").cloned().ok_or_else(|| {
            SahasraError::ProtocolError("target returned no action result".to_owned())
        })
    }

    async fn execute_form_action(
        &self,
        hand_id: &HandId,
        handle: &str,
        action: FormAction<'_>,
    ) -> SahasraResult<()> {
        if !self.capabilities.supports_input_dispatch || !self.capabilities.supports_js {
            return Err(SahasraError::ProtocolError(format!(
                "native form actions are not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        let result = async {
            let target = self.form_action_target(hand_id, handle).await?;
            let result = self.apply_form_action(handle, &target, &action).await;
            self.release_action_target(&target).await;
            result
        }
        .await;
        result.map_err(|err| match err {
            SahasraError::ProtocolError(reason) => SahasraError::ProtocolError(format!(
                "{} on handle `{handle}` failed: {reason}",
                action.name()
            )),
            other => other,
        })
    }

    async fn apply_form_action(
        &self,
        handle: &str,
        target: &FormActionTarget,
        action: &FormAction<'_>,
    ) -> SahasraResult<()> {
        match action {
            FormAction::Fill(text, rule) => self.replace_form_text(target, text, *rule).await,
            FormAction::Clear => self.replace_form_text(target, "", FillRule::Exact).await,
            FormAction::Focus => {
                let _guard = self.keyboard_input.lock().await;
                self.call_form_target(target, "focus", Value::Null).await?;
                self.client.call("Page.bringToFront", json!({})).await?;
                self.check_focus_path(target, "focus", None).await
            }
            FormAction::SetChecked(checked) => {
                let desired = Value::Bool(*checked);
                let before = self
                    .call_form_target(target, action.name(), Value::Null)
                    .await?;
                if before == desired {
                    return Ok(());
                }
                let (x, y) = self.form_pointer_center(handle, target).await?;
                if self
                    .call_form_target(target, action.name(), Value::Null)
                    .await?
                    == desired
                {
                    return Ok(());
                }
                self.dispatch_pointer_batch(&[
                    PointerInputEvent::down(x, y, MouseButton::Left),
                    PointerInputEvent::up(x, y, MouseButton::Left),
                ])
                .await?;
                if self
                    .call_form_target(target, "checked", Value::Null)
                    .await?
                    != desired
                {
                    return Err(SahasraError::ProtocolError(
                        "target did not reach the requested checked state".to_owned(),
                    ));
                }
                Ok(())
            }
            FormAction::DoubleClick => {
                let (x, y) = self.form_pointer_center(handle, target).await?;
                let down = PointerInputEvent::down(x, y, MouseButton::Left);
                let up = PointerInputEvent::up(x, y, MouseButton::Left);
                self.dispatch_pointer_batch(&[
                    down.clone(),
                    up.clone(),
                    PointerInputEvent {
                        click_count: 2,
                        ..down
                    },
                    PointerInputEvent {
                        click_count: 2,
                        ..up
                    },
                ])
                .await
            }
        }
    }

    async fn release_action_target(&self, target: &FormActionTarget) {
        let _ = self
            .client
            .call_in_session(
                target.session_id.as_deref(),
                "Runtime.releaseObject",
                json!({ "objectId": target.remote_object }),
            )
            .await;
    }

    async fn pointer_frame_owner_chain(
        &self,
        frame_id: &str,
    ) -> SahasraResult<Vec<(Option<String>, i64)>> {
        self.resolve_iframe_owner_chain(frame_id)
            .await
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                SahasraError::TargetNotActionable(
                    "cannot verify the target frame's pointer path".to_owned(),
                )
            })
    }

    async fn map_pointer_frame(
        &self,
        session: Option<String>,
        owner: i64,
        operation: &str,
        (x, y): (f64, f64),
        allow_disabled: bool,
    ) -> SahasraResult<(f64, f64)> {
        let parent = self.resolve_action_target(owner, session, owner).await?;
        let result = self
            .call_form_target(
                &parent,
                operation,
                json!({ "x": x, "y": y, "allowDisabled": allow_disabled }),
            )
            .await;
        self.release_action_target(&parent).await;
        let point = result?;
        point[0]
            .as_f64()
            .zip(point[1].as_f64())
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .ok_or_else(|| {
                SahasraError::TargetNotActionable(
                    "could not resolve a pointer inside the target frame".to_owned(),
                )
            })
    }

    async fn guarded_pointer_center(
        &self,
        handle: &str,
        backend_id: i64,
        scroll_into_view: bool,
    ) -> SahasraResult<(f64, f64)> {
        let frame = self
            .iframe_backend_frames
            .lock()
            .await
            .get(&backend_id)
            .cloned();
        let Some(frame) = frame else {
            return self
                .get_box_model_center_for_backend_id(handle, backend_id, scroll_into_view)
                .await;
        };
        let owners = self.pointer_frame_owner_chain(&frame.frame_id).await?;
        if scroll_into_view {
            self.scroll_frame_target_into_view(&frame, &owners).await?;
        }
        // CDP's box-model fallback can refer to a different coordinate space.
        // Start with a center measured in the element's own viewport.
        let mut point = self
            .try_local_element_center(
                frame.cdp_session.as_deref(),
                frame.real_backend_node_id,
                scroll_into_view,
            )
            .await?
            .ok_or_else(|| {
                SahasraError::TargetNotActionable(
                    "cannot resolve the element's center in its frame".to_owned(),
                )
            })?;
        for (session, owner) in owners.into_iter().rev() {
            point = self
                .map_pointer_frame(session, owner, "frame_map", point, false)
                .await?;
        }
        Ok(point)
    }

    /// Validate the dispatch point in every document, including cross-origin
    /// and sandboxed frames where window.frameElement is inaccessible to JS.
    async fn check_pointer_path(
        &self,
        target: &FormActionTarget,
        point: (f64, f64),
    ) -> SahasraResult<()> {
        self.check_pointer_path_with_disabled(target, point, false)
            .await
    }

    async fn check_pointer_path_with_disabled(
        &self,
        target: &FormActionTarget,
        point: (f64, f64),
        allow_disabled: bool,
    ) -> SahasraResult<()> {
        let mut local = point;
        let frame = self
            .iframe_backend_frames
            .lock()
            .await
            .get(&target.backend_id)
            .cloned();
        if let Some(frame) = frame {
            for (session, owner) in self.pointer_frame_owner_chain(&frame.frame_id).await? {
                local = self
                    .map_pointer_frame(session, owner, "frame_point", local, allow_disabled)
                    .await?;
            }
        }
        let (x, y) = local;
        if self
            .call_form_target(
                target,
                "pointer",
                json!({ "x": x, "y": y, "allowDisabled": allow_disabled }),
            )
            .await?
            != Value::Bool(true)
        {
            return Err(SahasraError::ProtocolError(
                "target failed pointer verification".to_owned(),
            ));
        }
        Ok(())
    }

    /// A stale handle can be re-resolved once before touching the pointer.
    async fn resolve_pointer_action_target(
        &self,
        hand_id: &HandId,
        handle: &str,
        action: &str,
    ) -> SahasraResult<(FormActionTarget, (f64, f64))> {
        let resolved = self.resolve_hand_handle(hand_id, handle).await?;
        let backend_id = resolved.backend_dom_node_id.ok_or_else(|| {
            SahasraError::ProtocolError(format!("{action} on handle `{handle}` has no DOM element"))
        })?;
        let (id, center) = match self.guarded_pointer_center(handle, backend_id, true).await {
            Ok(point) => (backend_id, point),
            Err(err) if is_stale_dom_node_error(&err) => {
                let id = self
                    .try_self_heal_backend_node_id(hand_id, &resolved)
                    .await?;
                (id, self.guarded_pointer_center(handle, id, true).await?)
            }
            Err(err) => return Err(err),
        };
        let (session_id, real_id) = self.resolve_backend_target(id).await;
        let target = self.resolve_action_target(id, session_id, real_id).await?;
        Ok((target, center))
    }

    /// Never retry a button press, including after a navigation or a timeout.
    async fn execute_click_handle(
        &self,
        hand_id: &HandId,
        handle: &str,
        button: ClickButton,
        modifiers: &[ClickModifier],
    ) -> SahasraResult<()> {
        let button = match button {
            ClickButton::Left => MouseButton::Left,
            ClickButton::Middle => MouseButton::Middle,
            ClickButton::Right => MouseButton::Right,
        };
        let modifiers = modifiers.iter().fold(0, |mask, m| mask | m.bit());
        let (target, center) = self
            .resolve_pointer_action_target(hand_id, handle, "click")
            .await?;
        let result = async {
            self.move_to_action_target_with_modifiers(&target, center, modifiers)
                .await?;
            let (x, y) = center;
            self.dispatch_pointer_batch(&[
                PointerInputEvent {
                    modifiers,
                    ..PointerInputEvent::down(x, y, button)
                },
                PointerInputEvent {
                    modifiers,
                    ..PointerInputEvent::up(x, y, button)
                },
            ])
            .await
        }
        .await;
        self.release_action_target(&target).await;
        result
    }

    async fn execute_hover_handle(&self, hand_id: &HandId, handle: &str) -> SahasraResult<()> {
        let (target, point) = self
            .resolve_pointer_action_target(hand_id, handle, "hover")
            .await?;
        let result = async {
            // Disabled controls can still receive hover and show tooltips.
            self.check_pointer_path_with_disabled(&target, point, true)
                .await?;
            self.dispatch_pointer_input(PointerInputEvent::move_to(point.0, point.1))
                .await
        }
        .await;
        self.release_action_target(&target).await;
        result
    }

    async fn move_to_action_target(
        &self,
        target: &FormActionTarget,
        point: (f64, f64),
    ) -> SahasraResult<()> {
        self.move_to_action_target_with_modifiers(target, point, 0)
            .await
    }

    async fn move_to_action_target_with_modifiers(
        &self,
        target: &FormActionTarget,
        point: (f64, f64),
        modifiers: u8,
    ) -> SahasraResult<()> {
        self.check_pointer_path(target, point).await?;
        self.dispatch_pointer_input(PointerInputEvent {
            modifiers,
            ..PointerInputEvent::move_to(point.0, point.1)
        })
        .await?;
        // A hover handler can replace or cover the target before mouse-down.
        self.check_pointer_path(target, point).await
    }

    async fn form_pointer_center(
        &self,
        handle: &str,
        target: &FormActionTarget,
    ) -> SahasraResult<(f64, f64)> {
        let (x, y) = self
            .guarded_pointer_center(handle, target.backend_id, true)
            .await?;
        self.move_to_action_target(target, (x, y)).await?;
        Ok((x, y))
    }

    async fn replace_form_text(
        &self,
        target: &FormActionTarget,
        text: &str,
        rule: FillRule,
    ) -> SahasraResult<()> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        // A focus or selection listener may redirect keyboard input in a
        // microtask. Keep the keyboard lock through preparation and recheck
        // the whole focus path before Backspace or each insertion and Enter.
        let guard = Arc::clone(&self.keyboard_input).lock_owned().await;
        self.ensure_keyboard_input()?;
        let input = json!({"text": text, "digits": rule == FillRule::Digits});
        let mut prepared = self.call_form_target(target, "edit", input.clone()).await?;
        if prepared == "activate" {
            self.client.call("Page.bringToFront", json!({})).await?;
            // A visibility handler can change the control. Revalidate it.
            prepared = self
                .call_form_target(target, "activated_edit", input)
                .await?;
        }
        if prepared == Value::Bool(false) {
            self.check_focus_path(target, "focused", None).await?;
        } else if text.is_empty() {
            self.check_focus_path(target, "focused", None).await?;
            self.dispatch_key_events_locked(parse_key_action("Backspace")?, guard)
                .await?;
        } else {
            self.type_into_target(target, &text, false, Some(text.encode_utf16().count()))
                .await?;
        }
        if !self.form_value_matches(target, &text, rule).await? {
            return Err(SahasraError::ValueMismatch);
        }
        Ok(())
    }

    async fn execute_scroll_action(
        &self,
        hand_id: &HandId,
        handle: Option<&str>,
        delta_x: i32,
        delta_y: i32,
    ) -> SahasraResult<()> {
        if let Some(h) = handle {
            let resolved = self.resolve_hand_handle(hand_id, h).await?;
            let mut active_backend_id = resolved.backend_dom_node_id;

            if let Some(backend_id) = active_backend_id {
                let target_opt = self
                    .iframe_backend_frames
                    .lock()
                    .await
                    .get(&backend_id)
                    .cloned();
                if let Some(ref target) = target_opt
                    && let Some(owner_chain) =
                        self.resolve_iframe_owner_chain(&target.frame_id).await
                {
                    for (parent_session, owner_id) in owner_chain {
                        let _ = self
                            .scroll_node_into_view_in_session(parent_session.as_deref(), owner_id)
                            .await;
                    }
                }
                let (scroll_session, scroll_real_id) = match target_opt {
                    Some(t) => (t.cdp_session, t.real_backend_node_id),
                    None => (None, backend_id),
                };
                match self
                    .scroll_node_into_view_in_session(scroll_session.as_deref(), scroll_real_id)
                    .await
                {
                    Ok(()) => {}
                    Err(err) if is_stale_dom_node_error(&err) => {
                        let healed_id = self
                            .try_self_heal_backend_node_id(hand_id, &resolved)
                            .await?;
                        active_backend_id = Some(healed_id);
                        self.scroll_node_into_view_if_needed(healed_id).await?;
                    }
                    Err(err) => return Err(err),
                }
            }

            if delta_x != 0 || delta_y != 0 {
                let mut updated = resolved;
                updated.backend_dom_node_id = active_backend_id;
                let (x, y) = self
                    .resolve_element_center(hand_id, &updated, false)
                    .await?;
                self.dispatch_pointer_input(PointerInputEvent::wheel(
                    x,
                    y,
                    f64::from(delta_x),
                    f64::from(delta_y),
                ))
                .await?;
            }
            return Ok(());
        }

        let _ = self
            .evaluate_js(&format!("window.scrollBy({delta_x}, {delta_y})"))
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
                    let body_text = val.as_str().unwrap_or_default();
                    let found = body_text.contains(text);
                    if found != absent {
                        return Ok(());
                    }
                }
                Err(err) => {
                    if self.closed.load(Ordering::SeqCst) || self.client.is_closed() {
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
                    if self.closed.load(Ordering::SeqCst) || self.client.is_closed() {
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
        let encoded_sel = serde_json::to_string(selector).map_err(|err| {
            SahasraError::ProtocolError(format!("failed to serialize CSS selector: {err}"))
        })?;
        let expr = selector_wait_expression(&encoded_sel, state);
        let timeout =
            Duration::from_millis(timeout_ms.clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS));
        let deadline = tokio::time::Instant::now() + timeout;

        loop {
            match self.evaluate_js(&expr).await {
                Ok(Value::Bool(true)) => return Ok(()),
                Ok(_) => {}
                Err(err) => {
                    if self.closed.load(Ordering::SeqCst)
                        || self.client.is_closed()
                        || is_cdp_selector_syntax_error(&err)
                    {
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

    async fn execute_upload_handle(
        &self,
        hand_id: &HandId,
        resolved: &ResolvedElement,
        canonical_paths: &[String],
    ) -> SahasraResult<()> {
        let mut backend_id = resolved.backend_dom_node_id.ok_or_else(|| {
            SahasraError::ProtocolError(format!(
                "upload handle `{}` has no backendDOMNodeId",
                resolved.handle
            ))
        })?;
        let (mut session_id, mut real_id) = self.resolve_backend_target(backend_id).await;

        // Chromium's `DOM.setFileInputFiles` silently succeeds on detached `<input type="file">`
        // nodes still resident in V8 heap. Checking `this.isConnected` catches detached inputs
        // (even while still supporting connected `display: none` file inputs) so Wave L stale-ref
        // self-healing can rebind unambiguously or fail closed with `STALE_ELEMENT_REF`.
        if is_backend_node_connected_in_session(&self.client, session_id.as_deref(), real_id).await
            == Some(false)
        {
            backend_id = self
                .try_self_heal_backend_node_id(hand_id, resolved)
                .await?;
            let (healed_session, healed_real) = self.resolve_backend_target(backend_id).await;
            session_id = healed_session;
            real_id = healed_real;
        }

        match self
            .client
            .call_in_session(
                session_id.as_deref(),
                "DOM.setFileInputFiles",
                json!({
                    "backendNodeId": real_id,
                    "files": canonical_paths,
                }),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_stale_dom_node_error(&err) => {
                let healed_id = self
                    .try_self_heal_backend_node_id(hand_id, resolved)
                    .await?;
                let (healed_session, healed_real) = self.resolve_backend_target(healed_id).await;
                self.client
                    .call_in_session(
                        healed_session.as_deref(),
                        "DOM.setFileInputFiles",
                        json!({
                            "backendNodeId": healed_real,
                            "files": canonical_paths,
                        }),
                    )
                    .await?;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    async fn attach_oopif_session(&self, target_id: &str) -> Option<String> {
        if let Some(existing) = self.oopif_sessions.lock().await.get(target_id).cloned() {
            return Some(existing);
        }
        let attached = self
            .client
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await
            .ok()?;
        let session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let _ = self
            .client
            .call_in_session(Some(&session_id), "DOM.enable", json!({}))
            .await;
        let _ = self
            .client
            .call_in_session(Some(&session_id), "Accessibility.enable", json!({}))
            .await;
        self.oopif_sessions
            .lock()
            .await
            .insert(target_id.to_owned(), session_id.clone());
        Some(session_id)
    }

    async fn allocate_oopif_frame_index(&self, frame_id: &str) -> i64 {
        let mut indices = self.oopif_frame_indices.lock().await;
        if let Some(&idx) = indices.get(frame_id) {
            return idx;
        }
        let next = i64::try_from(indices.len() + 1).unwrap_or(1);
        indices.insert(frame_id.to_owned(), next);
        next
    }

    async fn commit_snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
        document_id: Option<i64>,
        page: (&str, &str, &[RawAxNode]),
    ) -> (
        tokio::sync::MutexGuard<'_, SnapshotEngine>,
        SnapshotResponse,
    ) {
        let (url, title, raw_nodes) = page;
        let mut snapshots = self.snapshots.lock().await;
        let mut previous = self.last_observation.lock().await;
        if previous.is_some_and(|obs| Some(obs.document_id) != document_id) {
            snapshots.invalidate_hand(hand_id);
        }
        let response = snapshots.capture(hand_id, url, title, raw_nodes, req);
        *previous = guard::Observation::new(document_id, req, response.rev);
        drop(previous);
        (snapshots, response)
    }

    async fn unscoped_nodes(
        &self,
        ax: &Value,
        url: &str,
        has_files: bool,
    ) -> (Vec<RawAxNode>, Vec<hidden_upload::Binding>) {
        let mut nodes = parse_cdp_ax_tree(ax);
        let uploads = if has_files {
            self.append_hidden_uploads(ax, url, &mut nodes).await
        } else {
            Vec::new()
        };
        (nodes, uploads)
    }

    fn remember_handle_document(
        observed: &mut HashMap<i64, i64>,
        ax_payload: &Value,
        nodes: &[RawAxNode],
    ) {
        if let Some(document_id) = ax_document_id(ax_payload) {
            observed.extend(
                nodes
                    .iter()
                    .filter(|node| !node.hidden && !node.ignored)
                    .filter_map(|node| node.backend_dom_node_id.map(|id| (id, document_id))),
            );
        }
    }

    async fn update_handle_documents(
        &self,
        snapshots: &SnapshotEngine,
        observed: impl IntoIterator<Item = (i64, i64)>,
    ) {
        let active = snapshots.active_backend_node_ids();
        self.iframe_backend_frames
            .lock()
            .await
            .retain(|id, _| active.contains(id));
        let mut documents = self.handle_documents.lock().await;
        documents.retain(|id, _| active.contains(id));
        documents.extend(observed.into_iter().filter(|(id, _)| active.contains(id)));
    }

    async fn register_iframe_nodes(
        &self,
        frame_id: &str,
        session: Option<&str>,
        nodes: &mut [RawAxNode],
        observed: &mut HashMap<i64, i64>,
    ) {
        let document_id = nodes
            .first()
            .filter(|root| root.role == "RootWebArea")
            .and_then(|root| root.backend_dom_node_id);
        let index = if session.is_some() {
            Some(self.allocate_oopif_frame_index(frame_id).await)
        } else {
            None
        };
        let mut iframe_frames = self.iframe_backend_frames.lock().await;
        for node in nodes {
            if !node.hidden
                && !node.ignored
                && let Some(real_id) = node.backend_dom_node_id
            {
                let stored_id =
                    index.map_or(real_id, |idx| encode_oopif_backend_node_id(idx, real_id));
                node.backend_dom_node_id = Some(stored_id);
                // The merged AX tree keeps the first occurrence of a node.
                // Keep its original routing metadata as well.
                if observed.contains_key(&stored_id) {
                    continue;
                }
                iframe_frames.insert(
                    stored_id,
                    IframeNodeTarget {
                        real_backend_node_id: real_id,
                        frame_id: frame_id.to_owned(),
                        cdp_session: session.map(ToOwned::to_owned),
                    },
                );
                if let Some(document_id) = document_id {
                    observed.insert(stored_id, document_id);
                }
            }
        }
    }

    async fn merge_child_frame_trees(
        &self,
        main_nodes: Vec<RawAxNode>,
        main_url: &str,
        frame_tree_res: SahasraResult<Value>,
        allowed_frame_ids: Option<&HashSet<String>>,
        include_text: bool,
        observed: &mut HashMap<i64, i64>,
    ) -> Vec<RawAxNode> {
        let frame_tree = match frame_tree_res {
            Ok(ft) => ft,
            Err(err) => {
                debug!("Page.getFrameTree failed during include_iframes snapshot: {err}");
                return main_nodes;
            }
        };

        let child_frames =
            collect_child_frames_from_frame_tree(&frame_tree, main_url, allowed_frame_ids);
        let seen_in_process: HashSet<String> =
            child_frames.iter().map(|(fid, _)| fid.clone()).collect();
        let remaining_cap = MAX_IFRAMES_PER_SNAPSHOT.saturating_sub(child_frames.len());

        let oopif_frames = if remaining_cap > 0
            && let Ok(targets_resp) = self.client.call("Target.getTargets", json!({})).await
        {
            collect_oopif_frames_from_targets(
                &frame_tree,
                &targets_resp,
                main_url,
                &seen_in_process,
                allowed_frame_ids,
                remaining_cap,
            )
        } else {
            Vec::new()
        };

        if child_frames.is_empty() && oopif_frames.is_empty() {
            return main_nodes;
        }

        let child_trees = fetch_child_frame_ax_trees_with_ids(&self.client, &child_frames).await;
        let mut merged_trees: Vec<(String, Vec<RawAxNode>)> =
            Vec::with_capacity(child_trees.len() + oopif_frames.len());

        for (frame_id, label, mut nodes) in child_trees {
            self.register_iframe_nodes(&frame_id, None, &mut nodes, observed)
                .await;
            merged_trees.push((label, nodes));
        }

        for (target_id, label) in oopif_frames {
            let Some(session_id) = self.attach_oopif_session(&target_id).await else {
                continue;
            };
            let Ok(payload) = self
                .client
                .call_in_session(Some(&session_id), "Accessibility.getFullAXTree", json!({}))
                .await
            else {
                debug!(
                    frame_id = %target_id,
                    "skipping OOPIF iframe whose Accessibility.getFullAXTree failed"
                );
                continue;
            };
            let mut nodes = parse_cdp_ax_tree(&payload);
            self.register_iframe_nodes(&target_id, Some(&session_id), &mut nodes, observed)
                .await;
            merged_trees.push((label, nodes));
        }

        merge_iframe_ax_nodes(main_nodes, merged_trees, include_text)
    }

    async fn resolve_hand_handle(
        &self,
        hand_id: &HandId,
        handle: &str,
    ) -> SahasraResult<ResolvedElement> {
        let resolved = self
            .snapshots
            .lock()
            .await
            .resolve_handle_for_hand(hand_id, handle, None)?;
        if resolved.node.role == "upload" {
            return Err(SahasraError::TargetNotActionable(
                "hidden file handle supports only upload".to_owned(),
            ));
        }
        Ok(resolved)
    }

    /// Execute one step of a daemon-managed batch, returning its snapshot revision.
    /// The caller collects page metadata once after the final step.
    pub async fn apply_action_step(
        &self,
        hand_id: &HandId,
        action: &ActKind,
        eval_results: &mut Vec<Value>,
    ) -> SahasraResult<u64> {
        self.ensure_open()?;
        action
            .validate_options()
            .map_err(|e| SahasraError::TargetNotActionable(e.to_owned()))?;
        self.execute_single_action(hand_id, action, eval_results)
            .await?;
        Ok(self.snapshots.lock().await.current_rev(hand_id))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one exhaustive arm per protocol action"
    )]
    async fn execute_single_action(
        &self,
        hand_id: &HandId,
        action: &ActKind,
        eval_results: &mut Vec<Value>,
    ) -> SahasraResult<()> {
        match action {
            ActKind::Navigate { url } => {
                self.navigate_raw(url).await?;
            }
            ActKind::Click { handle } => {
                self.execute_click_handle(hand_id, handle, ClickButton::Left, &[])
                    .await?;
            }
            ActKind::PointerClick {
                handle,
                button,
                modifiers,
            } => {
                self.execute_click_handle(hand_id, handle, *button, modifiers)
                    .await?;
            }
            ActKind::Drag {
                handle,
                target_handle,
            } => {
                self.execute_drag_handle(hand_id, handle, target_handle)
                    .await?;
            }
            ActKind::Type {
                handle,
                text,
                submit,
            } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_type_handle(hand_id, &resolved, text, *submit)
                    .await?;
            }
            ActKind::Fill { handle, text } => {
                self.execute_form_action(hand_id, handle, FormAction::Fill(text, FillRule::Exact))
                    .await?;
            }
            ActKind::FillDigits { handle, text } => {
                self.execute_form_action(hand_id, handle, FormAction::Fill(text, FillRule::Digits))
                    .await?;
            }
            ActKind::Clear { handle } => {
                self.execute_form_action(hand_id, handle, FormAction::Clear)
                    .await?;
            }
            ActKind::Check { handle } => {
                self.execute_form_action(hand_id, handle, FormAction::SetChecked(true))
                    .await?;
            }
            ActKind::Uncheck { handle } => {
                self.execute_form_action(hand_id, handle, FormAction::SetChecked(false))
                    .await?;
            }
            ActKind::Focus { handle } => {
                self.execute_form_action(hand_id, handle, FormAction::Focus)
                    .await?;
            }
            ActKind::DoubleClick { handle } => {
                self.execute_form_action(hand_id, handle, FormAction::DoubleClick)
                    .await?;
            }
            ActKind::Key { key } => {
                self.dispatch_key_action(key).await?;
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
            ActKind::Hover { handle } => self.execute_hover_handle(hand_id, handle).await?,
            ActKind::Select { handle, value } => {
                let resolved = self.resolve_hand_handle(hand_id, handle).await?;
                self.execute_select_handle(hand_id, &resolved, value)
                    .await?;
            }
            ActKind::Scroll {
                handle,
                delta_x,
                delta_y,
            } => {
                self.execute_scroll_action(hand_id, handle.as_deref(), *delta_x, *delta_y)
                    .await?;
            }
            ActKind::WaitForText {
                text,
                absent,
                timeout_ms,
            } => {
                self.wait_for_text(text, *absent, *timeout_ms).await?;
            }
            ActKind::WaitForValue {
                handle,
                text,
                stable_ms,
                timeout_ms,
            } => {
                self.wait_for_value(hand_id, handle, text, *stable_ms, *timeout_ms)
                    .await?;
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
                self.upload_from_snapshot(hand_id, handle, files).await?;
            }
        }
        Ok(())
    }

    async fn dispatch_pointer_batch(&self, events: &[PointerInputEvent]) -> SahasraResult<()> {
        if events.is_empty() {
            return Ok(());
        }
        self.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "pointer input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        let calls: Vec<(&str, Value)> = events
            .iter()
            .map(|ev| ("Input.dispatchMouseEvent", pointer_event_to_cdp_params(ev)))
            .collect();
        self.client.call_pipelined(&calls).await?;
        Ok(())
    }

    fn ensure_keyboard_input(&self) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "keyboard input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }
        Ok(())
    }

    async fn dispatch_key_action(&self, key: &str) -> SahasraResult<()> {
        let events = parse_key_action(key)?;
        let guard = Arc::clone(&self.keyboard_input).lock_owned().await;
        self.ensure_keyboard_input()?;
        self.dispatch_key_events_locked(events, guard).await
    }

    async fn dispatch_key_events_locked(
        &self,
        events: Vec<KeyInputEvent>,
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> SahasraResult<()> {
        let mut calls = key_event_calls(&events);
        if let Some(index) = events.iter().position(|event| {
            event.kind == KeyEventKind::RawKeyDown
                && event.modifiers == META_KEY_MASK
                && event.key == "a"
        }) && self.keyboard_runs_on_macos().await
        {
            // macOS normally supplies this editing command through its native key bindings.
            // CDP dispatches directly to Chromium, so attach it to the actual keydown.
            calls[index].1["commands"] = json!(["selectAll"]);
        }
        let client = Arc::clone(&self.client);
        // Once dispatch begins, keep the lock until the release events have been sent,
        // even if the caller drops its action future during a CDP round trip.
        tokio::spawn(async move {
            let _guard = guard;
            let result = client.call_pipelined(&calls).await;
            if result.is_err() && !client.is_closed() {
                // The failed burst cannot tell us which releases Chrome applied.
                let releases: Vec<_> = events
                    .iter()
                    .filter(|event| event.kind == KeyEventKind::Up)
                    .map(key_event_call)
                    .collect();
                if let Err(err) = client.call_pipelined(&releases).await {
                    debug!("CDP key release retry failed: {err}");
                }
            }
            result.map(|_| ())
        })
        .await
        .map_err(|err| SahasraError::Internal(format!("key dispatch task failed: {err}")))?
    }

    async fn keyboard_runs_on_macos(&self) -> bool {
        self.browser_is_macos
            .get_or_try_init(|| async {
                let version = self.client.call("Browser.getVersion", json!({})).await?;
                Ok::<_, SahasraError>(
                    version["userAgent"]
                        .as_str()
                        .is_some_and(|agent| agent.contains("(Macintosh;")),
                )
            })
            .await
            .copied()
            .unwrap_or(false)
    }

    pub(crate) async fn type_text(&self, text: &str, submit: bool) -> SahasraResult<()> {
        let _guard = self.keyboard_input.lock().await;
        self.ensure_keyboard_input()?;
        self.type_text_locked(text, submit).await
    }

    async fn type_text_locked(&self, text: &str, submit: bool) -> SahasraResult<()> {
        if self.insert_text_supported.load(Ordering::Relaxed) {
            let calls = build_insert_text_cdp_calls(text, submit);
            if calls.is_empty() {
                return Ok(());
            }
            match self.client.call_pipelined(&calls).await {
                Ok(_) => return Ok(()),
                Err(err) if is_cdp_method_unsupported_err(&err) => {
                    debug!(
                        "Input.insertText unsupported ({err}); falling back to Input.dispatchKeyEvent"
                    );
                    self.insert_text_supported.store(false, Ordering::Relaxed);
                }
                Err(err) => return Err(err),
            }
        }

        self.type_text_via_key_events(text, submit).await
    }

    async fn type_text_via_key_events(&self, text: &str, submit: bool) -> SahasraResult<()> {
        let extra = usize::from(submit) * 2;
        let mut events = Vec::with_capacity(text.chars().count() * 2 + extra);
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' || ch == '\n' {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                events.push(KeyInputEvent::key_down("Enter"));
                events.push(KeyInputEvent::key_up("Enter"));
                continue;
            }
            let s = ch.to_string();
            let mut down = KeyInputEvent::key_down(&s);
            down.text = Some(s.clone());
            events.push(down);
            events.push(KeyInputEvent::key_up(&s));
        }
        if submit {
            events.push(KeyInputEvent::key_down("Enter"));
            events.push(KeyInputEvent::key_up("Enter"));
        }
        self.client
            .call_pipelined(&key_event_calls(&events))
            .await?;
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
        let (frame_id, loader_id) = self.navigate_raw(url).await?;
        let (actual_url, title) = self.fetch_url_and_title().await;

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
        let scoped_selector = req
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut observed_documents = HashMap::new();
        let mut upload_bindings = Vec::new();
        let document_id;

        let (url, title, raw_nodes) = match (scoped_selector, req.include_iframes) {
            (Some(selector), false) => {
                let ((url, title), ax_res, obj_res) = tokio::join!(
                    self.fetch_url_and_title(),
                    self.client.call("Accessibility.getFullAXTree", json!({})),
                    self.resolve_selector_object_id(selector, "snapshot"),
                );
                let object_id = obj_res?;
                let ax_payload = ax_res?;
                document_id = ax_document_id(&ax_payload);
                let nodes = self
                    .capture_scoped_ax_nodes(selector, &object_id, &ax_payload)
                    .await?;
                Self::remember_handle_document(&mut observed_documents, &ax_payload, &nodes);
                (url, title, nodes)
            }
            (None, false) => {
                let ((url, title, has_files), ax_res) = tokio::join!(
                    self.fetch_metadata(SNAPSHOT_METADATA_EXPR),
                    self.client.call("Accessibility.getFullAXTree", json!({})),
                );
                let ax_payload = ax_res?;
                document_id = ax_document_id(&ax_payload);
                let (nodes, bindings) = self.unscoped_nodes(&ax_payload, &url, has_files).await;
                upload_bindings = bindings;
                Self::remember_handle_document(&mut observed_documents, &ax_payload, &nodes);
                (url, title, nodes)
            }
            (Some(selector), true) => {
                let ((url, title), ax_res, obj_res, frame_tree_res) = tokio::join!(
                    self.fetch_url_and_title(),
                    self.client.call("Accessibility.getFullAXTree", json!({})),
                    self.resolve_selector_object_id(selector, "snapshot"),
                    self.client.call("Page.getFrameTree", json!({})),
                );
                let object_id = obj_res?;
                let ax_payload = ax_res?;
                document_id = ax_document_id(&ax_payload);
                let (main_nodes, scoped_frame_ids) = self
                    .capture_scoped_ax_nodes_and_frame_ids(selector, &object_id, &ax_payload)
                    .await?;
                Self::remember_handle_document(&mut observed_documents, &ax_payload, &main_nodes);
                let merged = self
                    .merge_child_frame_trees(
                        main_nodes,
                        &url,
                        frame_tree_res,
                        Some(&scoped_frame_ids),
                        req.include_text,
                        &mut observed_documents,
                    )
                    .await;
                (url, title, merged)
            }
            (None, true) => {
                let ((url, title, has_files), ax_res, frame_tree_res) = tokio::join!(
                    self.fetch_metadata(SNAPSHOT_METADATA_EXPR),
                    self.client.call("Accessibility.getFullAXTree", json!({})),
                    self.client.call("Page.getFrameTree", json!({})),
                );
                let ax_payload = ax_res?;
                document_id = ax_document_id(&ax_payload);
                let (main_nodes, bindings) =
                    self.unscoped_nodes(&ax_payload, &url, has_files).await;
                upload_bindings = bindings;
                Self::remember_handle_document(&mut observed_documents, &ax_payload, &main_nodes);
                let merged = self
                    .merge_child_frame_trees(
                        main_nodes,
                        &url,
                        frame_tree_res,
                        None,
                        req.include_text,
                        &mut observed_documents,
                    )
                    .await;
                (url, title, merged)
            }
        };

        let (snapshots, response) = self
            .commit_snapshot(hand_id, req, document_id, (&url, &title, &raw_nodes))
            .await;
        self.update_handle_documents(&snapshots, observed_documents)
            .await;
        self.remember_hidden_uploads(&snapshots, &response, upload_bindings)
            .await;
        Ok(response)
    }

    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse> {
        self.ensure_open()?;
        // Direct BrowserDriver users do not necessarily go through the daemon.
        // Check the entire request before any earlier action can change the page.
        for action in &req.actions {
            action
                .validate_options()
                .map_err(|e| SahasraError::TargetNotActionable(e.to_owned()))?;
        }
        let mut applied = 0usize;
        let mut eval_results = Vec::new();

        for action in &req.actions {
            self.execute_single_action(hand_id, action, &mut eval_results)
                .await?;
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
        let (url_res, cookie_res, ls_res) = tokio::join!(
            self.current_url(),
            self.client.call("Network.getCookies", json!({})),
            self.evaluate_js(
                "(() => { try { return JSON.stringify(Object.fromEntries(Object.entries(window.localStorage))); } catch (_) { return '{}'; } })()",
            ),
        );

        let url = match url_res {
            Ok(u) => u,
            Err(_) => self.last_url.lock().await.clone(),
        };
        let cookies = parse_cdp_cookies(&cookie_res?);
        let local_storage = match ls_res {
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

        let current_url = match (!snapshot.cookies.is_empty(), !snapshot.url.is_empty()) {
            (true, true) => {
                let cdp_cookies: Vec<Value> =
                    snapshot.cookies.iter().map(cookie_to_cdp_param).collect();
                let (cookie_res, url_res) = tokio::join!(
                    self.client
                        .call("Network.setCookies", json!({ "cookies": cdp_cookies })),
                    self.current_url(),
                );
                cookie_res?;
                Some(url_res.unwrap_or_default())
            }
            (true, false) => {
                let cdp_cookies: Vec<Value> =
                    snapshot.cookies.iter().map(cookie_to_cdp_param).collect();
                self.client
                    .call("Network.setCookies", json!({ "cookies": cdp_cookies }))
                    .await?;
                None
            }
            (false, true) => Some(self.current_url().await.unwrap_or_default()),
            (false, false) => None,
        };

        if let Some(current) = current_url
            && current != snapshot.url
        {
            self.navigate(&snapshot.url).await?;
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

        // A target has one CDP screencast. Serialize the protocol calls too:
        // a late stop from a departed viewer must not interrupt a newer start.
        let mut active = self.screencast.lock().await;
        self.ensure_open()?;
        if let ScreencastState::Streaming(session) = &*active
            && session.config == cfg
            && let Some(frames) = session.frames.upgrade()
        {
            return Ok(frames.subscribe());
        }
        if !matches!(*active, ScreencastState::Idle) {
            self.stop_cdp_screencast(&mut active).await?;
        }

        let (frame_tx, frame_rx) = broadcast::channel(SCREENCAST_BROADCAST_CAPACITY);
        let frames = frame_tx.downgrade();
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
            let mut viewport = ScreencastViewport::default();
            loop {
                match events_rx.recv().await {
                    Ok(evt) if evt.method == "Page.screencastFrame" => {
                        if let Some(mut frame) =
                            parse_screencast_frame(&evt.params, &forward_format)
                        {
                            frame_seq = frame_seq.saturating_add(1);
                            frame.frame_id = frame_seq;
                            let session_id = frame.session_id;
                            viewport.apply(&ack_client, &mut frame).await;
                            let _ = frame_tx.send(frame);

                            if !ack_client.is_closed()
                                && let Err(err) = ack_client
                                    .call_uninterrupted(
                                        None,
                                        "Page.screencastFrameAck",
                                        json!({ "sessionId": session_id }),
                                        ack_client.default_timeout,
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
                    Ok(evt)
                        if evt.session_id.is_none()
                            && (evt.method == "Page.frameResized"
                                || (evt.method == "Page.frameNavigated"
                                    && evt.params["frame"]["parentId"].is_null())) =>
                    {
                        viewport = ScreencastViewport::default();
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        viewport = ScreencastViewport::default();
                        debug!("screencast event listener lagged by {skipped} events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let session = ScreencastSession {
            config: cfg,
            frames,
            forwarder,
        };
        let cfg = &session.config;
        *active = ScreencastState::NeedsStop;
        self.client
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
            .await?;

        *active = ScreencastState::Streaming(session);
        Ok(frame_rx)
    }

    async fn stop_screencast(&self) -> SahasraResult<()> {
        let mut active = self.screencast.lock().await;
        self.stop_cdp_screencast(&mut active).await
    }

    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()> {
        self.ensure_open()?;
        if !self.capabilities.supports_input_dispatch {
            return Err(SahasraError::ProtocolError(format!(
                "pointer input dispatch is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }

        self.client
            .call(
                "Input.dispatchMouseEvent",
                pointer_event_to_cdp_params(&event),
            )
            .await?;
        Ok(())
    }

    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()> {
        let _guard = self.keyboard_input.lock().await;
        self.ensure_keyboard_input()?;

        self.client
            .call("Input.dispatchKeyEvent", key_event_to_cdp_params(&event))
            .await?;
        Ok(())
    }

    async fn capture_screenshot(
        &self,
        hand_id: &HandId,
        req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        self.ensure_open()?;
        let (format, mime_type) = normalize_screenshot_format(&req.format)?;

        let mut params = Map::new();
        params.insert("format".to_owned(), json!(format));
        if format == "jpeg" || format == "webp" {
            let quality = req.quality.unwrap_or(80).min(100);
            params.insert("quality".to_owned(), json!(quality));
        }

        let mut clip_fallback_dims: Option<(u32, u32)> = None;
        if let Some(sel) = req
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let encoded_sel = serde_json::to_string(sel).map_err(|err| {
                SahasraError::ProtocolError(format!("failed to serialize CSS selector: {err}"))
            })?;
            let expr = format!(
                "(() => {{ const el = document.querySelector({encoded_sel}); if (!el) return null; const r = el.getBoundingClientRect(); return {{ x: r.left + (window.scrollX || 0), y: r.top + (window.scrollY || 0), width: r.width, height: r.height }}; }})()"
            );
            let rect = self.evaluate_js(&expr).await?;
            if rect.is_null() {
                return Err(SahasraError::ProtocolError(format!(
                    "screenshot selector `{sel}` matched no element"
                )));
            }
            let x = rect.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = rect.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let width = rect.get("width").and_then(Value::as_f64).unwrap_or(0.0);
            let height = rect.get("height").and_then(Value::as_f64).unwrap_or(0.0);
            let (clip_x, clip_y, clip_w, clip_h) =
                compute_screenshot_clip(sel, x, y, width, height)?;
            clip_fallback_dims = Some((f64_to_u32(clip_w), f64_to_u32(clip_h)));
            params.insert(
                "clip".to_owned(),
                json!({
                    "x": clip_x,
                    "y": clip_y,
                    "width": clip_w,
                    "height": clip_h,
                    "scale": 1,
                }),
            );
            params.insert("captureBeyondViewport".to_owned(), json!(true));
        } else if req.full_page {
            params.insert("captureBeyondViewport".to_owned(), json!(true));
        }

        let res = self
            .client
            .call("Page.captureScreenshot", Value::Object(params))
            .await?;
        let data_b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                SahasraError::ProtocolError(
                    "Page.captureScreenshot response missing `data` field".to_owned(),
                )
            })?
            .to_owned();

        let (byte_len, parsed_dims) = match decode_base64(&data_b64) {
            Some(bytes) => {
                let dims = parse_image_dimensions(format, &bytes);
                (bytes.len(), dims)
            }
            None => (base64_decoded_len_fallback(&data_b64), None),
        };

        let (width, height) = if let Some(dims) = parsed_dims {
            dims
        } else if let Some(clip_dims) = clip_fallback_dims {
            clip_dims
        } else {
            self.fetch_viewport_dimensions().await.unwrap_or((0, 0))
        };

        Ok(ScreenshotResponse {
            hand_id: hand_id.clone(),
            format: format.to_owned(),
            mime_type: mime_type.to_owned(),
            width,
            height,
            byte_len,
            data_b64,
        })
    }

    async fn console_logs(
        &self,
        hand_id: &HandId,
        query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        self.ensure_open()?;
        let mut store = self.devtools_logs.lock().map_err(|_| {
            SahasraError::ProtocolError("console log buffer lock poisoned".to_owned())
        })?;
        Ok(store.query_console(hand_id, query))
    }

    async fn network_logs(
        &self,
        hand_id: &HandId,
        query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        self.ensure_open()?;
        let mut store = self.devtools_logs.lock().map_err(|_| {
            SahasraError::ProtocolError("network log buffer lock poisoned".to_owned())
        })?;
        Ok(store.query_network(hand_id, query))
    }

    async fn network_detail(
        &self,
        hand_id: &HandId,
        query: &NetworkDetailQuery,
        access: &dyn NetworkBodyAccess,
    ) -> SahasraResult<NetworkDetailResponse> {
        self.inspect_network_request(hand_id, query, access).await
    }

    async fn capture_pdf(
        &self,
        hand_id: &HandId,
        req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        self.ensure_open()?;
        validate_pdf_request(req)?;

        let mut params = Map::new();
        params.insert("landscape".to_owned(), json!(req.landscape));
        params.insert("printBackground".to_owned(), json!(req.print_background));
        params.insert(
            "preferCSSPageSize".to_owned(),
            json!(req.prefer_css_page_size),
        );
        params.insert("transferMode".to_owned(), json!("ReturnAsBase64"));
        if let Some(scale) = req.scale {
            params.insert("scale".to_owned(), json!(scale));
        }
        if let Some(ranges) = req
            .page_ranges
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params.insert("pageRanges".to_owned(), json!(ranges));
        }

        let res = self
            .client
            .call("Page.printToPDF", Value::Object(params))
            .await?;
        let data_b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                SahasraError::ProtocolError(
                    "Page.printToPDF response missing `data` field".to_owned(),
                )
            })?
            .to_owned();
        let byte_len = decode_base64(&data_b64).map_or_else(
            || base64_decoded_len_fallback(&data_b64),
            |bytes| bytes.len(),
        );

        Ok(PdfExportResponse {
            hand_id: hand_id.clone(),
            mime_type: "application/pdf".to_owned(),
            byte_len,
            data_b64,
        })
    }

    async fn close(&self) -> SahasraResult<()> {
        self.client.detach_devtools_store();
        self.closed.store(true, Ordering::SeqCst);
        *self.screencast.lock().await = ScreencastState::Idle;
        self.client.close().await
    }
}

impl ChromiumCdpDriver {
    /// Release one viewer. Only stop the current capture when nobody is
    /// listening to it, including during a grid-to-focus handoff.
    pub async fn release_screencast(
        &self,
        receiver: broadcast::Receiver<ScreencastFrameData>,
    ) -> SahasraResult<()> {
        drop(receiver);
        let mut active = self.screencast.lock().await;
        let ScreencastState::Streaming(session) = &*active else {
            return Ok(());
        };
        if let Some(frames) = session.frames.upgrade()
            && frames.receiver_count() != 0
        {
            return Ok(());
        }
        self.stop_cdp_screencast(&mut active).await
    }

    async fn stop_cdp_screencast(&self, active: &mut ScreencastState) -> SahasraResult<()> {
        *active = ScreencastState::NeedsStop;
        if !self.closed.load(Ordering::SeqCst) && !self.client.is_closed() {
            // Stream cleanup never resolves, dismisses or interacts with a
            // pending JavaScript dialog. Ordinary page calls remain blocked.
            self.client
                .call_uninterrupted(
                    None,
                    "Page.stopScreencast",
                    json!({}),
                    self.client.default_timeout.min(Duration::from_secs(2)),
                )
                .await?;
        }
        *active = ScreencastState::Idle;
        Ok(())
    }

    async fn fetch_viewport_dimensions(&self) -> Option<(u32, u32)> {
        let val = self
            .evaluate_js("({w:window.innerWidth||0,h:window.innerHeight||0})")
            .await
            .ok()?;
        let w = val.get("w").and_then(Value::as_f64).map(f64_to_u32)?;
        let h = val.get("h").and_then(Value::as_f64).map(f64_to_u32)?;
        Some((w, h))
    }
}

fn pointer_event_to_cdp_params(event: &PointerInputEvent) -> Value {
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
    Value::Object(params)
}

fn key_event_to_cdp_params(event: &KeyInputEvent) -> Value {
    let mut params = Map::new();
    params.insert("type".to_owned(), json!(event.kind.as_cdp_type()));
    params.insert("key".to_owned(), json!(event.key));
    params.insert("modifiers".to_owned(), json!(event.modifiers));
    if let Some(code) = &event.code {
        params.insert("code".to_owned(), json!(code));
        let location = match code.as_str() {
            "AltLeft" | "ControlLeft" | "MetaLeft" | "ShiftLeft" => Some(1),
            "AltRight" | "ControlRight" | "MetaRight" | "ShiftRight" => Some(2),
            _ => None,
        };
        if let Some(location) = location {
            params.insert("location".to_owned(), json!(location));
        }
    }
    if let Some(text) = &event.text {
        params.insert("text".to_owned(), json!(text));
    }
    if let Some(vk) = event.windows_virtual_key_code {
        params.insert("windowsVirtualKeyCode".to_owned(), json!(vk));
    }
    Value::Object(params)
}

fn key_event_call(event: &KeyInputEvent) -> (&'static str, Value) {
    ("Input.dispatchKeyEvent", key_event_to_cdp_params(event))
}

fn key_event_calls(events: &[KeyInputEvent]) -> Vec<(&'static str, Value)> {
    events.iter().map(key_event_call).collect()
}

fn build_insert_text_cdp_calls(text: &str, submit: bool) -> Vec<(&'static str, Value)> {
    let mut calls: Vec<(&'static str, Value)> = Vec::new();
    let mut run = String::new();
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if !run.is_empty() {
                calls.push((
                    "Input.insertText",
                    json!({ "text": std::mem::take(&mut run) }),
                ));
            }
            calls.push((
                "Input.dispatchKeyEvent",
                key_event_to_cdp_params(&KeyInputEvent::key_down("Enter")),
            ));
            calls.push((
                "Input.dispatchKeyEvent",
                key_event_to_cdp_params(&KeyInputEvent::key_up("Enter")),
            ));
        } else {
            run.push(ch);
        }
    }

    if !run.is_empty() {
        calls.push(("Input.insertText", json!({ "text": run })));
    }
    if submit {
        calls.push((
            "Input.dispatchKeyEvent",
            key_event_to_cdp_params(&KeyInputEvent::key_down("Enter")),
        ));
        calls.push((
            "Input.dispatchKeyEvent",
            key_event_to_cdp_params(&KeyInputEvent::key_up("Enter")),
        ));
    }
    calls
}

fn compute_screenshot_clip(
    sel: &str,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> SahasraResult<(f64, f64, f64, f64)> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return Err(SahasraError::ProtocolError(format!(
            "screenshot selector `{sel}` has non-finite bounds ({x}, {y}, {width}x{height})"
        )));
    }
    if width <= 0.0 || height <= 0.0 {
        return Err(SahasraError::ProtocolError(format!(
            "screenshot selector `{sel}` has zero area ({width}x{height})"
        )));
    }
    let clip_x = x.max(0.0);
    let clip_y = y.max(0.0);
    let clip_w = (x + width) - clip_x;
    let clip_h = (y + height) - clip_y;
    if clip_w <= 0.0 || clip_h <= 0.0 {
        return Err(SahasraError::ProtocolError(format!(
            "screenshot selector `{sel}` lies completely outside document bounds (x={x}, y={y}, width={width}, height={height})"
        )));
    }
    Ok((clip_x, clip_y, clip_w, clip_h))
}

fn extract_box_model_origin(val: &Value) -> Option<(f64, f64)> {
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
    let min_x = xs.into_iter().reduce(f64::min)?;
    let min_y = ys.into_iter().reduce(f64::min)?;
    (min_x.is_finite() && min_y.is_finite()).then_some((min_x, min_y))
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

// Some Chrome builds report the downscaled encoder surface in deviceWidth/Height.
// Takeover input uses CSS pixels. Query once per shared producer and refresh on
// geometry changes, including resizes that preserve the preview's aspect ratio.
#[derive(Default)]
struct ScreencastViewport {
    source: Option<(u32, u32, u64)>,
    dimensions: Option<(u32, u32)>,
    retry_after: Option<Instant>,
}

impl ScreencastViewport {
    async fn apply(&mut self, client: &CdpClient, frame: &mut ScreencastFrameData) {
        let key = (frame.width, frame.height, frame.device_scale.to_bits());
        if self.source != Some(key) || self.retry_after.is_some_and(|t| Instant::now() >= t) {
            self.source = Some(key);
            self.dimensions = client
                .call_with_timeout(
                    "Page.getLayoutMetrics",
                    json!({}),
                    Duration::from_millis(250),
                )
                .await
                .ok()
                .and_then(|metrics| {
                    let viewport = metrics
                        .get("cssVisualViewport")
                        .or_else(|| metrics.get("visualViewport"))?;
                    let width = f64_to_u32(viewport.get("clientWidth")?.as_f64()?);
                    let height = f64_to_u32(viewport.get("clientHeight")?.as_f64()?);
                    (width > 0 && height > 0).then_some((width, height))
                });
            // Older targets and pending dialogs may not provide layout metrics.
            // Retain the protocol's own dimensions and avoid probing every frame.
            self.retry_after = self
                .dimensions
                .is_none()
                .then(|| Instant::now() + Duration::from_secs(1));
        }
        if let Some((width, height)) = self.dimensions {
            frame.width = width;
            frame.height = height;
        }
    }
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

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn extract_runtime_timestamp_ms(field: Option<&Value>) -> u64 {
    if let Some(ts) = field.and_then(Value::as_f64)
        && ts.is_finite()
        && ts > 0.0
    {
        return ts.round() as u64;
    }
    now_epoch_ms()
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn compute_network_duration_ms(
    start: Option<&(Option<f64>, Instant)>,
    end_monotonic_secs: Option<f64>,
) -> Option<u64> {
    let (start_mono, start_instant) = start?;
    if let (Some(s), Some(e)) = (*start_mono, end_monotonic_secs)
        && s.is_finite()
        && e.is_finite()
        && e >= s
    {
        return f64_seconds_to_ms(e - s);
    }
    u64::try_from(start_instant.elapsed().as_millis()).ok()
}

fn extract_first_stack_frame(stack_trace: Option<&Value>) -> (Option<String>, Option<u32>) {
    let Some(frame) = stack_trace
        .and_then(|st| st.get("callFrames"))
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
    else {
        return (None, None);
    };
    let url = frame
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let line = frame
        .get("lineNumber")
        .and_then(Value::as_i64)
        .and_then(|n| u32::try_from(n).ok());
    (url, line)
}

fn format_cdp_remote_object(arg: &Value) -> String {
    if let Some(val) = arg.get("value") {
        return match val {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".to_owned(),
            other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
        };
    }
    if let Some(unserializable) = arg
        .get("unserializableValue")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return unserializable.to_owned();
    }
    if let Some(desc) = arg
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return desc.to_owned();
    }
    if arg.get("type").and_then(Value::as_str) == Some("undefined") {
        return "undefined".to_owned();
    }
    if let Some(class_name) = arg
        .get("className")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return class_name.to_owned();
    }
    arg.get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn extract_eval_exception_message(exc: &Value) -> &str {
    exc.get("exception")
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            exc.get("exception")
                .and_then(|e| e.get("value"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            exc.get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("JavaScript evaluation threw an exception")
}

pub(crate) fn is_stale_dom_node_error(err: &SahasraError) -> bool {
    let SahasraError::ProtocolError(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("no node with given id")
        || lower.contains("could not find node with given id")
        || lower.contains("node is detached")
        || lower.contains("does not belong to the document")
        || lower.contains("could not compute box model")
        || lower.contains("node does not have a layout object")
        || lower.contains("cannot compute content quads")
}

fn is_cdp_method_unsupported_err(err: &SahasraError) -> bool {
    let SahasraError::ProtocolError(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("-32601")
        || lower.contains("method not found")
        || lower.contains("wasn't found")
        || lower.contains("unknown method")
}

/// The selector is a JSON string literal. Keep the default predicate unchanged for CDP peers.
pub(crate) fn selector_wait_expression(
    encoded: &str,
    state: sahasra_core::SelectorState,
) -> String {
    use sahasra_core::SelectorState;
    match state {
        SelectorState::Attached => format!("Boolean(document.querySelector({encoded}))"),
        SelectorState::Detached => format!("!document.querySelector({encoded})"),
        SelectorState::Visible | SelectorState::Hidden => {
            // Check every match: a hidden template often precedes the rendered element.
            let negate = if state == SelectorState::Hidden {
                "!"
            } else {
                ""
            };
            format!(
                "{negate}Array.from(document.querySelectorAll({encoded})).some(el => \
                 getComputedStyle(el).visibility === 'visible' && \
                 Array.from(el.getClientRects()).some(r => r.width > 0 && r.height > 0))"
            )
        }
    }
}

pub(crate) fn is_cdp_selector_syntax_error(err: &SahasraError) -> bool {
    let SahasraError::ProtocolError(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("syntaxerror") || lower.contains("not a valid selector")
}

pub(crate) fn collect_dom_subtree_backend_ids(node: &Value, out: &mut HashSet<i64>) {
    if let Some(id) = node.get("backendNodeId").and_then(Value::as_i64) {
        out.insert(id);
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_dom_subtree_backend_ids(child, out);
        }
    }
    if let Some(shadow_roots) = node.get("shadowRoots").and_then(Value::as_array) {
        for root in shadow_roots {
            collect_dom_subtree_backend_ids(root, out);
        }
    }
}

pub(crate) fn collect_dom_subtree_frame_ids(node: &Value, out: &mut HashSet<String>) {
    if let Some(fid) = node
        .get("frameId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert(fid.to_owned());
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_dom_subtree_frame_ids(child, out);
        }
    }
    if let Some(shadow_roots) = node.get("shadowRoots").and_then(Value::as_array) {
        for root in shadow_roots {
            collect_dom_subtree_frame_ids(root, out);
        }
    }
}

fn ax_document_id(payload: &Value) -> Option<i64> {
    let root = payload["nodes"].as_array()?.first()?;
    if root["role"]["value"] == "RootWebArea" {
        root["backendDOMNodeId"].as_i64()
    } else {
        None
    }
}

pub(crate) fn collect_matching_backend_ids(
    nodes: &[RawAxNode],
    target_role: &str,
    target_name: &str,
) -> Vec<i64> {
    let mut matches = Vec::new();
    for node in nodes {
        if node.hidden || node.ignored {
            continue;
        }
        let Some(backend_id) = node.backend_dom_node_id else {
            continue;
        };
        if canonical_ax_role(&node.role).eq_ignore_ascii_case(target_role)
            && canonical_ax_text(&node.name) == target_name
            && !matches.contains(&backend_id)
        {
            matches.push(backend_id);
        }
    }
    matches
}

pub(crate) fn collect_child_frames_from_frame_tree(
    frame_tree_resp: &Value,
    main_url: &str,
    allowed_frame_ids: Option<&HashSet<String>>,
) -> Vec<(String, String)> {
    let Some(root_children) = frame_tree_resp
        .get("frameTree")
        .and_then(|ft| ft.get("childFrames"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let main_authority = extract_url_authority(main_url);
    let mut queue: VecDeque<(&Value, bool)> = root_children
        .iter()
        .map(|child| (child, allowed_frame_ids.is_none()))
        .collect();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut collected: Vec<(String, String)> = Vec::new();

    while let Some((entry, ancestor_allowed)) = queue.pop_front() {
        if collected.len() >= MAX_IFRAMES_PER_SNAPSHOT {
            break;
        }
        let frame = entry.get("frame");
        let frame_id = frame
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let is_allowed = match (ancestor_allowed, allowed_frame_ids, frame_id) {
            (true, _, _) => true,
            (false, Some(allowed), Some(fid)) => allowed.contains(fid),
            _ => false,
        };

        if is_allowed
            && let Some(fid) = frame_id
            && seen_ids.insert(fid.to_owned())
        {
            let label = compact_iframe_label(
                frame.unwrap_or(&Value::Null),
                main_authority,
                collected.len() + 1,
            );
            collected.push((fid.to_owned(), label));
        }

        if let Some(sub_children) = entry.get("childFrames").and_then(Value::as_array) {
            for sub in sub_children {
                queue.push_back((sub, is_allowed));
            }
        }
    }

    collected
}

fn extract_url_authority(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let no_frag = rest.split_once('#').map_or(rest, |(b, _)| b);
    let no_query = no_frag.split_once('?').map_or(no_frag, |(b, _)| b);
    let authority = no_query.split_once('/').map_or(no_query, |(a, _)| a);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    (!host_port.is_empty()).then_some(host_port)
}

fn compact_iframe_label(frame: &Value, main_authority: Option<&str>, index: usize) -> String {
    if let Some(name) = frame
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return truncate_frame_label(name, 64);
    }

    if let Some(url) = frame
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if url.eq_ignore_ascii_case("about:srcdoc") {
            return "srcdoc".to_owned();
        }
        if url.eq_ignore_ascii_case("about:blank") {
            return "blank".to_owned();
        }
        if url
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            return "data".to_owned();
        }
        if let Some(rest) = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
        {
            let no_frag = rest.split_once('#').map_or(rest, |(b, _)| b);
            let no_query = no_frag.split_once('?').map_or(no_frag, |(b, _)| b);
            let (authority, path) = match no_query.find('/') {
                Some(idx) => (&no_query[..idx], &no_query[idx..]),
                None => (no_query, "/"),
            };
            let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
            let same_origin = main_authority.is_some_and(|m| m.eq_ignore_ascii_case(host_port));
            if same_origin && path != "/" {
                return truncate_frame_label(path, 64);
            }
            if !host_port.is_empty() {
                if path != "/" {
                    return truncate_frame_label(&format!("{host_port}{path}"), 64);
                }
                return truncate_frame_label(host_port, 64);
            }
        }
        return truncate_frame_label(url, 64);
    }

    format!("iframe-{index}")
}

fn truncate_frame_label(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        input.to_owned()
    } else {
        input.chars().take(max_chars).collect()
    }
}

fn encode_oopif_backend_node_id(oopif_idx: i64, real_backend_id: i64) -> i64 {
    oopif_idx
        .saturating_mul(1_000_000_000)
        .saturating_add(real_backend_id.abs())
        .saturating_neg()
}

fn collect_frame_parent_map(
    frame_tree_resp: &Value,
    targets_resp: Option<&Value>,
) -> Option<(String, HashMap<String, String>)> {
    let root = frame_tree_resp.get("frameTree")?;
    let main_id = root
        .get("frame")
        .and_then(|f| f.get("id"))
        .and_then(Value::as_str)?
        .to_owned();

    let mut parent_map: HashMap<String, String> = HashMap::new();
    let mut queue: VecDeque<&Value> = VecDeque::new();
    queue.push_back(root);
    while let Some(entry) = queue.pop_front() {
        let Some(entry_id) = entry
            .get("frame")
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if let Some(children) = entry.get("childFrames").and_then(Value::as_array) {
            for child in children {
                if let Some(child_id) = child
                    .get("frame")
                    .and_then(|f| f.get("id"))
                    .and_then(Value::as_str)
                {
                    parent_map.insert(child_id.to_owned(), entry_id.to_owned());
                    queue.push_back(child);
                }
            }
        }
    }

    if let Some(targets) = targets_resp
        .and_then(|t| t.get("targetInfos"))
        .and_then(Value::as_array)
    {
        for info in targets {
            if info.get("type").and_then(Value::as_str) != Some("iframe") {
                continue;
            }
            let Some(target_id) = info
                .get("targetId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(parent_id) = info
                .get("parentFrameId")
                .or_else(|| info.get("parentId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            parent_map
                .entry(target_id.to_owned())
                .or_insert_with(|| parent_id.to_owned());
        }
    }

    Some((main_id, parent_map))
}

/// Returns `(frame_id, parent_frame_id)` pairs ordered from outermost child frame down to
/// `target_frame_id` (inclusive), combining both in-process `Page.getFrameTree` frames
/// and out-of-process (`type: "iframe"`) OOPIF targets.
fn collect_frame_ancestor_pairs(
    frame_tree_resp: &Value,
    targets_resp: Option<&Value>,
    target_frame_id: &str,
) -> Option<Vec<(String, String)>> {
    let (main_id, parent_map) = collect_frame_parent_map(frame_tree_resp, targets_resp)?;
    if target_frame_id == main_id {
        return Some(Vec::new());
    }

    let mut chain = Vec::new();
    let mut cur = target_frame_id;
    let mut guard = 0usize;
    while cur != main_id && guard < MAX_IFRAMES_PER_SNAPSHOT {
        guard += 1;
        let parent = parent_map.get(cur)?;
        chain.push((cur.to_owned(), parent.clone()));
        cur = parent.as_str();
    }
    if cur != main_id {
        return None;
    }
    chain.reverse();
    Some(chain)
}

fn collect_oopif_frames_from_targets(
    frame_tree_resp: &Value,
    targets_resp: &Value,
    main_url: &str,
    already_seen: &HashSet<String>,
    allowed_frame_ids: Option<&HashSet<String>>,
    limit: usize,
) -> Vec<(String, String)> {
    let Some((main_id, parent_map)) = collect_frame_parent_map(frame_tree_resp, Some(targets_resp))
    else {
        return Vec::new();
    };
    let Some(targets) = targets_resp.get("targetInfos").and_then(Value::as_array) else {
        return Vec::new();
    };

    let main_authority = extract_url_authority(main_url);
    let mut collected = Vec::new();
    let mut seen: HashSet<String> = already_seen.clone();

    for info in targets {
        if collected.len() >= limit {
            break;
        }
        if info.get("type").and_then(Value::as_str) != Some("iframe") {
            continue;
        }
        let Some(target_id) = info
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if seen.contains(target_id) {
            continue;
        }

        // Verify this OOPIF target belongs to our page's frame tree (descends from `main_id`),
        // and when scoped (`allowed_frame_ids`), verify it or an ancestor is inside the scope.
        let mut cur = target_id;
        let mut guard = 0usize;
        let mut in_page = false;
        let mut in_scope = allowed_frame_ids.is_none();
        while guard < MAX_IFRAMES_PER_SNAPSHOT {
            guard += 1;
            if let Some(allowed) = allowed_frame_ids
                && allowed.contains(cur)
            {
                in_scope = true;
            }
            let Some(parent) = parent_map.get(cur) else {
                break;
            };
            if parent == &main_id {
                in_page = true;
                break;
            }
            cur = parent.as_str();
        }
        if !in_page || !in_scope {
            continue;
        }

        seen.insert(target_id.to_owned());
        let pseudo_frame = json!({
            "url": info.get("url").and_then(Value::as_str).unwrap_or_default(),
            "name": "",
        });
        let label = compact_iframe_label(
            &pseudo_frame,
            main_authority,
            already_seen.len() + collected.len() + 1,
        );
        collected.push((target_id.to_owned(), label));
    }

    collected
}

pub(crate) async fn fetch_child_frame_ax_trees(
    client: &CdpClient,
    child_frames: &[(String, String)],
) -> Vec<(String, Vec<RawAxNode>)> {
    fetch_child_frame_ax_trees_with_ids(client, child_frames)
        .await
        .into_iter()
        .map(|(_, label, nodes)| (label, nodes))
        .collect()
}

pub(crate) async fn fetch_child_frame_ax_trees_with_ids(
    client: &CdpClient,
    child_frames: &[(String, String)],
) -> Vec<(String, String, Vec<RawAxNode>)> {
    if child_frames.is_empty() {
        return Vec::new();
    }
    let futs = child_frames.iter().map(|(frame_id, label)| async move {
        match client
            .call(
                "Accessibility.getFullAXTree",
                json!({ "frameId": frame_id }),
            )
            .await
        {
            Ok(payload) => Some((frame_id.clone(), label.clone(), parse_cdp_ax_tree(&payload))),
            Err(err) => {
                debug!(
                    frame_id = %frame_id,
                    label = %label,
                    "skipping child iframe whose Accessibility.getFullAXTree failed: {err}"
                );
                None
            }
        }
    });
    join_all(futs).await.into_iter().flatten().collect()
}

pub(crate) async fn is_backend_node_connected(
    client: &CdpClient,
    backend_node_id: i64,
) -> Option<bool> {
    is_backend_node_connected_in_session(client, None, backend_node_id).await
}

async fn is_backend_node_connected_in_session(
    client: &CdpClient,
    session_id: Option<&str>,
    backend_node_id: i64,
) -> Option<bool> {
    let resolve_res = match client
        .call_in_session(
            session_id,
            "DOM.resolveNode",
            json!({ "backendNodeId": backend_node_id }),
        )
        .await
    {
        Ok(val) => val,
        Err(err) if is_stale_dom_node_error(&err) => return Some(false),
        Err(err) => {
            debug!("DOM.resolveNode unavailable for connectivity check: {err}");
            return None;
        }
    };

    let object_id = resolve_res
        .get("object")
        .and_then(|o| o.get("objectId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;

    let call_res = match client
        .call_in_session(
            session_id,
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": "function() { return Boolean(this && this.isConnected); }",
                "returnByValue": true,
            }),
        )
        .await
    {
        Ok(val) => val,
        Err(err) => {
            debug!("Runtime.callFunctionOn unavailable for connectivity check: {err}");
            return None;
        }
    };

    call_res
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_bool)
}

pub(crate) fn validate_and_canonicalize_upload_files(
    files: &[String],
) -> SahasraResult<Vec<String>> {
    if files.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "upload requires at least one file path".to_owned(),
        ));
    }
    let mut canonical = Vec::with_capacity(files.len());
    for raw in files {
        if raw.trim().is_empty() {
            return Err(SahasraError::InvalidConfig(
                "upload file path must not be empty".to_owned(),
            ));
        }
        let path = Path::new(raw);
        if !path.is_file() {
            return Err(SahasraError::InvalidConfig(format!(
                "upload file does not exist or is not a regular file: `{raw}`"
            )));
        }
        let resolved = std::fs::canonicalize(path).map_err(|err| {
            SahasraError::InvalidConfig(format!(
                "failed to canonicalize upload file `{raw}`: {err}"
            ))
        })?;
        let utf8 = resolved.to_str().ok_or_else(|| {
            SahasraError::InvalidConfig(format!(
                "upload file path is not valid UTF-8: `{}`",
                resolved.display()
            ))
        })?;
        canonical.push(utf8.to_owned());
    }
    Ok(canonical)
}

pub(crate) fn validate_and_format_upload_basenames(files: &[String]) -> SahasraResult<String> {
    if files.is_empty() {
        return Err(SahasraError::InvalidConfig(
            "upload requires at least one file path".to_owned(),
        ));
    }
    let mut names = Vec::with_capacity(files.len());
    for raw in files {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(SahasraError::InvalidConfig(
                "upload file path must not be empty".to_owned(),
            ));
        }
        let basename = Path::new(trimmed)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed);
        names.push(basename.to_owned());
    }
    Ok(names.join(", "))
}

pub(crate) fn validate_pdf_request(req: &PdfExportRequest) -> SahasraResult<()> {
    if let Some(scale) = req.scale
        && (!scale.is_finite() || !(PDF_MIN_SCALE..=PDF_MAX_SCALE).contains(&scale))
    {
        return Err(SahasraError::InvalidConfig(format!(
            "PDF export scale `{scale}` must be finite and within {PDF_MIN_SCALE}..={PDF_MAX_SCALE}"
        )));
    }
    Ok(())
}

pub(crate) fn filter_console_entries(
    entries: &VecDeque<ConsoleEntry>,
    query: &ConsoleQuery,
) -> Vec<ConsoleEntry> {
    let target_level = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut matched: Vec<ConsoleEntry> = entries
        .iter()
        .filter(|entry| {
            let Some(ref target) = target_level else {
                return true;
            };
            let lvl = entry.level.to_ascii_lowercase();
            match target.as_str() {
                "error" => lvl == "error" || lvl == "exception",
                "warning" | "warn" => lvl == "warn" || lvl == "warning",
                other => lvl == other,
            }
        })
        .cloned()
        .collect();

    if let Some(limit) = query.limit
        && matched.len() > limit
    {
        matched.drain(0..(matched.len() - limit));
    }
    matched
}

pub(crate) fn filter_network_entries(
    entries: &VecDeque<NetworkEntry>,
    query: &NetworkQuery,
) -> Vec<NetworkEntry> {
    let url_needle = query
        .url_contains
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut matched: Vec<NetworkEntry> = entries
        .iter()
        .filter(|entry| {
            if let Some(min_status) = query.status_min
                && entry.status.is_none_or(|s| s < min_status)
            {
                return false;
            }
            if let Some(ref needle) = url_needle
                && !entry.url.to_ascii_lowercase().contains(needle)
            {
                return false;
            }
            if query.failed_only && !(entry.failed || entry.status.is_some_and(|s| s >= 400)) {
                return false;
            }
            true
        })
        .cloned()
        .collect();

    if let Some(limit) = query.limit
        && matched.len() > limit
    {
        matched.drain(0..(matched.len() - limit));
    }
    matched
}

pub(crate) fn normalize_screenshot_format(
    format: &str,
) -> SahasraResult<(&'static str, &'static str)> {
    match format.trim().to_ascii_lowercase().as_str() {
        "png" => Ok(("png", "image/png")),
        "jpeg" => Ok(("jpeg", "image/jpeg")),
        "webp" => Ok(("webp", "image/webp")),
        other => Err(SahasraError::InvalidConfig(format!(
            "unsupported screenshot format `{other}` (expected `png`, `jpeg`, or `webp`)"
        ))),
    }
}

pub(crate) fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 4) * 3);
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut padding = 0usize;

    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding += 1;
            buf[len] = 0;
            len += 1;
        } else {
            if padding > 0 {
                return None;
            }
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => return None,
            };
            buf[len] = val;
            len += 1;
        }

        if len == 4 {
            if padding > 2 {
                return None;
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if padding < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if padding == 0 {
                out.push((buf[2] << 6) | buf[3]);
            }
            len = 0;
            padding = 0;
        }
    }

    if len != 0 {
        return None;
    }
    Some(out)
}

fn base64_decoded_len_fallback(input: &str) -> usize {
    let cleaned_len = input.bytes().filter(|b| !b.is_ascii_whitespace()).count();
    let pad = input
        .bytes()
        .rev()
        .filter(|b| !b.is_ascii_whitespace())
        .take_while(|&b| b == b'=')
        .count()
        .min(2);
    (cleaned_len / 4).saturating_mul(3).saturating_sub(pad)
}

pub(crate) fn parse_image_dimensions(format: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    match format {
        "png" => parse_png_dimensions(bytes),
        "jpeg" => parse_jpeg_dimensions(bytes),
        "webp" => parse_webp_dimensions(bytes),
        _ => None,
    }
}

fn parse_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width =
                (u32::from(bytes[24]) | (u32::from(bytes[25]) << 8) | (u32::from(bytes[26]) << 16))
                    + 1;
            let height =
                (u32::from(bytes[27]) | (u32::from(bytes[28]) << 8) | (u32::from(bytes[29]) << 16))
                    + 1;
            Some((width, height))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let width = (bits & 0x3FFF) + 1;
            let height = ((bits >> 14) & 0x3FFF) + 1;
            Some((width, height))
        }
        b"VP8 " => {
            if bytes.len() < 30 || bytes[23..26] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            Some((width, height))
        }
        _ => None,
    }
}

fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 1 < bytes.len() {
        while pos < bytes.len() && bytes[pos] != 0xFF {
            pos += 1;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) && seg_len >= 7
        {
            let height = u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]);
            let width = u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]);
            return Some((u32::from(width), u32::from(height)));
        }
        pos += seg_len;
    }
    None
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
        eval_expressions: Vec<String>,
        mouse_events: Vec<Value>,
        key_events: Vec<Value>,
        fail_shift_release_once: bool,
        user_agent: &'static str,
        screencast_acks: Vec<i64>,
        layout_metrics: Value,
    }

    fn handle_mock_cdp_eval(st: &mut MockCdpServerState, id: u64, expr: &str) -> Value {
        st.eval_expressions.push(expr.to_owned());
        if matches!(expr, URL_AND_TITLE_EXPR | SNAPSHOT_METADATA_EXPR) {
            json!({ "id": id, "result": { "result": { "value": { "u": st.url, "t": st.title } } } })
        } else if expr == "window.location.href" {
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

    fn handle_mock_key_event(st: &mut MockCdpServerState, id: u64, params: Value) -> Value {
        let fail_release = params["type"] == "keyUp"
            && params["key"] == "Shift"
            && std::mem::take(&mut st.fail_shift_release_once);
        if params.get("type").and_then(Value::as_str) == Some("keyDown")
            && let Some(t) = params.get("text").and_then(Value::as_str)
            && t != "\r"
        {
            st.promo_value.push_str(t);
        }
        st.key_events.push(params);
        if fail_release {
            json!({ "id": id, "error": { "code": -32000, "message": "Shift release failed" } })
        } else {
            json!({ "id": id, "result": {} })
        }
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
            | "Runtime.releaseObject"
            | "Page.bringToFront"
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
            "Browser.getVersion" => json!({ "id": id, "result": { "userAgent": st.user_agent } }),
            "Accessibility.getFullAXTree" => mock_ax_tree_response(st, id),
            "DOM.resolveNode" => json!({"id": id, "result": {"object": {"objectId": "node"}}}),
            "Runtime.callFunctionOn" if params["functionDeclaration"] == TYPE_TARGET_JS => json!({
                "id": id, "result": { "result": { "value": {"ready": true} } }
            }),
            "Runtime.callFunctionOn" if params["arguments"][0]["value"] == "pointer" => json!({
                "id": id, "result": { "result": { "value": {"value": true} } }
            }),

            "DOM.getBoxModel" => json!({
                "id": id,
                "result": { "model": { "content": [100.0, 200.0, 200.0, 200.0, 200.0, 240.0, 100.0, 240.0] } }
            }),
            "Input.dispatchMouseEvent" => {
                st.mouse_events.push(params);
                json!({ "id": id, "result": {} })
            }
            "Input.insertText" => {
                if let Some(t) = params.get("text").and_then(Value::as_str) {
                    st.promo_value.push_str(t);
                }
                st.key_events.push(params);
                json!({ "id": id, "result": {} })
            }
            "Input.dispatchKeyEvent" => handle_mock_key_event(st, id, params),
            "Network.getCookies" => json!({ "id": id, "result": { "cookies": st.cookies } }),
            "Network.setCookies" => {
                if let Some(arr) = params["cookies"].as_array() {
                    st.cookies = arr.clone();
                }
                json!({ "id": id, "result": {} })
            }
            "Page.getLayoutMetrics" if !st.layout_metrics.is_null() => {
                json!({ "id": id, "result": st.layout_metrics })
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
    async fn screencast_uses_css_viewport_even_when_preview_size_stays_fixed() {
        let state = Arc::new(Mutex::new(MockCdpServerState {
            layout_metrics: json!({
                "cssVisualViewport": {"clientWidth": 1280.0, "clientHeight": 720.0},
                "visualViewport": {"clientWidth": 640, "clientHeight": 360}
            }),
            ..Default::default()
        }));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let mut rx = driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await
            .unwrap();
        let emit = |method: &str, params: Value| {
            driver
                .client()
                .events_tx
                .send(CdpEvent {
                    method: method.to_owned(),
                    params,
                    session_id: None,
                })
                .unwrap();
        };
        for (seq, expected) in [(1, (1280, 720)), (2, (1280, 720)), (3, (1600, 900))] {
            if seq == 3 {
                state.lock().await.layout_metrics = json!({
                    "cssVisualViewport": {"clientWidth": 1600, "clientHeight": 900}
                });
                emit("Page.frameResized", json!({}));
            }
            if seq > 1 {
                emit(
                    "Page.screencastFrame",
                    json!({
                        "data": "FAKEJPEGBASE64==", "sessionId": 42,
                        "metadata": {"deviceWidth": 640, "deviceHeight": 360, "pageScaleFactor": 2}
                    }),
                );
            }
            let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(frame.frame_id, seq);
            assert_eq!((frame.width, frame.height), expected);
        }
        assert_eq!(
            state
                .lock()
                .await
                .recorded_methods
                .iter()
                .filter(|name| name.as_str() == "Page.getLayoutMetrics")
                .count(),
            2,
            "stable frames should share one layout query"
        );
        driver.release_screencast(rx).await.unwrap();
        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn overlapping_grid_subscriptions_start_one_producer() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let (left, right) = tokio::join!(
            driver.start_screencast(ScreencastConfig::grid_preset()),
            driver.start_screencast(ScreencastConfig::grid_preset()),
        );
        let (left, right) = (left.unwrap(), right.unwrap());
        assert_eq!(
            state
                .lock()
                .await
                .recorded_methods
                .iter()
                .filter(|name| name.as_str() == "Page.startScreencast")
                .count(),
            1,
        );
        assert!(left.same_channel(&right));
        driver.stop_screencast().await.unwrap();
        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn closing_superseded_grid_cannot_stop_focus_or_a_new_peer() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let grid = driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await
            .unwrap();
        let focus = driver
            .start_screencast(ScreencastConfig::focus_preset())
            .await
            .unwrap();
        assert!(!grid.same_channel(&focus));
        driver.release_screencast(grid).await.unwrap();
        let peer = driver
            .start_screencast(ScreencastConfig::focus_preset())
            .await
            .unwrap();
        assert!(peer.same_channel(&focus));
        let (first, last) = tokio::join!(
            driver.release_screencast(focus),
            driver.release_screencast(peer),
        );
        first.unwrap();
        last.unwrap();
        let commands: Vec<_> = state
            .lock()
            .await
            .recorded_methods
            .iter()
            .filter(|name| {
                matches!(
                    name.as_str(),
                    "Page.startScreencast" | "Page.stopScreencast"
                )
            })
            .cloned()
            .collect();
        assert_eq!(
            commands,
            [
                "Page.startScreencast",
                "Page.stopScreencast",
                "Page.startScreencast",
                "Page.stopScreencast",
            ]
        );
        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn cancelled_screencast_start_is_disarmed_before_retry() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        {
            // The mock already has the request queued but cannot send the
            // reply until the guard drops. Disconnect the first caller.
            let _block_response = state.lock().await;
            let mut start = driver.start_screencast(ScreencastConfig::grid_preset());
            assert!(futures_util::poll!(&mut start).is_pending());
        }
        let retry = driver
            .start_screencast(ScreencastConfig::focus_preset())
            .await
            .unwrap();
        let calls = state.lock().await.recorded_methods.clone();
        let commands: Vec<_> = calls
            .iter()
            .filter(|name| {
                matches!(
                    name.as_str(),
                    "Page.startScreencast" | "Page.stopScreencast"
                )
            })
            .map(String::as_str)
            .collect();
        assert_eq!(
            commands,
            [
                "Page.startScreencast",
                "Page.stopScreencast",
                "Page.startScreencast"
            ]
        );
        driver.release_screencast(retry).await.unwrap();
        driver.close().await.unwrap();
        server.abort();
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
                    selector: None,
                    include_iframes: false,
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

    #[tokio::test]
    async fn enable_core_domains_pipelines_all_five_domains_concurrently() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/page/barrier-enable");

        let received_methods = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::clone(&received_methods);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut reader) = ws.split();

            // Hold all 5 core domain enables until EVERY one has arrived before
            // replying to any; a sequential implementation would deadlock here.
            let mut buffered = Vec::with_capacity(5);
            while buffered.len() < 5 {
                let Some(Ok(Message::Text(text))) = reader.next().await else {
                    panic!("client closed before sending all 5 core domain enables");
                };
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                recorded.lock().await.push(method.clone());
                buffered.push((id, method));
            }

            for (id, method) in buffered {
                let resp = if method == "Accessibility.enable" {
                    // Simulate an unavailable optional domain; connect() must still succeed.
                    json!({
                        "id": id,
                        "error": { "code": -32601, "message": "optional domain unavailable" }
                    })
                } else {
                    json!({ "id": id, "result": {} })
                };
                sink.send(Message::Text(resp.to_string().into()))
                    .await
                    .unwrap();
            }

            // Keep connection alive until client closes cleanly.
            while let Some(Ok(msg)) = reader.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let driver =
            tokio::time::timeout(Duration::from_secs(2), ChromiumCdpDriver::connect(&ws_url))
                .await
                .expect("enable_core_domains must pipeline all 5 domain enables concurrently")
                .unwrap();

        let methods = received_methods.lock().await.clone();
        assert_eq!(methods.len(), 5);
        for expected in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Runtime.enable",
            "Network.enable",
        ] {
            assert!(
                methods.iter().any(|m| m == expected),
                "missing core domain `{expected}` in {methods:?}"
            );
        }

        driver.close().await.unwrap();
        server.await.unwrap();
    }

    #[derive(Debug, Default)]
    struct BarrierSnapshotState {
        url: String,
        title: String,
        fail_eval: bool,
        fail_ax_tree: bool,
        legacy_stub_mode: bool,
        eval_expressions: Vec<String>,
    }

    fn build_barrier_snapshot_response(
        st: &mut BarrierSnapshotState,
        id: u64,
        method: &str,
        params: &Value,
    ) -> Value {
        match method {
            "Page.navigate" => {
                let url = params["url"].as_str().unwrap().to_owned();
                st.url.clone_from(&url);
                st.title = format!("Title for {url}");
                json!({ "id": id, "result": { "frameId": "F1", "loaderId": "L1" } })
            }
            "Runtime.evaluate" => {
                let expr = params["expression"].as_str().unwrap_or_default();
                st.eval_expressions.push(expr.to_owned());
                if st.fail_eval {
                    return json!({
                        "id": id,
                        "result": { "exceptionDetails": { "text": "Eval temporarily unavailable" } }
                    });
                }
                if matches!(expr, URL_AND_TITLE_EXPR | SNAPSHOT_METADATA_EXPR) {
                    if st.legacy_stub_mode {
                        json!({ "id": id, "result": { "result": { "value": "ok" } } })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "value": { "u": st.url, "t": st.title } } }
                        })
                    }
                } else if expr == "window.location.href" {
                    json!({ "id": id, "result": { "result": { "value": st.url } } })
                } else if expr == "document.title" {
                    json!({ "id": id, "result": { "result": { "value": st.title } } })
                } else {
                    json!({ "id": id, "result": { "result": { "value": "ok" } } })
                }
            }
            "Accessibility.getFullAXTree" => {
                if st.fail_ax_tree {
                    json!({
                        "id": id,
                        "error": { "code": -32000, "message": "AXTree unavailable" }
                    })
                } else {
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
                                    "role": { "type": "role", "value": "paragraph" },
                                    "name": { "type": "computedString", "value": "Live events: 1" },
                                    "backendDOMNodeId": 201
                                },
                                {
                                    "nodeId": "3",
                                    "ignored": false,
                                    "role": { "type": "role", "value": "button" },
                                    "name": { "type": "computedString", "value": "Submit" },
                                    "backendDOMNodeId": 202,
                                    "properties": [
                                        { "name": "focusable", "value": { "type": "boolean", "value": true } }
                                    ]
                                }
                            ]
                        }
                    })
                }
            }
            _ => json!({ "id": id, "result": {} }),
        }
    }

    async fn spawn_barrier_snapshot_server(
        server_state: Arc<Mutex<BarrierSnapshotState>>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/page/barrier-snapshot");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut reader) = ws.split();

            let mut held_snapshot: Vec<(u64, String, Value)> = Vec::new();
            let mut barrier_armed = false;

            while let Some(Ok(msg)) = reader.next().await {
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                let params = req["params"].clone();

                if method == "Test.armSnapshotBarrier" {
                    barrier_armed = true;
                    sink.send(Message::Text(
                        json!({ "id": id, "result": { "armed": true } })
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                    continue;
                }

                if barrier_armed
                    && (method == "Runtime.evaluate" || method == "Accessibility.getFullAXTree")
                {
                    held_snapshot.push((id, method, params));
                    if held_snapshot.len() < 2 {
                        continue;
                    }
                    barrier_armed = false;
                    let batch = std::mem::take(&mut held_snapshot);
                    let mut st = server_state.lock().await;
                    let methods_seen: Vec<&str> =
                        batch.iter().map(|(_, m, _)| m.as_str()).collect();
                    assert!(
                        methods_seen.contains(&"Runtime.evaluate")
                            && methods_seen.contains(&"Accessibility.getFullAXTree"),
                        "expected concurrent Runtime.evaluate + Accessibility.getFullAXTree, got {methods_seen:?}"
                    );
                    for (req_id, req_method, req_params) in batch {
                        let resp = build_barrier_snapshot_response(
                            &mut st,
                            req_id,
                            &req_method,
                            &req_params,
                        );
                        sink.send(Message::Text(resp.to_string().into()))
                            .await
                            .unwrap();
                    }
                    continue;
                }

                let resp = {
                    let mut st = server_state.lock().await;
                    build_barrier_snapshot_response(&mut st, id, &method, &params)
                };
                sink.send(Message::Text(resp.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        (ws_url, server)
    }

    #[tokio::test]
    async fn fetch_url_and_title_coalesces_navigate_and_parallelizes_snapshot() {
        let state = Arc::new(Mutex::new(BarrierSnapshotState::default()));
        let (ws_url, server) = spawn_barrier_snapshot_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h9");

        // 1. navigate() coalesces URL + title into 1 Runtime.evaluate call.
        let nav = driver
            .navigate("https://fast.example.com/spa")
            .await
            .unwrap();
        assert_eq!(nav.url, "https://fast.example.com/spa");
        assert_eq!(nav.title, "Title for https://fast.example.com/spa");
        assert_eq!(
            state.lock().await.eval_expressions,
            vec![URL_AND_TITLE_EXPR.to_owned()]
        );

        // 2. snapshot() pipelines fetch_url_and_title() + Accessibility.getFullAXTree concurrently.
        driver
            .client()
            .call("Test.armSnapshotBarrier", json!({}))
            .await
            .unwrap();
        let snap = tokio::time::timeout(
            Duration::from_secs(2),
            driver.snapshot(
                &hand,
                &SnapshotRequest {
                    mode: SnapshotMode::Full,
                    since_rev: None,
                    max_nodes: None,
                    include_text: true,
                    selector: None,
                    include_iframes: false,
                },
            ),
        )
        .await
        .expect("snapshot must run fetch_url_and_title and getFullAXTree concurrently")
        .unwrap();
        assert_eq!(snap.url, "https://fast.example.com/spa");
        assert_eq!(snap.title, "Title for https://fast.example.com/spa");
        assert!(
            snap.text.contains("Live events: 1"),
            "include_text=true must preserve paragraph text, got:\n{}",
            snap.text
        );
        assert_eq!(
            state.lock().await.eval_expressions,
            vec![
                URL_AND_TITLE_EXPR.to_owned(),
                SNAPSHOT_METADATA_EXPR.to_owned()
            ]
        );

        // 3. Eval failure falls back to cached last_url/last_title without failing snapshot.
        state.lock().await.fail_eval = true;
        let cached_snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(cached_snap.url, "https://fast.example.com/spa");
        assert_eq!(cached_snap.title, "Title for https://fast.example.com/spa");

        // 4. getFullAXTree failure still propagates ProtocolError.
        {
            let mut st = state.lock().await;
            st.fail_eval = false;
            st.fail_ax_tree = true;
        }
        let ax_err = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap_err();
        assert!(ax_err.to_string().contains("AXTree unavailable"));

        // 5. Legacy stub endpoint fallback resolves URL/title when coalesced eval returns `"ok"`.
        {
            let mut st = state.lock().await;
            st.fail_ax_tree = false;
            st.legacy_stub_mode = true;
            st.url = "https://legacy.example.com/page".to_owned();
            st.title = "Legacy Mock Title".to_owned();
        }
        let legacy_snap = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        assert_eq!(legacy_snap.url, "https://legacy.example.com/page");
        assert_eq!(legacy_snap.title, "Legacy Mock Title");

        driver.close().await.unwrap();
        server.await.unwrap();
    }

    async fn spawn_burst_barrier_server(
        server_state: Arc<Mutex<MockCdpServerState>>,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/page/barrier-act");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut reader) = ws.split();

            let mut expected_burst: Option<(String, usize)> = None;
            let mut held_burst: Vec<(u64, String, Value)> = Vec::new();

            while let Some(Ok(msg)) = reader.next().await {
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let req: Value = serde_json::from_str(text.as_str()).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                let params = req["params"].clone();

                if method == "Test.armBurstBarrier" {
                    let target_method = params["method"].as_str().unwrap().to_owned();
                    let count = usize::try_from(params["count"].as_u64().unwrap()).unwrap();
                    expected_burst = Some((target_method, count));
                    sink.send(Message::Text(
                        json!({ "id": id, "result": {} }).to_string().into(),
                    ))
                    .await
                    .unwrap();
                    continue;
                }

                if let Some((ref target_method, count)) = expected_burst
                    && params["type"] != "mouseMoved"
                    && (target_method == &method
                        || target_method
                            .strip_suffix('*')
                            .is_some_and(|prefix| method.starts_with(prefix)))
                {
                    held_burst.push((id, method, params));
                    if held_burst.len() < count {
                        continue;
                    }
                    expected_burst = None;
                    let batch = std::mem::take(&mut held_burst);
                    for (req_id, req_method, req_params) in batch {
                        let (resp, _) = {
                            let mut st = server_state.lock().await;
                            handle_mock_cdp_method(&mut st, req_id, &req_method, req_params)
                        };
                        sink.send(Message::Text(resp.to_string().into()))
                            .await
                            .unwrap();
                    }
                    continue;
                }

                let (resp, _) = {
                    let mut st = server_state.lock().await;
                    handle_mock_cdp_method(&mut st, id, &method, params)
                };
                sink.send(Message::Text(resp.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        (ws_url, server)
    }

    async fn arm_burst_barrier(driver: &ChromiumCdpDriver, method: &str, count: usize) {
        driver
            .client()
            .call(
                "Test.armBurstBarrier",
                json!({ "method": method, "count": count }),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn key_action_supplies_macos_select_all_only_for_meta() {
        for (user_agent, expected) in [
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
                json!(["selectAll"]),
            ),
            ("Mozilla/5.0 (X11; Linux x86_64)", Value::Null),
        ] {
            let state = Arc::new(Mutex::new(MockCdpServerState {
                user_agent,
                ..Default::default()
            }));
            let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
            let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();

            driver.dispatch_key_action("Cmd+A").await.unwrap();
            driver.dispatch_key_action("Ctrl+A").await.unwrap();
            {
                let state = state.lock().await;
                let events = &state.key_events;
                assert_eq!(events[1]["commands"], expected);
                assert!(events[2].get("commands").is_none());
                assert!(events[5].get("commands").is_none());
                assert_eq!(events[5]["modifiers"], 2);
            }

            driver.close().await.unwrap();
            server.abort();
        }
    }

    #[tokio::test]
    async fn key_action_retries_releases_after_a_cdp_error() {
        let state = Arc::new(Mutex::new(MockCdpServerState {
            fail_shift_release_once: true,
            ..Default::default()
        }));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();

        let error = driver.dispatch_key_action("Shift+Tab").await.unwrap_err();
        assert!(error.to_string().contains("Shift release failed"));
        driver.dispatch_key_action("x").await.unwrap();

        let st = state.lock().await;
        let events: Vec<_> = st
            .key_events
            .iter()
            .map(|e| {
                (
                    e["type"].as_str().unwrap(),
                    e["key"].as_str().unwrap(),
                    e["modifiers"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            events,
            [
                ("rawKeyDown", "Shift", 8),
                ("rawKeyDown", "Tab", 8),
                ("keyUp", "Tab", 8),
                ("keyUp", "Shift", 0),
                ("keyUp", "Tab", 8),
                ("keyUp", "Shift", 0),
                ("keyDown", "x", 0),
                ("keyUp", "x", 0),
            ]
        );
        assert_eq!(st.key_events[0]["location"], 1);
        assert_eq!(st.key_events[6]["text"], "x");
        assert!(st.key_events[7].get("text").is_none());
        drop(st);

        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn handle_document_cache_tracks_active_handles_across_partial_and_full_captures() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(state).await;
        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h1");
        let field = |id, label: &str| RawAxNode {
            role: "textbox".to_owned(),
            name: label.to_owned(),
            value: None,
            states: crate::axtree::AxStates::default(),
            table: crate::axtree::TableLayout::default(),
            focusable: true,
            hidden: false,
            ignored: false,
            backend_dom_node_id: Some(id),
            bounds: None,
        };
        let mut snapshots = driver.snapshots.lock().await;
        snapshots.capture(
            &hand,
            "about:blank",
            "",
            &[field(1, "First")],
            &SnapshotRequest::default(),
        );
        driver
            .update_handle_documents(&snapshots, [(1, 100), (99, 100)])
            .await;
        assert_eq!(
            *driver.handle_documents.lock().await,
            HashMap::from([(1, 100)])
        );

        snapshots.capture(
            &hand,
            "about:blank",
            "",
            &[field(2, "Second"), field(3, "Truncated")],
            &SnapshotRequest {
                max_nodes: Some(1),
                ..SnapshotRequest::default()
            },
        );
        driver
            .update_handle_documents(&snapshots, [(2, 100), (3, 100)])
            .await;
        assert_eq!(
            *driver.handle_documents.lock().await,
            HashMap::from([(1, 100), (2, 100)])
        );

        for id in 3..20 {
            snapshots.capture(
                &hand,
                "about:blank",
                "",
                &[field(id, "Replacement")],
                &SnapshotRequest::default(),
            );
            driver
                .update_handle_documents(&snapshots, [(id, 100)])
                .await;
            assert_eq!(
                *driver.handle_documents.lock().await,
                HashMap::from([(id, 100)])
            );
        }
        drop(snapshots);
        driver.close().await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn act_pipelines_type_click_and_key_in_fifo_bursts() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_burst_barrier_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h10");
        driver
            .navigate("https://shop.example.com/checkout")
            .await
            .unwrap();
        let _ = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();

        // 1. Type verifies focus between Input.insertText and the Enter down/up burst.
        arm_burst_barrier(&driver, "Input.dispatchKeyEvent", 2).await;
        let type_req = ActRequest {
            actions: vec![ActKind::Type {
                handle: "@h10:e2".to_owned(),
                text: "SAVE10".to_owned(),
                submit: true,
            }],
        };
        let type_out = tokio::time::timeout(Duration::from_secs(2), driver.act(&hand, &type_req))
            .await
            .expect("type must pipeline the Enter down/up pair after rechecking focus")
            .unwrap();
        assert_eq!(type_out.applied, 1);
        {
            let st = state.lock().await;
            assert_eq!(st.promo_value, "SAVE10");
            assert_eq!(st.key_events.len(), 3);
            assert_eq!(st.key_events[0]["text"], "SAVE10");
            assert_eq!(st.key_events[1]["type"], "keyDown");
            assert_eq!(st.key_events[1]["key"], "Enter");
            assert_eq!(st.key_events[2]["type"], "keyUp");
            assert_eq!(st.key_events[2]["key"], "Enter");
            let insertion = st
                .recorded_methods
                .iter()
                .position(|m| m == "Input.insertText")
                .unwrap();
            let enter = st
                .recorded_methods
                .iter()
                .position(|m| m == "Input.dispatchKeyEvent")
                .unwrap();
            assert!(
                st.recorded_methods[insertion + 1..enter]
                    .iter()
                    .any(|m| m == "Runtime.callFunctionOn")
            );
        }

        // 2. Recheck after the move, then pipeline mouse-down and mouse-up together.
        arm_burst_barrier(&driver, "Input.dispatchMouseEvent", 2).await;
        let click_req = ActRequest {
            actions: vec![ActKind::Click {
                handle: "@h10:e3".to_owned(),
            }],
        };
        let click_out = tokio::time::timeout(Duration::from_secs(2), driver.act(&hand, &click_req))
            .await
            .expect("button press and release must be pipelined after hit testing")
            .unwrap();
        assert_eq!(click_out.applied, 1);
        {
            let st = state.lock().await;
            let types: Vec<&str> = st
                .mouse_events
                .iter()
                .filter_map(|e| e["type"].as_str())
                .collect();
            assert_eq!(types, vec!["mouseMoved", "mousePressed", "mouseReleased"]);
        }

        // 3. Key pipelines keyDown + keyUp in 1 FIFO burst.
        arm_burst_barrier(&driver, "Input.dispatchKeyEvent", 2).await;
        let key_req = ActRequest {
            actions: vec![ActKind::Key {
                key: "Tab".to_owned(),
            }],
        };
        let key_out = tokio::time::timeout(Duration::from_secs(2), driver.act(&hand, &key_req))
            .await
            .expect("ActKind::Key must pipeline keyDown + keyUp concurrently")
            .unwrap();
        assert_eq!(key_out.applied, 1);

        driver.close().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn act_batch_fetches_url_once_preserves_eval_results_and_chunks_long_type() {
        let state = Arc::new(Mutex::new(MockCdpServerState::default()));
        let (ws_url, server) = spawn_mock_cdp_server(Arc::clone(&state)).await;

        let driver = ChromiumCdpDriver::connect(&ws_url).await.unwrap();
        let hand = HandId::new("h11");

        // Multi-step batch with Navigate + Eval fetches final URL only ONCE at end of act()
        // and preserves eval_results accurately.
        state.lock().await.eval_expressions.clear();
        let batch_res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![
                        ActKind::Navigate {
                            url: "https://shop.example.com/step-2".to_owned(),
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
        assert_eq!(batch_res.applied, 3);
        assert_eq!(batch_res.url, "https://shop.example.com/step-2");
        assert_eq!(
            batch_res.eval_results,
            vec![json!(2), json!("Title for https://shop.example.com/step-2")]
        );
        assert_eq!(
            state.lock().await.eval_expressions,
            vec![
                "1 + 1".to_owned(),
                "document.title".to_owned(),
                "window.location.href".to_owned(),
            ],
            "mid-batch Navigate must not perform extra URL/title evals; final URL fetched once at end"
        );

        // Long Type (> PIPELINE_CHUNK_SIZE events) chunks cleanly in strict character order.
        let _ = driver
            .snapshot(&hand, &SnapshotRequest::default())
            .await
            .unwrap();
        state.lock().await.promo_value.clear();
        let long_text = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcd"; // 40 chars = 80 events > 64
        let long_res = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Type {
                        handle: "@h11:e2".to_owned(),
                        text: long_text.to_owned(),
                        submit: false,
                    }],
                },
            )
            .await
            .unwrap();
        assert_eq!(long_res.applied, 1);
        assert_eq!(state.lock().await.promo_value, long_text);

        driver.close().await.unwrap();
        server.abort();
    }
}
