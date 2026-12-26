//! Shared Control Plane HTTP, WebSocket, and MCP Data Transfer Objects.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::commercial::Edition;
use crate::config::SwarmTaskSpec;
use crate::domain::{BrowserEngine, EngineMode, HandId, HandState, InteractionMode};
use crate::error::{ErrorCode, SahasraError};
use crate::ext::AuditRecord;

fn default_enclave_name() -> String {
    "default".to_owned()
}

/// Navigation action executed by `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigateAction {
    #[default]
    Goto,
    Back,
    Forward,
    Reload,
}

impl NavigateAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Goto => "goto",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Reload => "reload",
        }
    }
}

/// Request DTO for `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NavigateRequest {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub action: NavigateAction,
}

/// Response DTO for `POST /v1/hands/{id}/navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigateResponse {
    pub hand_id: HandId,
    pub url: String,
    pub title: String,
    pub snapshot_rev: u64,
}

/// Structured error payload nested inside [`ApiEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<Box<crate::ExecutionProgress>>,
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub retryable: bool,
}

impl From<&SahasraError> for ApiErrorBody {
    fn from(err: &SahasraError) -> Self {
        Self {
            code: err.code(),
            execution: match err {
                SahasraError::ExecutionFailed { progress, .. } => Some(progress.clone()),
                _ => None,
            },
            message: err.to_string(),
            hint: err.hint(),
            retryable: err.is_retryable(),
        }
    }
}

/// Canonical JSON envelope for all `/v1/*` control-plane HTTP and CLI `--json` responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiEnvelope<T> {
    pub ok: bool,
    pub data: Option<T>,
    pub error: Option<ApiErrorBody>,
}

impl<T> ApiEnvelope<T> {
    /// Constructs a successful response envelope wrapping `data`.
    pub const fn ok(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    /// Constructs a failure response envelope from a [`SahasraError`].
    pub fn err(err: &SahasraError) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(ApiErrorBody::from(err)),
        }
    }
}

/// Response DTO for `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub pid: u32,
    pub uptime_secs: u64,
    pub edition: Edition,
    pub active_hands: usize,
    pub total_rss_mb: u64,
    pub max_ram_mb: u64,
    pub socket_path: String,
    /// Active browser execution driver (`"chromium"` or `"simulated"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

/// Request DTO for `POST /v1/hands` and MCP `hand_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateHandRequest {
    pub name: String,
    #[serde(default = "default_enclave_name")]
    pub enclave: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub engine_mode: EngineMode,
    /// Explicit driver selection. When absent, the daemon selects a driver for the mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<BrowserEngine>,
    #[serde(default)]
    pub interaction_mode: InteractionMode,
}

/// Compact AXTree snapshot retrieval mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotMode {
    /// Complete pruned accessibility tree with `@hN:eM` handles.
    #[default]
    Full,
    /// Incremental delta relative to `since_rev` or previous cursor.
    Diff,
}

fn default_wait_timeout_ms() -> u64 {
    5_000
}

fn default_screenshot_format() -> String {
    "png".to_owned()
}

/// Request DTO for `POST /v1/hands/{id}/snapshot` and MCP `hand_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SnapshotRequest {
    #[serde(default)]
    pub mode: SnapshotMode,
    #[serde(default)]
    pub since_rev: Option<u64>,
    #[serde(default)]
    pub max_nodes: Option<usize>,
    /// When `true`, retain visible non-redundant text/paragraph nodes (e.g. `<p>`,
    /// `blockquote`, `StaticText`) in addition to interactive controls and semantic landmarks.
    /// Defaults to `false` for maximum compact AXTree token reduction.
    #[serde(default)]
    pub include_text: bool,
    /// Optional CSS selector scoping the snapshot subtree (e.g. `#main`, `form.checkout`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// When `true`, traverse child iframes via `Page.getFrameTree` + per-frame AXTree
    /// and inline their interactive elements into the compact snapshot. Defaults to `false`
    /// to preserve single-RTT hot-path latency.
    #[serde(default)]
    pub include_iframes: bool,
}

/// A missing property and an explicit false state have different meanings in AX.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AxStates {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<CheckedState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expanded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readonly: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value", into = "serde_json::Value")]
pub enum CheckedState {
    False,
    True,
    Mixed,
}

