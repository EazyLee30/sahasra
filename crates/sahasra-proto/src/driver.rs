//! Pluggable [`BrowserDriver`] abstraction, engine capability descriptors,
//! screencast/input DTOs, and portable storage snapshots.

use std::collections::BTreeMap;
use std::fmt;

use async_trait::async_trait;
use sahasra_core::network_detail::{NetworkDetailQuery, NetworkDetailResponse};
use sahasra_core::{
    ActRequest, ActResponse, BrowserEngine, ConsoleLogResponse, ConsoleQuery, HandId,
    NetworkLogResponse, NetworkQuery, PdfExportRequest, PdfExportResponse, SahasraError,
    SahasraResult, ScreenshotRequest, ScreenshotResponse, SnapshotRequest, SnapshotResponse,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

fn default_cookie_path() -> String {
    "/".to_owned()
}

fn default_screencast_format() -> String {
    "jpeg".to_owned()
}

/// Static capability descriptor advertised by a [`BrowserDriver`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct DriverCapabilities {
    pub engine: BrowserEngine,
    pub supports_js: bool,
    pub supports_screencast: bool,
    pub supports_input_dispatch: bool,
    pub supports_zero_restart_takeover: bool,
    pub supports_cookies_storage: bool,
    pub license: String,
}

impl DriverCapabilities {
    /// Default capability matrix for the full Chromium CDP driver.
    pub fn chromium() -> Self {
        Self::for_engine(BrowserEngine::Chromium)
    }

    /// Canonical capability matrix for a given [`BrowserEngine`].
    pub fn for_engine(engine: BrowserEngine) -> Self {
        match engine {
            BrowserEngine::Chromium => Self {
                engine,
                supports_js: true,
                supports_screencast: true,
                supports_input_dispatch: true,
                supports_zero_restart_takeover: true,
                supports_cookies_storage: true,
                license: "BSD-3-Clause".to_owned(),
            },
            BrowserEngine::NativeHttpEco => Self {
                engine,
                supports_js: false,
                supports_screencast: false,
                supports_input_dispatch: false,
                supports_zero_restart_takeover: false,
                supports_cookies_storage: true,
                license: "Apache-2.0".to_owned(),
            },
            BrowserEngine::Obscura => Self {
                engine,
                supports_js: true,
                supports_screencast: false,
                supports_input_dispatch: false,
                supports_zero_restart_takeover: false,
                supports_cookies_storage: true,
                license: "Apache-2.0".to_owned(),
            },
            BrowserEngine::Moli => Self {
                engine,
                supports_js: true,
                supports_screencast: false,
                supports_input_dispatch: false,
                supports_zero_restart_takeover: false,
                supports_cookies_storage: true,
                license: "MIT OR Apache-2.0".to_owned(),
            },
            BrowserEngine::Lightpanda => Self {
                engine,
                supports_js: true,
                supports_screencast: false,
                supports_input_dispatch: false,
                supports_zero_restart_takeover: false,
                supports_cookies_storage: true,
                license: "AGPL-3.0-only".to_owned(),
            },
            BrowserEngine::Camoufox => Self {
                engine,
                supports_js: true,
                supports_screencast: true,
                supports_input_dispatch: true,
                supports_zero_restart_takeover: true,
                supports_cookies_storage: true,
                license: "MPL-2.0".to_owned(),
            },
        }
    }
}

/// Outcome returned by [`BrowserDriver::navigate`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NavigationResult {
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

/// Configuration for CDP `Page.startScreencast` frame delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreencastConfig {
    #[serde(default = "default_screencast_format")]
    pub format: String,
    pub quality: u8,
    pub max_width: u32,
    pub max_height: u32,
    pub every_nth_frame: u32,
}

impl Default for ScreencastConfig {
    fn default() -> Self {
        Self::grid_preset()
    }
}