impl AxStates {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde skip_serializing_if takes &T
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl From<CheckedState> for serde_json::Value {
    fn from(state: CheckedState) -> Self {
        match state {
            CheckedState::True => Self::Bool(true),
            CheckedState::False => Self::Bool(false),
            CheckedState::Mixed => Self::String("mixed".into()),
        }
    }
}

impl TryFrom<serde_json::Value> for CheckedState {
    type Error = &'static str;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        match value {
            serde_json::Value::Bool(true) => Ok(Self::True),
            serde_json::Value::Bool(false) => Ok(Self::False),
            serde_json::Value::String(s) if s == "mixed" => Ok(Self::Mixed),
            _ => Err("checked must be a boolean or mixed"),
        }
    }
}

/// Single interactive or semantically significant node inside a compact snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotNode {
    pub handle: String,
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub focusable: bool,
    #[serde(default, skip_serializing_if = "AxStates::is_empty")]
    pub states: AxStates,
}

/// Response DTO for `POST /v1/hands/{id}/snapshot` and MCP `hand_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotResponse {
    pub hand_id: HandId,
    pub rev: u64,
    pub url: String,
    pub title: String,
    pub changed: bool,
    pub mode: SnapshotMode,
    pub nodes: Vec<SnapshotNode>,
    pub removed_handles: Vec<String>,
    pub text: String,
}

/// Completion condition for a selector wait. The default preserves the original wire format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectorState {
    /// At least one matching element exists, regardless of visibility.
    #[default]
    Attached,
    /// No matching element exists.
    Detached,
    /// At least one matching element has a visible, nonempty layout box.
    Visible,
    /// No match has a visible, nonempty layout box. This includes absence.
    Hidden,
}

impl SelectorState {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde skip_serializing_if takes &T
    fn is_attached(&self) -> bool {
        matches!(self, Self::Attached)
    }
}

impl std::str::FromStr for SelectorState {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "attached" => Ok(Self::Attached),
            "detached" => Ok(Self::Detached),
            "visible" => Ok(Self::Visible),
            "hidden" => Ok(Self::Hidden),
            _ => Err("selector state must be attached, detached, visible or hidden"),
        }
    }
}

/// Button for a trusted pointer action. A separate wire variant prevents older
/// daemons from silently downgrading a right click to a primary click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickButton {
    #[default]
    Left,
    Middle,
    Right,
}

/// Modifier set attached to the pointer events, without changing the user's keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClickModifier {
    #[serde(alias = "alt")]
    Alt,
    #[serde(alias = "Control", alias = "ctrl", alias = "control")]
    Ctrl,
    #[serde(alias = "meta")]
    Meta,
    #[serde(alias = "shift")]
    Shift,
}

impl ClickModifier {
    /// CDP Input domain bit mask.
    pub const fn bit(self) -> u8 {
        match self {
            Self::Alt => 1,
            Self::Ctrl => 2,
            Self::Meta => 4,
            Self::Shift => 8,
        }
    }
}

/// Atomic browser action step used in `hand_act`, `hand_batch`, and Swarm manifests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActKind {
    Navigate {
        url: String,
    },
    Click {
        handle: String,
    },
    PointerClick {
        handle: String,
        #[serde(default)]
        button: ClickButton,
        #[serde(default)]
        modifiers: Vec<ClickModifier>,
    },
    /// Drags from one snapshot element to another with the left mouse button.
    Drag {
        handle: String,
        target_handle: String,
    },
    Type {
        handle: String,
        text: String,
        #[serde(default)]
        submit: bool,
    },
    /// Replaces the contents of an editable text control.
    Fill {
        handle: String,
        text: String,
    },
    /// Explicitly allow a phone formatter to add separators to ASCII digits.
    FillDigits {
        handle: String,
        text: String,
    },
    /// Verify a value on the original control, optionally across a stability window.
    WaitForValue {
        handle: String,
        text: String,
        #[serde(default)]
        stable_ms: u64,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    /// Removes all contents of an editable text control.
    Clear {
        handle: String,
    },
    /// Checks a native checkbox or radio button if it is unchecked.
    Check {
        handle: String,
    },
    /// Unchecks a native checkbox if it is checked.
    Uncheck {
        handle: String,
    },
    /// Moves keyboard focus to a focusable element.
    Focus {
        handle: String,
    },
    /// Dispatches a left-button double click on an element.
    DoubleClick {
        handle: String,
    },
    Key {
        key: String,
    },
    WaitMs {
        ms: u64,
    },
    Eval {
        expression: String,
    },
    /// Moves the pointer over an element handle to trigger hover menus or tooltips.
    Hover {
        handle: String,
    },
    /// Selects an option by value or visible label inside a `<select>` handle.
    Select {
        handle: String,
        value: String,
    },
    /// Scrolls the viewport or a target element handle by `(delta_x, delta_y)` pixels.
    Scroll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
    },
    /// Waits until `text` appears (or disappears when `absent = true`) on the page.
    WaitForText {
        text: String,
        #[serde(default)]
        absent: bool,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    /// Waits until the current page URL contains `pattern`.
    WaitForUrl {
        pattern: String,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    /// Waits for a CSS selector to reach the requested state.
    WaitForSelector {
        selector: String,
        #[serde(default, skip_serializing_if = "SelectorState::is_attached")]
        state: SelectorState,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    /// Attaches one or more local file paths to an `<input type="file">` handle.
    Upload {
        handle: String,
        files: Vec<String>,
    },
}

impl ActKind {
    /// Validate options for the whole batch before any earlier step can have side effects.
    pub fn validate_options(&self) -> Result<(), &'static str> {
        match self {
            Self::Click { handle }
            | Self::Type { handle, .. }
            | Self::PointerClick { handle, .. }
            | Self::FillDigits { handle, .. }
            | Self::WaitForValue { handle, .. }
                if handle.trim().is_empty() =>
            {
                Err("an element handle is required")
            }
            Self::PointerClick {
                button, modifiers, ..
            } => {
                if *button != ClickButton::Left && !modifiers.is_empty() {
                    return Err("only primary clicks support modifiers");
                }
                let mut mask = 0;
                for modifier in modifiers {
                    if mask & modifier.bit() != 0 {
                        return Err("duplicate click modifier");
                    }
                    mask |= modifier.bit();
                }
                Ok(())
            }
            Self::FillDigits { text, .. }
                if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Err("digit normalization requires non-empty ASCII digits")
            }
            Self::WaitForValue {
                stable_ms,
                timeout_ms,
                ..
            } if !(50..=30_000).contains(timeout_ms) || stable_ms >= timeout_ms => {
                Err("wait_for_value requires 50..=30000 ms timeout and a shorter stability window")
            }
            _ => Ok(()),
        }
    }
}

/// Single browser console message or uncaught exception captured on a Hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// Filter parameters for `GET /v1/hands/{id}/console`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConsoleQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default)]
    pub clear: bool,
}

/// Response DTO for `GET /v1/hands/{id}/console` and MCP `hand_inspect(kind="console")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLogResponse {
    pub hand_id: HandId,
    pub entries: Vec<ConsoleEntry>,
    pub total_captured: usize,
}

/// Single HTTP/Fetch/XHR network transaction captured on a Hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkEntry {
    pub request_id: String,
    pub method: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
    pub timestamp_ms: u64,
}

/// Filter parameters for `GET /v1/hands/{id}/network`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_contains: Option<String>,
    #[serde(default)]
    pub failed_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default)]
    pub clear: bool,
}

/// Response DTO for `GET /v1/hands/{id}/network` and MCP `hand_inspect(kind="network")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkLogResponse {
    pub hand_id: HandId,
    pub entries: Vec<NetworkEntry>,
    pub total_captured: usize,
}

/// Request DTO for `POST /v1/hands/{id}/screenshot` and MCP `hand_inspect(kind="screenshot")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotRequest {
    #[serde(default)]
    pub full_page: bool,
    #[serde(default = "default_screenshot_format")]
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

impl Default for ScreenshotRequest {
    fn default() -> Self {
        Self {
            full_page: false,
            format: default_screenshot_format(),
            quality: None,
            selector: None,
        }
    }
}

/// Response DTO for `POST /v1/hands/{id}/screenshot` and MCP `hand_inspect(kind="screenshot")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotResponse {
    pub hand_id: HandId,
    pub format: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
    pub data_b64: String,
}