impl ScreencastConfig {
    /// Low-bandwidth thumbnail preset for Swarm Grid `Observe` mode.
    pub fn grid_preset() -> Self {
        Self {
            format: default_screencast_format(),
            quality: 60,
            max_width: 640,
            max_height: 360,
            every_nth_frame: 3,
        }
    }

    /// High-responsiveness preset for single-hand `Takeover` focus viewports.
    pub fn focus_preset() -> Self {
        Self {
            format: default_screencast_format(),
            quality: 80,
            max_width: 1280,
            max_height: 800,
            every_nth_frame: 1,
        }
    }
}

/// Single encoded frame yielded by an active screencast stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreencastFrameData {
    pub frame_id: u64,
    pub session_id: i64,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub device_scale: f64,
    pub data_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
}

/// Kind of mouse/pointer event forwarded during interactive takeover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerEventKind {
    #[default]
    Move,
    Down,
    Up,
    Wheel,
}

impl PointerEventKind {
    /// Maps this pointer event kind to the canonical CDP `Input.dispatchMouseEvent` type string.
    pub const fn as_cdp_type(self) -> &'static str {
        match self {
            Self::Move => "mouseMoved",
            Self::Down => "mousePressed",
            Self::Up => "mouseReleased",
            Self::Wheel => "mouseWheel",
        }
    }
}

/// Mouse button descriptor for [`PointerInputEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    None,
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl MouseButton {
    /// Maps this button to the canonical CDP `Input.dispatchMouseEvent` button string.
    pub const fn as_cdp_button(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }
}

/// Pointer/mouse/wheel input event forwarded to the browser engine.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PointerInputEvent {
    pub kind: PointerEventKind,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub button: MouseButton,
    #[serde(default)]
    pub click_count: u32,
    #[serde(default)]
    pub delta_x: f64,
    #[serde(default)]
    pub delta_y: f64,
    /// Modifier bitmask matching CDP (`Alt = 1`, `Ctrl = 2`, `Meta = 4`, `Shift = 8`).
    #[serde(default)]
    pub modifiers: u8,
}

impl PointerInputEvent {
    /// Constructs a pointer move event at `(x, y)`.
    pub fn move_to(x: f64, y: f64) -> Self {
        Self {
            kind: PointerEventKind::Move,
            x,
            y,
            ..Self::default()
        }
    }

    /// Constructs a mouse button press event at `(x, y)`.
    pub fn down(x: f64, y: f64, button: MouseButton) -> Self {
        Self {
            kind: PointerEventKind::Down,
            x,
            y,
            button,
            click_count: 1,
            ..Self::default()
        }
    }

    /// Constructs a mouse button release event at `(x, y)`.
    pub fn up(x: f64, y: f64, button: MouseButton) -> Self {
        Self {
            kind: PointerEventKind::Up,
            x,
            y,
            button,
            click_count: 1,
            ..Self::default()
        }
    }

    /// Constructs a scroll wheel event at `(x, y)` with `(delta_x, delta_y)`.
    pub fn wheel(x: f64, y: f64, delta_x: f64, delta_y: f64) -> Self {
        Self {
            kind: PointerEventKind::Wheel,
            x,
            y,
            delta_x,
            delta_y,
            ..Self::default()
        }
    }
}

/// Kind of keyboard event forwarded during interactive takeover or actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyEventKind {
    #[default]
    Down,
    Up,
    Char,
    RawKeyDown,
}

impl KeyEventKind {
    /// Maps this key event kind to the canonical CDP `Input.dispatchKeyEvent` type string.
    pub const fn as_cdp_type(self) -> &'static str {
        match self {
            Self::Down => "keyDown",
            Self::Up => "keyUp",
            Self::Char => "char",
            Self::RawKeyDown => "rawKeyDown",
        }
    }
}