fn default_true() -> bool {
    true
}

/// Request DTO for `POST /v1/hands/{id}/pdf` and MCP `hand_inspect(kind="pdf")`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfExportRequest {
    #[serde(default)]
    pub landscape: bool,
    #[serde(default = "default_true")]
    pub print_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_ranges: Option<String>,
    #[serde(default)]
    pub prefer_css_page_size: bool,
}

impl Default for PdfExportRequest {
    fn default() -> Self {
        Self {
            landscape: false,
            print_background: true,
            scale: None,
            page_ranges: None,
            prefer_css_page_size: false,
        }
    }
}

/// Response DTO for `POST /v1/hands/{id}/pdf` and MCP `hand_inspect(kind="pdf")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfExportResponse {
    pub hand_id: HandId,
    pub mime_type: String,
    pub byte_len: usize,
    pub data_b64: String,
}

/// Request DTO for `POST /v1/hands/{id}/act` and `POST /v1/hands/{id}/batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActRequest {
    pub actions: Vec<ActKind>,
}

/// Response DTO for `POST /v1/hands/{id}/act` and `POST /v1/hands/{id}/batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActResponse {
    pub hand_id: HandId,
    pub applied: usize,
    pub url: String,
    pub snapshot_rev: u64,
    /// Ordered JavaScript evaluation results returned by any [`ActKind::Eval`] steps in the request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eval_results: Vec<serde_json::Value>,
}

/// Request DTO for `POST /v1/hands/{id}/takeover`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TakeoverRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// Request DTO for `POST /v1/swarms` and MCP `swarm_run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmRunRequest {
    pub concurrency: usize,
    #[serde(default = "default_enclave_name", alias = "default_enclave")]
    pub enclave: String,
    pub tasks: Vec<SwarmTaskSpec>,
}

/// Lifecycle state of an individual task within a Swarm run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmTaskState {
    #[default]
    Queued,
    Running,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