/// Keyboard input event forwarded to the browser engine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeyInputEvent {
    pub kind: KeyEventKind,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_virtual_key_code: Option<i32>,
    /// Modifier bitmask matching CDP (`Alt = 1`, `Ctrl = 2`, `Meta = 4`, `Shift = 8`).
    #[serde(default)]
    pub modifiers: u8,
}

impl KeyInputEvent {
    /// Constructs a `keyDown` event for a named key (e.g. `"Enter"`, `"Escape"`, `"a"`).
    pub fn key_down(key: impl Into<String>) -> Self {
        let raw_key = key.into();
        let (code, vk, text) = key_metadata(&raw_key);
        let key = normalize_key_name(raw_key);
        Self {
            kind: KeyEventKind::Down,
            key,
            code,
            text,
            windows_virtual_key_code: vk,
            modifiers: 0,
        }
    }

    /// Constructs a `keyUp` event for a named key.
    pub fn key_up(key: impl Into<String>) -> Self {
        let raw_key = key.into();
        let (code, vk, _) = key_metadata(&raw_key);
        let key = normalize_key_name(raw_key);
        Self {
            kind: KeyEventKind::Up,
            key,
            code,
            text: None,
            windows_virtual_key_code: vk,
            modifiers: 0,
        }
    }

    /// Constructs a `char` event carrying text input.
    pub fn char_input(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            kind: KeyEventKind::Char,
            key: text.clone(),
            code: None,
            text: Some(text),
            windows_virtual_key_code: None,
            modifiers: 0,
        }
    }
}

fn normalize_key_name(key: String) -> String {
    match key.as_str() {
        "\n" | "\r" => "Enter".to_owned(),
        "\t" => "Tab".to_owned(),
        _ => key,
    }
}

const ALT_KEY_MASK: u8 = 1;
const CONTROL_KEY_MASK: u8 = 2;
pub(crate) const META_KEY_MASK: u8 = 4;
const SHIFT_KEY_MASK: u8 = 8;

/// Preflight a key chord without sending any events. Keep page input out of
/// the validation diagnostic exposed by the control plane.
pub fn validate_key_action(input: &str) -> SahasraResult<()> {
    parse_key_action(input)
        .map(|_| ())
        .map_err(|_| SahasraError::InvalidConfig("invalid keyboard shortcut".into()))
}

/// Expands a validated key action into a balanced sequence of keyboard events.
pub(crate) fn parse_key_action(input: &str) -> SahasraResult<Vec<KeyInputEvent>> {
    let invalid = |reason: &str| {
        SahasraError::InvalidConfig(format!("invalid key action {input:?}: {reason}"))
    };
    let input = match input {
        " " | "\t" | "\r" | "\n" => input,
        _ => input.trim(),
    };
    let chord = input.rsplit_once('+').filter(|_| input != "+");
    let mut events = Vec::new();
    let mut modifiers = 0;

    let primary = if let Some((prefix, primary)) = chord {
        for part in prefix.split('+') {
            let key = action_key_name(part.trim());
            let mask = key_modifier(&key);
            if mask == 0 {
                return Err(invalid("expected a modifier before '+'"));
            }
            if modifiers & mask != 0 {
                return Err(invalid("duplicate modifier"));
            }
            modifiers |= mask;
            events.push(action_key_down(key, modifiers));
        }
        if primary.trim().is_empty() {
            return Err(invalid("expected a key after '+'"));
        }
        let key = action_key_name(primary.trim());
        if key_modifier(&key) != 0 {
            return Err(invalid("expected a non-modifier as the final key"));
        }
        key
    } else {
        action_key_name(input)
    };

    modifiers |= key_modifier(&primary);
    let down = action_key_down(primary, modifiers);
    let mut chars = down.key.chars();
    let single_printable =
        chars.next().is_some_and(|ch| !ch.is_control()) && chars.next().is_none();
    if down.windows_virtual_key_code.is_none() && !single_printable {
        return Err(invalid("unknown key name"));
    }
    events.push(down);
    for index in (0..events.len()).rev() {
        let mut up = events[index].clone();
        modifiers &= !key_modifier(&up.key);
        up.kind = KeyEventKind::Up;
        up.modifiers = modifiers;
        up.text = None;
        events.push(up);
    }
    Ok(events)
}

fn action_key_down(mut key: String, modifiers: u8) -> KeyInputEvent {
    if modifiers != 0 && key.len() == 1 {
        let ch = char::from(key.as_bytes()[0]);
        key = if modifiers & SHIFT_KEY_MASK != 0 {
            "`1234567890-=[]\\;',./"
                .chars()
                .zip("~!@#$%^&*()_+{}|:\"<>?".chars())
                .find_map(|(plain, shifted)| (ch == plain).then_some(shifted))
                .unwrap_or_else(|| ch.to_ascii_uppercase())
        } else {
            ch.to_ascii_lowercase()
        }
        .to_string();
    }
    let mut event = KeyInputEvent::key_down(key);
    event.modifiers = modifiers;
    if modifiers & (ALT_KEY_MASK | CONTROL_KEY_MASK | META_KEY_MASK) != 0 {
        event.text = None;
    }
    if event.text.is_none() {
        event.kind = KeyEventKind::RawKeyDown;
    }
    event
}

fn key_modifier(key: &str) -> u8 {
    match key {
        "Alt" => ALT_KEY_MASK,
        "Control" => CONTROL_KEY_MASK,
        "Meta" => META_KEY_MASK,
        "Shift" => SHIFT_KEY_MASK,
        _ => 0,
    }
}

fn action_key_name(key: &str) -> String {
    let name = match key.to_ascii_lowercase().as_str() {
        "alt" | "option" => "Alt",
        "ctrl" | "control" => "Control",
        "cmd" | "command" | "meta" | "super" | "win" => "Meta",
        "shift" => "Shift",
        "enter" | "return" | "\n" | "\r" => "Enter",
        "tab" | "\t" => "Tab",
        "escape" | "esc" => "Escape",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "PageUp",
        "pagedown" | "pgdn" => "PageDown",
        "arrowup" | "up" => "ArrowUp",
        "arrowdown" | "down" => "ArrowDown",
        "arrowleft" | "left" => "ArrowLeft",
        "arrowright" | "right" => "ArrowRight",
        "space" | "spacebar" => " ",
        "plus" => "+",
        _ => {
            let upper = key.to_ascii_uppercase();
            return if function_key_vk(&upper).is_some() {
                upper
            } else {
                key.to_owned()
            };
        }
    };
    name.to_owned()
}

fn function_key_vk(key: &str) -> Option<i32> {
    let number = key.strip_prefix('F')?;
    if !number.starts_with(|ch: char| ch.is_ascii_digit() && ch != '0') {
        return None;
    }
    let number = number.parse::<u8>().ok()?;
    (1..=24)
        .contains(&number)
        .then_some(111 + i32::from(number))
}