/// Per-task execution outcome reported inside [`SwarmRunStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmTaskResult {
    pub task_id: String,
    #[serde(default)]
    pub hand_id: Option<HandId>,
    pub state: SwarmTaskState,
    #[serde(default)]
    pub url: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub snapshot_rev: Option<u64>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Aggregated status DTO returned by `GET /v1/swarms/{id}` and MCP `swarm_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmRunStatus {
    pub swarm_id: String,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub running: usize,
    pub results: Vec<SwarmTaskResult>,
}

/// Tagged WebSocket event stream message broadcast by `sahasrad` over `/v1/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonEvent {
    HandDownloadChanged {
        hand_id: HandId,
        download: crate::downloads::BrowserDownload,
        timestamp: DateTime<Utc>,
    },
    HandStateChanged {
        hand_id: HandId,
        from: HandState,
        to: HandState,
        interaction_mode: InteractionMode,
        url: Option<String>,
        rss_mb: u64,
        reason: Option<String>,
        timestamp: DateTime<Utc>,
    },
    CursorMoved {
        hand_id: HandId,
        actor: String,
        color_token: String,
        x: f64,
        y: f64,
        viewport_width: u32,
        viewport_height: u32,
        target_handle: Option<String>,
        label: Option<String>,
        timestamp: DateTime<Utc>,
    },
    ScreencastFrame {
        hand_id: HandId,
        frame_id: u64,
        format: String,
        width: u32,
        height: u32,
        data_b64: String,
        timestamp: DateTime<Utc>,
    },
    TakeoverRequested {
        hand_id: HandId,
        requested_by: String,
        reason: String,
        url: Option<String>,
        timestamp: DateTime<Utc>,
    },
    RamPressureWarning {
        used_mb: u64,
        limit_mb: u64,
        active_hands: usize,
        watermark: String,
        affected_hands: Vec<HandId>,
        timestamp: DateTime<Utc>,
    },
    AuditLogged {
        record: AuditRecord,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn selector_state_preserves_legacy_requests_and_rejects_unknown_states() {
        let old = serde_json::json!({"kind":"wait_for_selector","selector":"#ok","timeout_ms":250});
        let action: ActKind = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(
            action,
            ActKind::WaitForSelector {
                state: SelectorState::Attached,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(action).unwrap(), old);
        for state in ["visible", "detached", "hidden"] {
            let mut request = old.clone();
            request["state"] = serde_json::json!(state);
            let action: ActKind = serde_json::from_value(request.clone()).unwrap();
            assert_eq!(serde_json::to_value(action).unwrap(), request);
        }
        let mut invalid = old;
        invalid["state"] = serde_json::json!("gone");
        assert!(serde_json::from_value::<ActKind>(invalid).is_err());
    }

    #[test]
    fn api_envelope_ok_and_err_roundtrip() {
        let health = HealthResponse {
            status: "ok".to_owned(),
            version: "0.1.0".to_owned(),
            pid: 48210,
            uptime_secs: 120,
            edition: Edition::Community,
            active_hands: 3,
            total_rss_mb: 480,
            max_ram_mb: 2048,
            socket_path: "/Users/dev/.sahasra/sahasrad.sock".to_owned(),
            driver: Some("chromium".to_owned()),
        };
        let env = ApiEnvelope::ok(health.clone());
        assert!(env.ok);
        assert_eq!(env.data, Some(health));
        assert!(env.error.is_none());

        let json = serde_json::to_string(&env).unwrap();
        let parsed: ApiEnvelope<HealthResponse> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, env);

        let err = SahasraError::HandNotFound("h99".to_owned());
        let err_env: ApiEnvelope<HealthResponse> = ApiEnvelope::err(&err);
        assert!(!err_env.ok);
        assert!(err_env.data.is_none());
        let body = err_env.error.as_ref().unwrap();
        assert_eq!(body.code, ErrorCode::HandNotFound);
        assert!(!body.retryable);
    }

    #[test]
    fn act_and_snapshot_dto_roundtrip() {
        let req = ActRequest {
            actions: vec![
                ActKind::Navigate {
                    url: "https://example.com".to_owned(),
                },
                ActKind::Type {
                    handle: "@h1:e4".to_owned(),
                    text: "SAVE10".to_owned(),
                    submit: true,
                },
                ActKind::Key {
                    key: "Enter".to_owned(),
                },
                ActKind::WaitMs { ms: 250 },
                ActKind::Eval {
                    expression: "document.title".to_owned(),
                },
            ],
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: ActRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);

        let snap = SnapshotResponse {
            hand_id: HandId::new("h1"),
            rev: 4,
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            changed: true,
            mode: SnapshotMode::Diff,
            nodes: vec![SnapshotNode {
                handle: "@h1:e1".to_owned(),
                role: "button".to_owned(),
                name: "Submit".to_owned(),
                value: None,
                focusable: true,
                states: AxStates::default(),
            }],
            removed_handles: vec!["@h1:e0".to_owned()],
            text: "+ @h1:e1 button \"Submit\"".to_owned(),
        };
        let snap_json = serde_json::to_string(&snap).unwrap();
        let snap_parsed: SnapshotResponse = serde_json::from_str(&snap_json).unwrap();
        assert_eq!(snap_parsed, snap);
    }

    #[test]
    fn daemon_event_tagged_serialization() {
        let now = Utc::now();
        let event = DaemonEvent::CursorMoved {
            hand_id: HandId::new("h3"),
            actor: "claude-code".to_owned(),
            color_token: "cyan-500".to_owned(),
            x: 642.5,
            y: 418.0,
            viewport_width: 1280,
            viewport_height: 800,
            target_handle: Some("@h3:e14".to_owned()),
            label: Some("Place Order".to_owned()),
            timestamp: now,
        };
        let val = serde_json::to_value(&event).unwrap();
        assert_eq!(val["type"], "cursor_moved");
        let back: DaemonEvent = serde_json::from_value(val).unwrap();
        assert_eq!(back, event);

        let audit_evt = DaemonEvent::AuditLogged {
            record: AuditRecord::new(
                "default",
                Some(HandId::new("h1")),
                "local-user",
                "hand.create",
                "ok",
                serde_json::json!({ "url": "https://example.com" }),
            ),
        };
        let audit_val = serde_json::to_value(&audit_evt).unwrap();
        assert_eq!(audit_val["type"], "audit_logged");
        let audit_back: DaemonEvent = serde_json::from_value(audit_val).unwrap();
        assert_eq!(audit_back, audit_evt);

        // Verify all remaining DaemonEvent variants serialize with expected tags
        let all_events = vec![
            DaemonEvent::HandStateChanged {
                hand_id: HandId::new("h1"),
                from: HandState::Starting,
                to: HandState::Running,
                interaction_mode: InteractionMode::Headless,
                url: Some("https://example.com".to_owned()),
                rss_mb: 140,
                reason: None,
                timestamp: now,
            },
            DaemonEvent::ScreencastFrame {
                hand_id: HandId::new("h1"),
                frame_id: 7,
                format: "jpeg".to_owned(),
                width: 640,
                height: 360,
                data_b64: "AAAA".to_owned(),
                timestamp: now,
            },
            DaemonEvent::TakeoverRequested {
                hand_id: HandId::new("h3"),
                requested_by: "claude-code".to_owned(),
                reason: "MFA challenge".to_owned(),
                url: Some("https://app.example.com/2fa".to_owned()),
                timestamp: now,
            },
            DaemonEvent::RamPressureWarning {
                used_mb: 1850,
                limit_mb: 2048,
                active_hands: 6,
                watermark: "hard".to_owned(),
                affected_hands: vec![HandId::new("h4")],
                timestamp: now,
            },
        ];

        let expected_tags = [
            "hand_state_changed",
            "screencast_frame",
            "takeover_requested",
            "ram_pressure_warning",
        ];

        for (evt, expected_tag) in all_events.into_iter().zip(expected_tags) {
            let v = serde_json::to_value(&evt).unwrap();
            assert_eq!(v["type"], expected_tag);
            let roundtrip: DaemonEvent = serde_json::from_value(v).unwrap();
            assert_eq!(roundtrip, evt);
        }
    }

    #[test]
    fn create_takeover_and_swarm_dto_defaults_and_roundtrip() {
        let create: CreateHandRequest = serde_json::from_str(r#"{"name":"smoke"}"#).unwrap();
        assert_eq!(create.name, "smoke");
        assert_eq!(create.enclave, "default");
        assert_eq!(create.url, None);
        assert_eq!(create.engine_mode, EngineMode::Full);
        assert_eq!(create.interaction_mode, InteractionMode::Headless);

        let snap_req: SnapshotRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(snap_req.mode, SnapshotMode::Full);
        assert_eq!(snap_req.since_rev, None);

        let takeover: TakeoverRequest = serde_json::from_str(r#"{"reason":"solve MFA"}"#).unwrap();
        assert_eq!(takeover.reason.as_deref(), Some("solve MFA"));

        let swarm_req = SwarmRunRequest {
            concurrency: 3,
            enclave: "research".to_owned(),
            tasks: vec![SwarmTaskSpec {
                id: "t1".to_owned(),
                name: None,
                enclave: None,
                url: "https://example.com".to_owned(),
                actions: vec![ActKind::WaitMs { ms: 100 }],
                timeout_secs: Some(30),
            }],
        };
        let swarm_req_json = serde_json::to_string(&swarm_req).unwrap();
        let swarm_req_back: SwarmRunRequest = serde_json::from_str(&swarm_req_json).unwrap();
        assert_eq!(swarm_req_back, swarm_req);

        let status = SwarmRunStatus {
            swarm_id: "sw_01".to_owned(),
            total: 1,
            completed: 1,
            failed: 0,
            running: 0,
            results: vec![SwarmTaskResult {
                task_id: "t1".to_owned(),
                hand_id: Some(HandId::new("h1")),
                state: SwarmTaskState::Succeeded,
                url: Some("https://example.com".to_owned()),
                elapsed_ms: 420,
                snapshot_rev: Some(2),
                output: Some("ok".to_owned()),
                error: None,
            }],
        };
        let status_json = serde_json::to_string(&status).unwrap();
        let status_back: SwarmRunStatus = serde_json::from_str(&status_json).unwrap();
        assert_eq!(status_back, status);

        // ApiEnvelope deserializes cleanly even when omitted Option field is absent
        let minimal_ok: ApiEnvelope<TakeoverRequest> =
            serde_json::from_str(r#"{"ok":true,"data":{"reason":null}}"#).unwrap();
        assert!(minimal_ok.ok);
        assert!(minimal_ok.error.is_none());
    }
}