fn key_metadata(key: &str) -> (Option<String>, Option<i32>, Option<String>) {
    match key {
        "Enter" | "\n" | "\r" => (Some("Enter".to_owned()), Some(13), Some("\r".to_owned())),
        "Tab" | "\t" => (Some("Tab".to_owned()), Some(9), None),
        "Escape" => (Some("Escape".to_owned()), Some(27), None),
        "Backspace" => (Some("Backspace".to_owned()), Some(8), None),
        "Delete" => (Some("Delete".to_owned()), Some(46), None),
        "Insert" => (Some("Insert".to_owned()), Some(45), None),
        "Home" => (Some("Home".to_owned()), Some(36), None),
        "End" => (Some("End".to_owned()), Some(35), None),
        "PageUp" => (Some("PageUp".to_owned()), Some(33), None),
        "PageDown" => (Some("PageDown".to_owned()), Some(34), None),
        "ArrowUp" => (Some("ArrowUp".to_owned()), Some(38), None),
        "ArrowDown" => (Some("ArrowDown".to_owned()), Some(40), None),
        "ArrowLeft" => (Some("ArrowLeft".to_owned()), Some(37), None),
        "ArrowRight" => (Some("ArrowRight".to_owned()), Some(39), None),
        "Space" | " " => (Some("Space".to_owned()), Some(32), Some(" ".to_owned())),
        "Alt" => (Some("AltLeft".to_owned()), Some(18), None),
        "Control" => (Some("ControlLeft".to_owned()), Some(17), None),
        "Meta" => (Some("MetaLeft".to_owned()), Some(91), None),
        "Shift" => (Some("ShiftLeft".to_owned()), Some(16), None),
        other if other.chars().count() == 1 => {
            let Some(ch) = other.chars().next() else {
                return (None, None, None);
            };
            let (code, vk) = single_char_code_and_vk(ch);
            (code, vk, Some(other.to_owned()))
        }
        other => match function_key_vk(other) {
            Some(vk) => (Some(other.to_owned()), Some(vk), None),
            None => (None, None, None),
        },
    }
}

fn single_char_code_and_vk(ch: char) -> (Option<String>, Option<i32>) {
    match ch {
        'a'..='z' | 'A'..='Z' => {
            let upper = ch.to_ascii_uppercase();
            (Some(format!("Key{upper}")), Some(i32::from(upper as u8)))
        }
        '0'..='9' => (Some(format!("Digit{ch}")), Some(i32::from(ch as u8))),
        '!' => (Some("Digit1".to_owned()), Some(49)),
        '@' => (Some("Digit2".to_owned()), Some(50)),
        '#' => (Some("Digit3".to_owned()), Some(51)),
        '$' => (Some("Digit4".to_owned()), Some(52)),
        '%' => (Some("Digit5".to_owned()), Some(53)),
        '^' => (Some("Digit6".to_owned()), Some(54)),
        '&' => (Some("Digit7".to_owned()), Some(55)),
        '*' => (Some("Digit8".to_owned()), Some(56)),
        '(' => (Some("Digit9".to_owned()), Some(57)),
        ')' => (Some("Digit0".to_owned()), Some(48)),
        ';' | ':' => (Some("Semicolon".to_owned()), Some(186)),
        '=' | '+' => (Some("Equal".to_owned()), Some(187)),
        ',' | '<' => (Some("Comma".to_owned()), Some(188)),
        '-' | '_' => (Some("Minus".to_owned()), Some(189)),
        '.' | '>' => (Some("Period".to_owned()), Some(190)),
        '/' | '?' => (Some("Slash".to_owned()), Some(191)),
        '`' | '~' => (Some("Backquote".to_owned()), Some(192)),
        '[' | '{' => (Some("BracketLeft".to_owned()), Some(219)),
        '\\' | '|' => (Some("Backslash".to_owned()), Some(220)),
        ']' | '}' => (Some("BracketRight".to_owned()), Some(221)),
        '\'' | '"' => (Some("Quote".to_owned()), Some(222)),
        _ => (None, None),
    }
}

/// Portable cookie record exchanged during Session Resume or best-effort Engine Migration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CookieRecord {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "default_cookie_path")]
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    /// Unix epoch expiration timestamp in seconds (`None` for session cookies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
}

/// Best-effort portable browser storage snapshot (`URL + Cookies + localStorage`).
///
/// Per MVP Specification §1.3 / ADR-003, this explicitly captures portable storage only
/// and does not claim lossless V8 heap, `IndexedDB`, or live WebSocket cloning.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StorageSnapshot {
    pub url: String,
    #[serde(default)]
    pub cookies: Vec<CookieRecord>,
    #[serde(default)]
    pub local_storage: BTreeMap<String, String>,
}

/// Authorizes a captured response before its body is read from the browser.
pub trait NetworkBodyAccess: Send + Sync {
    fn authorize<'a>(
        &'a self,
        request_url: &'a str,
        response_url: &'a str,
    ) -> futures_util::future::BoxFuture<'a, SahasraResult<()>>;
}

/// Engine-agnostic async browser control protocol driver.
#[async_trait]
pub trait BrowserDriver: Send + Sync + fmt::Debug {
    /// Returns the static capability matrix for this driver/engine.
    fn capabilities(&self) -> DriverCapabilities;

    /// Navigates the active page to `url` and invalidates prior element handles.
    async fn navigate(&self, url: &str) -> SahasraResult<NavigationResult>;

    /// Returns the active page's current URL.
    async fn current_url(&self) -> SahasraResult<String>;

    /// Returns the active page's current document title.
    async fn title(&self) -> SahasraResult<String>;

    /// Captures a compact AXTree full snapshot or incremental Delta Diff.
    async fn snapshot(
        &self,
        hand_id: &HandId,
        req: &SnapshotRequest,
    ) -> SahasraResult<SnapshotResponse>;

    /// Executes an ordered batch of actions sequentially with stop-on-error semantics.
    async fn act(&self, hand_id: &HandId, req: &ActRequest) -> SahasraResult<ActResponse>;

    /// Exports portable browser state (`URL`, cookies, and `localStorage`).
    async fn export_storage(&self) -> SahasraResult<StorageSnapshot>;

    /// Imports portable browser state (`URL`, cookies, and `localStorage`).
    async fn import_storage(&self, snapshot: &StorageSnapshot) -> SahasraResult<()>;

    /// Starts streaming live viewport frames according to `cfg`.
    async fn start_screencast(
        &self,
        cfg: ScreencastConfig,
    ) -> SahasraResult<broadcast::Receiver<ScreencastFrameData>>;

    /// Stops any active viewport screencast stream.
    async fn stop_screencast(&self) -> SahasraResult<()>;

    /// Forwards a pointer/mouse/wheel event (e.g., during Zero-restart Takeover).
    async fn dispatch_pointer_input(&self, event: PointerInputEvent) -> SahasraResult<()>;

    /// Forwards a keyboard event (e.g., during Zero-restart Takeover).
    async fn dispatch_key_input(&self, event: KeyInputEvent) -> SahasraResult<()>;

    /// Captures an on-demand PNG/JPEG screenshot of the viewport, full page, or CSS selector.
    async fn capture_screenshot(
        &self,
        _hand_id: &HandId,
        _req: &ScreenshotRequest,
    ) -> SahasraResult<ScreenshotResponse> {
        Err(SahasraError::ProtocolError(format!(
            "screenshots are not supported by `{}` driver",
            self.capabilities().engine
        )))
    }

    /// Returns captured browser console logs and uncaught exceptions.
    async fn console_logs(
        &self,
        hand_id: &HandId,
        _query: &ConsoleQuery,
    ) -> SahasraResult<ConsoleLogResponse> {
        Ok(ConsoleLogResponse {
            hand_id: hand_id.clone(),
            entries: Vec::new(),
            total_captured: 0,
        })
    }

    /// Returns captured HTTP/Fetch/XHR network requests and responses.
    async fn network_logs(
        &self,
        hand_id: &HandId,
        _query: &NetworkQuery,
    ) -> SahasraResult<NetworkLogResponse> {
        Ok(NetworkLogResponse {
            hand_id: hand_id.clone(),
            entries: Vec::new(),
            total_captured: 0,
        })
    }

    /// Looks up a retained request on the current target and optionally reads its response.
    async fn network_detail(
        &self,
        _hand_id: &HandId,
        _query: &NetworkDetailQuery,
        _access: &dyn NetworkBodyAccess,
    ) -> SahasraResult<NetworkDetailResponse> {
        Err(SahasraError::ProtocolError(
            "network request detail is unavailable for this driver".to_owned(),
        ))
    }

    /// Exports the active page as a PDF document (`Page.printToPDF`).
    async fn capture_pdf(
        &self,
        _hand_id: &HandId,
        _req: &PdfExportRequest,
    ) -> SahasraResult<PdfExportResponse> {
        Err(SahasraError::ProtocolError(format!(
            "PDF export is not supported by `{}` driver",
            self.capabilities().engine
        )))
    }

    /// Cleanly closes the driver transport and stops any background tasks.
    async fn close(&self) -> SahasraResult<()>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_reflect_engine_classes_and_licenses() {
        let chromium = DriverCapabilities::chromium();
        assert_eq!(chromium.engine, BrowserEngine::Chromium);
        assert!(chromium.supports_js);
        assert!(chromium.supports_screencast);
        assert!(chromium.supports_input_dispatch);
        assert!(chromium.supports_zero_restart_takeover);
        assert!(chromium.supports_cookies_storage);
        assert_eq!(chromium.license, "BSD-3-Clause");

        let lightpanda = DriverCapabilities::for_engine(BrowserEngine::Lightpanda);
        assert!(!lightpanda.supports_screencast);
        assert!(!lightpanda.supports_zero_restart_takeover);
        assert_eq!(lightpanda.license, "AGPL-3.0-only");

        let obscura = DriverCapabilities::for_engine(BrowserEngine::Obscura);
        assert_eq!(obscura.license, "Apache-2.0");

        let moli = DriverCapabilities::for_engine(BrowserEngine::Moli);
        assert_eq!(moli.license, "MIT OR Apache-2.0");

        let camoufox = DriverCapabilities::for_engine(BrowserEngine::Camoufox);
        assert!(camoufox.supports_zero_restart_takeover);
        assert_eq!(camoufox.license, "MPL-2.0");
    }

    #[test]
    fn key_action_orders_modifiers_and_releases_them_in_reverse() {
        use KeyEventKind::{RawKeyDown, Up};

        let events = parse_key_action(" option + Ctrl + Command + SHIFT + a ").unwrap();
        let shape: Vec<_> = events
            .iter()
            .map(|event| (event.kind, event.key.as_str(), event.modifiers))
            .collect();
        assert_eq!(
            shape,
            [
                (RawKeyDown, "Alt", 1),
                (RawKeyDown, "Control", 3),
                (RawKeyDown, "Meta", 7),
                (RawKeyDown, "Shift", 15),
                (RawKeyDown, "A", 15),
                (Up, "A", 15),
                (Up, "Shift", 7),
                (Up, "Meta", 3),
                (Up, "Control", 1),
                (Up, "Alt", 0),
            ],
        );
        assert!(events.iter().all(|event| event.text.is_none()));
        assert_eq!(events[2].code.as_deref(), Some("MetaLeft"));
        assert_eq!(events[2].windows_virtual_key_code, Some(91));
        assert_eq!(events[4].code.as_deref(), Some("KeyA"));
        assert_eq!(events[4].windows_virtual_key_code, Some(65));
    }

    #[test]
    fn key_action_resolves_aliases_and_keeps_printable_text() {
        for (name, key, code, vk, text) in [
            ("eSc", "Escape", Some("Escape"), Some(27), None),
            ("RETURN", "Enter", Some("Enter"), Some(13), Some("\r")),
            ("PgDn", "PageDown", Some("PageDown"), Some(34), None),
            ("left", "ArrowLeft", Some("ArrowLeft"), Some(37), None),
            ("Spacebar", " ", Some("Space"), Some(32), Some(" ")),
            ("f12", "F12", Some("F12"), Some(123), None),
            ("+", "+", Some("Equal"), Some(187), Some("+")),
            ("é", "é", None, None, Some("é")),
        ] {
            let events = parse_key_action(name).unwrap();
            assert_eq!(events.len(), 2);
            let down = &events[0];
            let up = &events[1];
            assert_eq!(down.key, key);
            assert_eq!(down.code.as_deref(), code);
            assert_eq!(down.windows_virtual_key_code, vk);
            assert_eq!(down.text.as_deref(), text);
            assert_eq!(up.key, key);
            assert_eq!(up.modifiers, 0);
            assert_eq!(up.text, None);
        }

        let shifted = parse_key_action("Shift+1").unwrap();
        assert_eq!(shifted[1].key, "!");
        assert_eq!(shifted[1].code.as_deref(), Some("Digit1"));
        assert_eq!(shifted[1].text.as_deref(), Some("!"));
        let shortcut = parse_key_action("Ctrl+A").unwrap();
        assert_eq!(shortcut[1].key, "a");
        assert_eq!(shortcut[1].text, None);
        assert_eq!(parse_key_action("Ctrl+Plus").unwrap()[1].key, "+");
        let command = parse_key_action("Cmd").unwrap();
        assert_eq!(command[0].modifiers, 4);
        assert_eq!(command[1].modifiers, 0);
    }

    #[test]
    fn key_action_rejects_invalid_names_and_chords() {
        for name in [
            "",
            "   ",
            "KeyA",
            "UnknownKey",
            "Control+UnknownKey",
            "F01",
            "F25",
            "ßa",
            "\u{1}",
            "Control+",
            "+Tab",
            "Shift++Tab",
            "Alt+Control",
            "Ctrl+Control+a",
            "a+Shift+b",
        ] {
            let Err(SahasraError::InvalidConfig(message)) = parse_key_action(name) else {
                panic!("expected invalid key error for {name:?}");
            };
            assert!(message.contains(&format!("{name:?}")));
        }
    }

    #[test]
    fn input_events_and_storage_snapshot_serde_roundtrip() {
        let ptr = PointerInputEvent::down(120.5, 44.0, MouseButton::Left);
        assert_eq!(ptr.kind.as_cdp_type(), "mousePressed");
        assert_eq!(ptr.button.as_cdp_button(), "left");
        let ptr_json = serde_json::to_string(&ptr).unwrap();
        let ptr_back: PointerInputEvent = serde_json::from_str(&ptr_json).unwrap();
        assert_eq!(ptr_back, ptr);

        let key = KeyInputEvent::key_down("Enter");
        assert_eq!(key.kind.as_cdp_type(), "keyDown");
        assert_eq!(key.windows_virtual_key_code, Some(13));
        assert_eq!(key.text.as_deref(), Some("\r"));
        let key_json = serde_json::to_string(&key).unwrap();
        let key_back: KeyInputEvent = serde_json::from_str(&key_json).unwrap();
        assert_eq!(key_back, key);

        let mut local_storage = BTreeMap::new();
        local_storage.insert("theme".to_owned(), "dark".to_owned());
        let snap = StorageSnapshot {
            url: "https://example.com".to_owned(),
            cookies: vec![CookieRecord {
                name: "sid".to_owned(),
                value: "abc123".to_owned(),
                domain: "example.com".to_owned(),
                path: "/".to_owned(),
                secure: true,
                http_only: true,
                same_site: Some("Lax".to_owned()),
                expires: Some(1_900_000_000.0),
            }],
            local_storage,
        };
        let snap_json = serde_json::to_string(&snap).unwrap();
        let snap_back: StorageSnapshot = serde_json::from_str(&snap_json).unwrap();
        assert_eq!(snap_back, snap);
    }

    #[test]
    fn screencast_presets_match_grid_and_focus_profiles() {
        let grid = ScreencastConfig::grid_preset();
        let focus = ScreencastConfig::focus_preset();
        assert_eq!(grid, ScreencastConfig::default());
        assert!(focus.quality > grid.quality);
        assert!(focus.max_width > grid.max_width);
        assert!(focus.every_nth_frame <= grid.every_nth_frame);
    }
}
